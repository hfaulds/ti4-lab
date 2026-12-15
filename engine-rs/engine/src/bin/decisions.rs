//! Decision parity: replays each recorded game and, before every move, asks
//! the Rust bot seated there what to play (with the arena's decline and
//! baseline fallback), comparing it with the move the TypeScript arena made.
//!
//!   cargo run --release --bin decisions -- [traces/base] [--only 1-0] [--threads N]
//!
//! Reports, per trace, how many decisions match before the first mismatch,
//! and the context of the mismatch.
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use serde_json::Value;
use ti4_engine::actions::GameAction;
use ti4_engine::arena::arena::{arena_step, waiting_on};
use ti4_engine::arena::bots::bot_named;
use ti4_engine::canon::digest;
use ti4_engine::engine::apply_action;
use ti4_engine::state::GameState;

struct Report {
    name: String,
    /// Decisions compared, by bot spec, until the first mismatch (or the end).
    matched: Vec<(String, usize)>,
    total_moves: usize,
    mismatch: Option<String>,
}

fn check(path: &Path) -> Report {
    let name = path.file_stem().unwrap().to_string_lossy().to_string();
    let text = fs::read_to_string(path).expect("trace");
    let mut lines = text.lines();
    let header: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    let lineup: Vec<String> =
        header["lineup"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let mut state: GameState = serde_json::from_value(header["initial"].clone()).expect("initial state");
    let moves: Vec<Value> =
        lines.map(|l| serde_json::from_str::<Value>(l).unwrap()).filter(|v| v.get("a").is_some()).collect();
    let mut bots: Vec<_> = lineup.iter().map(|n| bot_named(n)).collect();
    let mut specs: Vec<String> = lineup.clone();
    specs.sort();
    specs.dedup();
    let mut matched: Vec<(String, usize)> = specs.into_iter().map(|s| (s, 0)).collect();
    let mut mismatch = None;
    for (i, m) in moves.iter().enumerate() {
        let player = m["p"].as_i64().unwrap() as i32;
        let recorded = &m["a"];
        let Some(seat) = waiting_on(&state) else {
            mismatch = Some(format!("move {i}: game waits on nobody, but the trace has a move"));
            break;
        };
        let spec = &lineup[seat as usize];
        let (step, _) = arena_step(&state, seat, bots[seat as usize].as_mut());
        let ours = step.as_ref().map(|s| (s.player, serde_json::to_value(&s.action).unwrap()));
        if ours.as_ref() != Some(&(player, recorded.clone())) {
            let ctx = format!(
                "move {i} (round {}, phase {:?}, seat {seat} {spec}{}):\n    ts:   p{player} {}\n    rust: {}{}",
                state.round,
                state.phase,
                state.tactical.as_ref().map(|t| format!(", tactical {:?} in {}", t.step, t.system)).unwrap_or_default(),
                recorded,
                ours.map(|(p, a)| format!("p{p} {a}")).unwrap_or_else(|| "nothing (stalled)".into()),
                step.and_then(|s| s.error).map(|e| format!("\n    rust note: {e}")).unwrap_or_default(),
            );
            mismatch = Some(ctx);
            break;
        }
        matched.iter_mut().find(|(s, _)| s == spec).unwrap().1 += 1;
        let action: GameAction = serde_json::from_value(recorded.clone()).unwrap();
        state = match apply_action(&state, player, &action) {
            Ok(next) => next,
            Err(e) => {
                mismatch = Some(format!("move {i}: engine rejected the recorded move: {e}"));
                break;
            }
        };
        if digest(&state) != m["d"].as_str().unwrap() {
            mismatch = Some(format!("move {i}: engine state differs from the trace (engine parity)"));
            break;
        }
    }
    Report { name, matched, total_moves: moves.len(), mismatch }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../traces/base"));
    let mut only: Option<String> = None;
    let mut threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--only" => {
                only = Some(args[i + 1].clone());
                i += 1;
            }
            "--threads" => {
                threads = args[i + 1].parse().unwrap();
                i += 1;
            }
            other => dir = PathBuf::from(other),
        }
        i += 1;
    }
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("traces dir")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .filter(|p| only.as_ref().is_none_or(|o| p.file_stem().unwrap().to_string_lossy() == *o))
        .collect();
    paths.sort();
    let next = AtomicUsize::new(0);
    let reports = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some(path) = paths.get(i) else { break };
                let report = check(path);
                let line = match &report.mismatch {
                    None => format!("{}: all {} moves match", report.name, report.total_moves),
                    Some(m) => format!("{}: MISMATCH after {:?}\n  {m}", report.name, report.matched),
                };
                println!("{line}");
                reports.lock().unwrap().push(report);
            });
        }
    });
    let reports = reports.into_inner().unwrap();
    let mut by_bot: std::collections::BTreeMap<String, usize> = Default::default();
    for r in &reports {
        for (s, n) in &r.matched {
            *by_bot.entry(s.clone()).or_default() += n;
        }
    }
    let ok = reports.iter().filter(|r| r.mismatch.is_none()).count();
    println!("\n{ok}/{} traces match in full", reports.len());
    for (bot, n) in by_bot {
        println!("  {bot}: {n} decisions matched");
    }
}
