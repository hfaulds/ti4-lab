//! Measurements for the learned value network (src/learn/net.rs).
//!
//!   cargo run --release --bin learned -- bench [--model dev] [--shard learn/data/warm/shard-00000.safetensors.zst]
//!   cargo run --release --bin learned -- scale [--model dev] [--games 4]
//!
//! `bench`: µs per position of the forward pass, by batch size (one thread),
//! and of encoding a live position.
//! `scale`: over the action-phase decisions of scorer games, the spread
//! (standard deviation across a decision's candidates) of `evaluate` and of
//! the network's share for `me`; their ratio (÷ weights.vp) is the
//! `learnedScale` that gives the learned term the same spread as `evaluate`.
use std::path::PathBuf;
use std::time::Instant;

use ti4_engine::actions::GameAction;
use ti4_engine::arena::arena::{play_game, ArenaOptions, FactionPool, GameJob, MapPool};
use ti4_engine::bots::scorer::{default_scorer, ScorerBot};
use ti4_engine::bots::value::evaluate;
use ti4_engine::engine::helpers::open_prompts;
use ti4_engine::learn::encode::{encode_with, Encoded, Shared};
use ti4_engine::learn::net::{value_net_named, Inputs};
use ti4_engine::learn::shard::Batch;
use ti4_engine::state::{GameState, Phase, PlayerId};

fn arg(args: &[String], key: &str, default: &str) -> String {
    args.iter().position(|a| a == key).and_then(|i| args.get(i + 1)).cloned().unwrap_or_else(|| default.to_string())
}

fn std_dev(v: &[f64]) -> f64 {
    let m = v.iter().sum::<f64>() / v.len() as f64;
    (v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / v.len() as f64).sqrt()
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

fn positions(seed: i32, moves: usize) -> Vec<GameState> {
    let options = ArenaOptions { victory_points: 10, max_moves: moves, factions: FactionPool::All, maps: MapPool::Drafted };
    let job = GameJob { seed, rotation: 0, lineup: vec!["scorer".to_string(); 6] };
    let mut out = Vec::new();
    let mut observe = |state: &GameState, _: usize, _: PlayerId, _: &GameAction| out.push(state.clone());
    play_game(&job, &options, Some(&mut observe));
    out
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let model = arg(&args, "--model", "dev");
    let net = value_net_named(&model);
    match args.first().map(String::as_str) {
        Some("bench") => {
            let shard = PathBuf::from(arg(&args, "--shard", "learn/data/warm/shard-00000.safetensors.zst"));
            let batch = Batch::read(&shard).unwrap_or_else(|e| panic!("{}: {e}", shard.display()));
            let n = batch.n.min(2048);
            let inputs: Vec<Inputs> = (0..n).map(|i| Inputs::of_batch(&batch, i)).collect();
            let real: f64 = (0..n).map(|i| batch.system_mask[i * 64..(i + 1) * 64].iter().sum::<f32>() as f64).sum();
            println!("{model}: {n} positions, {:.1} real systems each", real / n as f64);
            // `--size S --reps R`: only batch size S, R passes over the
            // positions (fixed work, for timing with `time` on a busy machine).
            if let Some(i) = args.iter().position(|a| a == "--size") {
                let size: usize = args[i + 1].parse().unwrap();
                let reps: usize = arg(&args, "--reps", "5").parse().unwrap();
                let started = Instant::now();
                for _ in 0..reps {
                    for c in inputs.chunks(size) {
                        std::hint::black_box(net.evaluate_batch(c));
                    }
                }
                println!("  batch {size:>3}: {} positions in {:.2}s wall", n * reps, started.elapsed().as_secs_f64());
                return;
            }
            for size in [1usize, 4, 16, 32, 64, 256] {
                let started = Instant::now();
                let mut done = 0;
                while started.elapsed().as_secs_f64() < 1.5 {
                    for c in inputs.chunks(size) {
                        std::hint::black_box(net.evaluate_batch(c));
                    }
                    done += n;
                }
                println!("  batch {size:>3}: {:.1} µs/position", started.elapsed().as_secs_f64() * 1e6 / done as f64);
            }
            let states = positions(7, 400);
            let mut e = Encoded::new();
            let (mut shared_s, mut encode_s, mut count) = (0.0, 0.0, 0usize);
            let started = Instant::now();
            while started.elapsed().as_secs_f64() < 3.0 {
                for s in &states {
                    let t = Instant::now();
                    let shared = Shared::new(s);
                    shared_s += t.elapsed().as_secs_f64();
                    let t = Instant::now();
                    encode_with(s, s.seating[0], &shared, &mut e);
                    encode_s += t.elapsed().as_secs_f64();
                    count += 1;
                }
            }
            println!(
                "  encode: Shared::new {:.1} + encode_with {:.1} µs/position",
                shared_s * 1e6 / count as f64,
                encode_s * 1e6 / count as f64
            );
        }
        Some("scale") => {
            let games: i32 = arg(&args, "--games", "4").parse().unwrap();
            let mut options = default_scorer();
            options.learned = Some(net.clone());
            let bot = ScorerBot::new("measure", "", options.clone());
            let weights = options.weights;
            let (mut eval_sd, mut share_sd, mut net_sd) = (Vec::new(), Vec::new(), Vec::new());
            let mut agree = 0usize;
            for g in 0..games {
                let states = positions(5000 + g, 4000);
                for (i, state) in states.iter().enumerate() {
                    if i % 2 != 0 || state.phase != Phase::Action || state.tactical.is_some() {
                        continue;
                    }
                    let Some(me) = state.active_player else { continue };
                    if !open_prompts(state).is_empty() || state.actions_this_turn > 0 {
                        continue;
                    }
                    let candidates = bot.candidate_positions(state, me);
                    if candidates.len() < 3 {
                        continue;
                    }
                    let mut ev = Vec::new();
                    let mut sh = Vec::new();
                    let mut vp = Vec::new();
                    for ends in &candidates {
                        let encoded: Vec<Encoded> = ends
                            .iter()
                            .map(|s| {
                                let mut e = Encoded::new();
                                encode_with(s, me, &Shared::new(s), &mut e);
                                e
                            })
                            .collect();
                        let out = net.evaluate_batch(&encoded.iter().map(Inputs::from).collect::<Vec<_>>());
                        let k = ends.len() as f64;
                        ev.push(ends.iter().map(|s| evaluate(s, me, &weights)).sum::<f64>() / k);
                        sh.push(out.iter().map(|o| o.value[0] as f64).sum::<f64>() / k);
                        vp.push(out.iter().map(|o| o.vp[0] as f64 * 10.0).sum::<f64>() / k);
                    }
                    let argmax = |v: &[f64]| (0..v.len()).max_by(|&a, &b| v[a].partial_cmp(&v[b]).unwrap()).unwrap();
                    agree += (argmax(&ev) == argmax(&sh)) as usize;
                    eval_sd.push(std_dev(&ev));
                    share_sd.push(std_dev(&sh));
                    net_sd.push(std_dev(&vp));
                }
            }
            let n = eval_sd.len();
            let (e, s, v) = (median(eval_sd.clone()), median(share_sd.clone()), median(net_sd.clone()));
            let (em, sm) = (eval_sd.iter().sum::<f64>() / n as f64, share_sd.iter().sum::<f64>() / n as f64);
            println!("{model}: {n} decisions; spread across candidates (sd), median / mean:");
            println!("  evaluate: {e:.3} / {em:.3} (= {:.3} VP at weights.vp {})", e / weights.vp, weights.vp);
            println!("  share[me]: {s:.5} / {sm:.5}; predicted final VP[me]: {v:.4}");
            println!("  learnedScale matching medians: {:.1}; matching means: {:.1}", e / weights.vp / s, em / weights.vp / sm);
            println!("  same best candidate as evaluate: {:.0}%", 100.0 * agree as f64 / n as f64);
        }
        _ => panic!("usage: learned bench|scale [--model name]"),
    }
}
