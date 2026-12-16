//! Plays arena games in Rust, as `yarn arena` and recordTraces.ts do.
//!
//!   cargo run --release --bin arena -- --bots scorer,baseline --seeds 10 [--first-seed 1]
//!       [--fixed] [--factions all|test] [--threads N]
//!   cargo run --release --bin arena -- --check traces/base [--only 1-0]
//!   cargo run --release --bin arena -- --bots a,b --first-seed 3 --record game.jsonl
//!
//! --record plays one game (rotation 0, bots seated in order, repeating to fill
//! the six seats) and writes its start and every move, for
//! `yarn arena:import game.jsonl` to save into the app.
//!
//! Factions default to "all" (as recordTraces.ts plays). With --check, each
//! trace's seed, rotation and lineup are replayed from scratch and every move,
//! digest and the winner must match the TypeScript game.
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use serde_json::Value;
use ti4_engine::actions::GameAction;
use ti4_engine::arena::arena::{
    factions_for, initial_state, play_game, schedule, ArenaOptions, FactionPool, GameJob, GameResult, MapPool, DEFAULT_OPTIONS,
};
use ti4_engine::canon::digest;
use ti4_engine::state::{GameState, PlayerId};

/// `bots.split(/,(?![^,:]*=)/)`: commas between bots, not inside settings.
fn split_bots(spec: &str) -> Vec<String> {
    let chars: Vec<char> = spec.chars().collect();
    let mut out = Vec::new();
    let mut current = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c == ',' {
            let rest: String = chars[i + 1..].iter().take_while(|&&c| c != ',' && c != ':').collect();
            let followed_by_eq = chars.get(i + 1 + rest.chars().count()) == Some(&'=') || rest.contains('=');
            if !followed_by_eq {
                out.push(std::mem::take(&mut current));
                continue;
            }
        }
        current.push(c);
    }
    out.push(current);
    out
}

fn run_parallel<T: Send + Sync, R: Send>(items: Vec<T>, threads: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, R)>> = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..threads.max(1) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some(item) = items.get(i) else { break };
                let r = f(item);
                results.lock().unwrap().push((i, r));
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by_key(|r| r.0);
    results.into_iter().map(|r| r.1).collect()
}

struct Trace {
    name: String,
    job: GameJob,
    start: String,
    moves: Vec<(PlayerId, Value, String)>,
    end: Value,
}

fn load_trace(path: &PathBuf) -> Trace {
    let text = fs::read_to_string(path).expect("trace");
    let mut lines = text.lines();
    let header: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    let mut moves = Vec::new();
    let mut end = Value::Null;
    for line in lines {
        let v: Value = serde_json::from_str(line).unwrap();
        if v.get("a").is_some() {
            moves.push((v["p"].as_i64().unwrap() as PlayerId, v["a"].clone(), v["d"].as_str().unwrap().to_string()));
        } else if v.get("end").is_some() {
            end = v;
        }
    }
    Trace {
        name: path.file_stem().unwrap().to_string_lossy().to_string(),
        job: GameJob {
            seed: header["seed"].as_i64().unwrap() as i32,
            rotation: header["rotation"].as_u64().unwrap() as usize,
            lineup: header["lineup"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect(),
        },
        start: header["start"].as_str().unwrap().to_string(),
        moves,
        end,
    }
}

fn check_trace(trace: &Trace) -> Result<String, String> {
    let mut options = ArenaOptions { factions: FactionPool::All, ..DEFAULT_OPTIONS };
    if digest(&initial_state(&trace.job, &options)) != trace.start {
        options.maps = MapPool::Fixed;
        if digest(&initial_state(&trace.job, &options)) != trace.start {
            return Err("starting state differs with both drafted and fixed maps".into());
        }
    }
    let mut first_difference: Option<String> = None;
    let mut last_digest = String::new();
    let mut observe = |state: &GameState, n: usize, player: PlayerId, action: &GameAction| {
        if first_difference.is_some() {
            return;
        }
        let i = n - 1;
        let Some((p, a, d)) = trace.moves.get(i) else {
            first_difference = Some(format!("move {i}: the Rust game goes on past the trace's {} moves", trace.moves.len()));
            return;
        };
        let ours = serde_json::to_value(action).unwrap();
        if *p != player || *a != ours {
            first_difference = Some(format!("move {i}: ts p{p} {a}\n    rust p{player} {ours}"));
            return;
        }
        let dg = digest(state);
        if dg != *d {
            first_difference = Some(format!("move {i}: same move, different state digest"));
        }
        last_digest = dg;
    };
    let result = play_game(&trace.job, &options, Some(&mut observe));
    if let Some(d) = first_difference {
        return Err(d);
    }
    if result.moves != trace.moves.len() {
        return Err(format!("Rust game ended after {} of {} moves", result.moves, trace.moves.len()));
    }
    if trace.end["end"].as_str() != Some(last_digest.as_str()) {
        return Err("final digest differs".into());
    }
    let ts_winner = trace.end["winner"].as_i64().map(|w| w as PlayerId);
    if ts_winner != result.winner {
        return Err(format!("winner differs: ts {ts_winner:?}, rust {:?}", result.winner));
    }
    Ok(format!(
        "{} moves, winner {:?}, {} ({:.1}s)",
        result.moves,
        result.winner,
        result.end_reason.as_str(),
        result.ms / 1000.0
    ))
}

fn summarize(games: &[GameResult]) {
    let mut by_bot: BTreeMap<String, (usize, usize, i64, usize, usize)> = BTreeMap::new();
    let mut reasons: BTreeMap<&str, usize> = BTreeMap::new();
    for g in games {
        *reasons.entry(g.end_reason.as_str()).or_default() += 1;
        for s in &g.seats {
            let e = by_bot.entry(s.bot.clone()).or_default();
            e.0 += 1;
            e.1 += s.won as usize;
            e.2 += s.vp as i64;
            e.3 += s.decisions;
            e.4 += s.fallbacks;
        }
    }
    println!("end reasons: {reasons:?}");
    for (bot, (seats, wins, vp, decisions, fallbacks)) in by_bot {
        println!(
            "  {bot}: {seats} seats, win rate {:.3}, mean VP {:.2}, fallback rate {:.4}",
            wins as f64 / seats as f64,
            vp as f64 / seats as f64,
            if decisions > 0 { fallbacks as f64 / decisions as f64 } else { 0.0 }
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut bots = "scorer".to_string();
    let mut seeds = 1usize;
    let mut first = 1i32;
    let mut options = ArenaOptions { factions: FactionPool::All, ..DEFAULT_OPTIONS };
    let mut threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let mut check: Option<PathBuf> = None;
    let mut only: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut quiet = false;
    let mut record: Option<PathBuf> = None;
    let mut i = 0;
    let value = |i: usize| args.get(i + 1).cloned().unwrap_or_else(|| panic!("{} needs a value", args[i]));
    while i < args.len() {
        match args[i].as_str() {
            "--bots" => bots = value(i),
            "--seeds" => seeds = value(i).parse().unwrap(),
            "--first-seed" => first = value(i).parse().unwrap(),
            "--threads" | "--workers" => threads = value(i).parse().unwrap(),
            "--check" => check = Some(PathBuf::from(value(i))),
            "--only" => only = Some(value(i)),
            "--out" => out = Some(PathBuf::from(value(i))),
            "--record" => record = Some(PathBuf::from(value(i))),
            "--quiet" => {
                quiet = true;
                i += 1;
                continue;
            }
            "--factions" => {
                options.factions = if value(i) == "test" { FactionPool::Test } else { FactionPool::All };
            }
            "--maps" => options.maps = if value(i) == "fixed" { MapPool::Fixed } else { MapPool::Drafted },
            "--fixed" => {
                options.maps = MapPool::Fixed;
                i += 1;
                continue;
            }
            other => panic!("unknown argument {other}"),
        }
        i += 2;
    }

    let started = Instant::now();
    if let Some(dir) = check {
        let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
            .expect("traces dir")
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
            .filter(|p| only.as_ref().is_none_or(|o| p.file_stem().unwrap().to_string_lossy() == *o))
            .collect();
        paths.sort();
        let traces: Vec<Trace> = paths.iter().map(load_trace).collect();
        let results = run_parallel(traces, threads, |t| {
            let r = check_trace(t);
            match &r {
                Ok(s) => println!("{}: match, {s}", t.name),
                Err(e) => println!("{}: DIFFERS\n    {e}", t.name),
            }
            r.is_ok()
        });
        let ok = results.iter().filter(|&&r| r).count();
        let secs = started.elapsed().as_secs_f64();
        println!(
            "\n{ok}/{} games reproduce the TypeScript traces exactly ({secs:.1}s, {:.2} games/s on {threads} threads)",
            results.len(),
            results.len() as f64 / secs
        );
        return;
    }

    let names = split_bots(&bots);
    if let Some(path) = record {
        let seats = factions_for(first, options.factions).len();
        let job = GameJob { seed: first, rotation: 0, lineup: (0..seats).map(|s| names[s % names.len()].clone()).collect() };
        let header = serde_json::json!({
            "seed": job.seed, "lineup": job.lineup, "victoryPoints": options.victory_points,
            "factions": if options.factions == FactionPool::Test { "test" } else { "all" },
            "maps": if options.maps == MapPool::Fixed { "fixed" } else { "drafted" },
        });
        let mut lines = vec![header.to_string()];
        let mut observe = |_: &GameState, _: usize, player: PlayerId, action: &GameAction| {
            lines.push(serde_json::json!({"p": player, "a": action}).to_string());
        };
        let r = play_game(&job, &options, Some(&mut observe));
        fs::write(&path, lines.join("\n") + "\n").expect("write --record");
        println!("seed {}: {} after {} rounds, {} moves ({:.1}s)", first, r.end_reason.as_str(), r.rounds, r.moves, r.ms / 1000.0);
        for s in &r.seats {
            println!("  seat {} {:?} {} {} VP{}", s.seat, s.faction, s.bot, s.vp, if s.won { "  winner" } else { "" });
        }
        println!("recorded to {}", path.display());
        return;
    }
    let seed_list: Vec<i32> = (0..seeds as i32).map(|k| first + k).collect();
    let jobs = schedule(&names, &seed_list);
    println!("{} games on {threads} threads", jobs.len());
    let games = run_parallel(jobs, threads, |job| {
        let r = play_game(job, &options, None);
        if !quiet { println!(
            "seed {} rotation {}: {} after {} rounds, {} moves, winner {:?} ({:.1}s)",
            r.job.seed,
            r.job.rotation,
            r.end_reason.as_str(),
            r.rounds,
            r.moves,
            r.winner,
            r.ms / 1000.0
        ); }
        r
    });
    if let Some(path) = &out {
        // One line per game: seed, rotation, end reason, winner, and each seat's bot, VP and win.
        let lines: Vec<String> = games
            .iter()
            .map(|r| {
                let seats: Vec<serde_json::Value> = r
                    .seats
                    .iter()
                    .map(|s| serde_json::json!({
                        "seat": s.seat, "bot": s.bot, "vp": s.vp, "won": s.won,
                        "decisions": s.decisions, "decide_ms": (s.decide_ms * 10.0).round() / 10.0,
                        "trades": {"proposed": s.trades.proposed, "accepted": s.trades.accepted},
                    }))
                    .collect();
                serde_json::json!({
                    "seed": r.job.seed, "rotation": r.job.rotation, "end": r.end_reason.as_str(),
                    "rounds": r.rounds, "winner": r.winner, "seats": seats
                })
                .to_string()
            })
            .collect();
        fs::write(path, lines.join("\n") + "\n").expect("write --out");
    }
    let secs = started.elapsed().as_secs_f64();
    summarize(&games);
    println!(
        "{} games in {secs:.1}s: {:.1} games/min on {threads} threads",
        games.len(),
        games.len() as f64 / secs * 60.0
    );
}
