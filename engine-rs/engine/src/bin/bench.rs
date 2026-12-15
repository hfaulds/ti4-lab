//! Times replaying the recorded games with apply_action alone (no digests).
use std::fs;
use std::time::Instant;
use serde_json::Value;
use ti4_engine::{actions::GameAction, engine::apply_action, state::GameState};

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| "traces/base".into());
    let mut games = Vec::new();
    for e in fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_none_or(|x| x != "jsonl") { continue; }
        let text = fs::read_to_string(&p).unwrap();
        let mut lines = text.lines();
        let h: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        let s: GameState = serde_json::from_value(h["initial"].clone()).unwrap();
        let moves: Vec<(i32, GameAction)> = lines
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|v| v.get("a").is_some())
            .map(|v| (v["p"].as_i64().unwrap() as i32, serde_json::from_value(v["a"].clone()).unwrap()))
            .collect();
        games.push((s, moves));
    }
    let start = Instant::now();
    let mut n = 0;
    for (s, moves) in &games {
        let mut state = s.clone();
        for (p, a) in moves {
            state = apply_action(&state, *p, a).expect("legal");
            n += 1;
        }
    }
    let t = start.elapsed().as_secs_f64();
    println!("{n} moves in {t:.2}s: {:.1} µs/move", 1e6 * t / n as f64);
}
