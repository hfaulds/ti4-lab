//! Replays recorded games through the Rust engine and reports, per trace, how
//! many moves match the TypeScript engine before the first divergence.
//!
//!   cargo run --release --bin parity -- [traces/base] [--only 1-0] [--diff]
//!
//! With --diff, the first divergence of each failing trace is compared with
//! the TypeScript state (via scripts/stateAt.ts) and the differing JSON paths
//! are printed. A move whose code is not ported yet shows the todo!() message.
use std::fs;
use std::panic;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use ti4_engine::actions::GameAction;
use ti4_engine::canon::{canonical, digest};
use ti4_engine::engine::apply_action;
use ti4_engine::state::GameState;

struct Move {
    player: i32,
    action: GameAction,
    raw: Value,
    digest: String,
}

enum Outcome {
    Match(usize),
    Diverged { at: usize, state: GameState, why: String },
}

fn replay(initial: &GameState, moves: &[Move]) -> Outcome {
    let mut state = initial.clone();
    for (i, m) in moves.iter().enumerate() {
        let before = state.clone();
        let result = panic::catch_unwind(panic::AssertUnwindSafe(|| apply_action(&before, m.player, &m.action)));
        match result {
            Err(payload) => {
                let msg = payload
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| "panic".into());
                return Outcome::Diverged { at: i, state: before, why: format!("panicked: {msg}") };
            }
            Ok(Err(e)) => return Outcome::Diverged { at: i, state: before, why: format!("rejected: {e}") },
            Ok(Ok(next)) => {
                let d = digest(&next);
                if d != m.digest {
                    return Outcome::Diverged { at: i, state: next, why: "state differs".into() };
                }
                state = next;
            }
        }
    }
    Outcome::Match(moves.len())
}

fn load(path: &Path) -> (GameState, Vec<Move>) {
    let text = fs::read_to_string(path).expect("trace");
    let mut lines = text.lines();
    let header: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    let initial: GameState = serde_json::from_value(header["initial"].clone()).expect("initial state");
    let mut moves = Vec::new();
    for line in lines {
        let v: Value = serde_json::from_str(line).unwrap();
        if v.get("a").is_none() {
            continue;
        }
        moves.push(Move {
            player: v["p"].as_i64().unwrap() as i32,
            action: serde_json::from_value(v["a"].clone()).expect("action"),
            raw: v["a"].clone(),
            digest: v["d"].as_str().unwrap().to_string(),
        });
    }
    (initial, moves)
}

/// JSON paths where two values differ, at most `limit`.
fn diff(a: &Value, b: &Value, path: String, out: &mut Vec<String>, limit: usize) {
    if out.len() >= limit || a == b {
        return;
    }
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let mut keys: Vec<&String> = x.keys().chain(y.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                let (va, vb) = (x.get(k).unwrap_or(&Value::Null), y.get(k).unwrap_or(&Value::Null));
                diff(va, vb, format!("{path}.{k}"), out, limit);
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (va, vb)) in x.iter().zip(y).enumerate() {
                diff(va, vb, format!("{path}[{i}]"), out, limit);
            }
        }
        _ => {
            let short = |v: &Value| {
                let s = v.to_string();
                if s.len() > 160 { format!("{}…", &s[..160]) } else { s }
            };
            out.push(format!("{path}: rust {} | ts {}", short(a), short(b)));
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let show_diff = args.iter().any(|a| a == "--diff");
    let only = args.iter().position(|a| a == "--only").map(|i| args[i + 1].clone());
    let dir = args
        .iter()
        .find(|a| !a.starts_with("--") && Some(*a) != only.as_ref())
        .cloned()
        .unwrap_or_else(|| "traces/base".into());
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("trace directory")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .filter(|p| only.as_ref().is_none_or(|o| p.file_stem().unwrap().to_str() == Some(o)))
        .collect();
    files.sort();
    panic::set_hook(Box::new(|_| {}));

    let (mut total, mut matched, mut full) = (0usize, 0usize, 0usize);
    for file in &files {
        let (initial, moves) = load(file);
        total += moves.len();
        let name = file.file_stem().unwrap().to_string_lossy();
        match replay(&initial, &moves) {
            Outcome::Match(n) => {
                matched += n;
                full += 1;
                println!("{name}: all {n} moves match");
            }
            Outcome::Diverged { at, state, why } => {
                matched += at;
                let m = &moves[at];
                let action = m.raw.to_string();
                let action = if action.len() > 200 { format!("{}…", &action[..200]) } else { action };
                println!("{name}: {at}/{} moves match; move {at} (player {}) {why}\n    action {action}", moves.len(), m.player);
                if show_diff && why == "state differs" {
                    let ts = Command::new("fnm")
                        .args(["exec", "--using=22.12.0", "npx", "tsx", "engine-rs/scripts/stateAt.ts"])
                        .arg(fs::canonicalize(file).unwrap())
                        .arg((at + 1).to_string())
                        .current_dir(std::env::var("TI4_REPO").unwrap_or_else(|_| "..".into()))
                        .output()
                        .expect("run stateAt.ts");
                    let ts: Value = serde_json::from_slice(&ts.stdout).expect("TS state JSON");
                    let rust: Value = serde_json::from_str(&canonical(&state)).unwrap();
                    let mut out = Vec::new();
                    diff(&rust, &ts, String::new(), &mut out, 20);
                    for line in out {
                        println!("    {line}");
                    }
                }
            }
        }
    }
    println!(
        "\n{full}/{} traces match fully; {matched}/{total} moves ({:.1}%) before first divergences",
        files.len(),
        100.0 * matched as f64 / total.max(1) as f64
    );
}
