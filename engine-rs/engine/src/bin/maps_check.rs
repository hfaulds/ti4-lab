//! Checks `arena::maps::drafted_map` against the TypeScript `draftedMap`.
//!
//!   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/bots_maps.ts $(seq 1 300) > /tmp/maps.jsonl
//!   cargo run --release --bin maps_check -- /tmp/maps.jsonl [traces/base]
//!
//! Each line of the first file is `{seed, map}` from scripts/bots_maps.ts. With
//! a trace directory, each trace header's `start` digest is also compared with
//! testGame({seed, factions, victoryPoints, map: draftedMap(seed)}), taking
//! the factions from the header's initial state.
use std::fs;

use serde_json::Value;
use ti4_engine::arena::maps::drafted_map;
use ti4_engine::canon::digest;
use ti4_engine::engine::testing::{test_game, TestGameOptions};
use ti4_engine::state::FactionId;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let text = fs::read_to_string(&args[0]).expect("maps file");
    let (mut ok, mut bad) = (0, 0);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let row: Value = serde_json::from_str(line).expect("json");
        let seed = row["seed"].as_i64().unwrap() as i32;
        let got = serde_json::to_value(drafted_map(seed)).unwrap();
        if got == row["map"] {
            ok += 1;
        } else {
            bad += 1;
            println!("seed {seed}: map differs");
        }
    }
    println!("maps: {ok} match, {bad} differ");

    if let Some(dir) = args.get(1) {
        let (mut ok, mut fixed_ok, mut bad) = (0, 0, 0);
        let mut paths: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
        paths.sort();
        for path in paths.into_iter().filter(|p| p.extension().is_some_and(|e| e == "jsonl")) {
            let text = fs::read_to_string(&path).unwrap();
            let header: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
            let seed = header["seed"].as_i64().unwrap() as i32;
            let initial = &header["initial"];
            let players = initial["players"].as_object().unwrap();
            let factions: Vec<FactionId> =
                players.values().map(|p| serde_json::from_value(p["faction"].clone()).unwrap()).collect();
            let vp = initial["options"]["victoryPoints"].as_i64().unwrap() as i32;
            let state = test_game(TestGameOptions {
                factions: Some(factions),
                seed: Some(seed),
                victory_points: Some(vp),
                map: Some(drafted_map(seed)),
                ..Default::default()
            });
            let start = header["start"].as_str().unwrap();
            if digest(&state) == start {
                ok += 1;
                continue;
            }
            // Traces recorded with --fixed use testGame's default map.
            let fixed = test_game(TestGameOptions {
                factions: Some(players.values().map(|p| serde_json::from_value(p["faction"].clone()).unwrap()).collect()),
                seed: Some(seed),
                victory_points: Some(vp),
                ..Default::default()
            });
            if digest(&fixed) == start {
                fixed_ok += 1;
            } else {
                bad += 1;
                println!("{}: start digest differs", path.display());
            }
        }
        println!("trace starts: {ok} match with the drafted map, {fixed_ok} with the fixed map (--fixed traces), {bad} differ");
    }
}
