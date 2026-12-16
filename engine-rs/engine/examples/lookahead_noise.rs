//! Two measurements of the fixed-depth lookahead (TRAINING.md, "Search"):
//! 1. noise: per position, the top 4 candidates' lookahead change over
//!    TURNS turns, under 8 reshuffles of dice and decks each. Spread within a
//!    candidate (reshuffles) against spread between candidates.
//! 2. opponent model: at each turn, the lookahead's predicted move (best of
//!    the policy's top 2 by own value) against the move the bot plays.
//!   cargo run --release --example lookahead_noise -- BOT TURNS SEEDS FIRST
use ti4_engine::actions::GameAction;
use ti4_engine::arena::arena::{play_game, ArenaOptions, FactionPool, GameJob, DEFAULT_OPTIONS};
use ti4_engine::arena::bots::{bot_named, scorer_bot};
use ti4_engine::engine::helpers::open_prompts;
use ti4_engine::state::{GameState, Phase};

fn sd(xs: &[f64]) -> f64 {
    let m = xs.iter().sum::<f64>() / xs.len() as f64;
    (xs.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (xs.len() as f64 - 1.0).max(1.0)).sqrt()
}
fn key(a: &GameAction) -> String {
    serde_json::to_string(a).unwrap()
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (bot, turns) = (&a[0], a[1].parse::<usize>().unwrap());
    let options = ArenaOptions { factions: FactionPool::All, ..DEFAULT_OPTIONS };
    let probe = scorer_bot(bot).expect("a scorer bot");
    let salts: Vec<i32> = (0..8).map(|k| 7001 + k * 131).collect();
    let (mut within, mut between, mut gap12, mut flips, mut positions) = (vec![], vec![], vec![], 0.0, 0);
    let (mut model_ok, mut in_top2, mut top1_ok, mut moves) = (0, 0, 0, 0);
    let mut kind_miss: std::collections::BTreeMap<&str, (usize, usize)> = Default::default();
    for k in 0..a[2].parse::<i32>().unwrap() {
        let seed = a[3].parse::<i32>().unwrap() + k;
        let job = GameJob { seed, rotation: 0, lineup: vec![bot.clone(); 6] };
        let mut states: Vec<GameState> = Vec::new();
        let mut observe = |s: &GameState, _: usize, _: i32, _: &GameAction| {
            let ok = s.phase == Phase::Action && open_prompts(s).is_empty() && s.tactical.is_none()
                && s.strategic.is_none() && s.pending.is_none() && s.actions_this_turn == 0 && s.transactions.is_empty()
                && s.active_player.is_some_and(|p| !s.players[&p].passed);
            if ok && s.version % 5 == 0 { states.push(s.clone()); }
        };
        play_game(&job, &options, Some(&mut observe));
        let mut actual_bot = bot_named(bot);
        for s in states.iter().take(25) {
            let id = s.active_player.unwrap();
            // 2. opponent model
            if let Some(actual) = actual_bot.decide(s, id) {
                let kind = match actual { GameAction::Pass => "pass", GameAction::ActivateSystem { .. } => "tactical",
                    GameAction::StrategicAction { .. } => "strategic", _ => "other" };
                if kind != "other" {
                    let (model, top) = probe.reply_model(s, id);
                    moves += 1;
                    let e = kind_miss.entry(kind).or_default();
                    e.1 += 1;
                    if model.as_ref().is_some_and(|m| key(m) == key(&actual)) { model_ok += 1; e.0 += 1; }
                    if top.iter().any(|t| key(t) == key(&actual)) { in_top2 += 1; }
                    if top.first().is_some_and(|t| key(t) == key(&actual)) { top1_ok += 1; }
                }
            }
            // 1. noise
            let cands = probe.lookahead_samples(s, id, turns, 4, &salts);
            if cands.len() < 2 { continue; }
            positions += 1;
            let means: Vec<f64> = cands.iter().map(|(_, _, d)| d.iter().sum::<f64>() / d.len() as f64).collect();
            for (_, _, d) in &cands { within.push(sd(d)); }
            between.push(sd(&means));
            let mut totals: Vec<f64> = cands.iter().zip(&means).map(|((_, sc, _), m)| sc + m).collect();
            let best = (0..totals.len()).max_by(|&x, &y| totals[x].total_cmp(&totals[y])).unwrap();
            totals.sort_by(|x, y| y.total_cmp(x));
            gap12.push(totals[0] - totals[1]);
            let mut f = 0;
            for i in 0..salts.len() {
                let pick = (0..cands.len()).max_by(|&x, &y| (cands[x].1 + cands[x].2[i]).total_cmp(&(cands[y].1 + cands[y].2[i]))).unwrap();
                if pick != best { f += 1; }
            }
            flips += f as f64 / salts.len() as f64;
        }
    }
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let mut g = gap12.clone(); g.sort_by(|x, y| x.total_cmp(y));
    println!("noise, {turns} turn(s), {positions} positions, in VP:");
    println!("  lookahead change, spread across reshuffles of one candidate (mean SD): {:.4}", mean(&within));
    println!("  lookahead change, spread between candidates' means (mean SD):         {:.4}", mean(&between));
    println!("  gap between the best two candidates' totals: median {:.4}", g[g.len() / 2]);
    println!("  a single reshuffle picks a different candidate than the 8-mean: {:.0}%", 100.0 * flips / positions as f64);
    println!("opponent model, {moves} moves:");
    println!("  model's predicted move = bot's move: {:.0}%", 100.0 * model_ok as f64 / moves as f64);
    println!("  bot's move in the policy's top 2: {:.0}%   policy top 1 = bot's move: {:.0}%",
        100.0 * in_top2 as f64 / moves as f64, 100.0 * top1_ok as f64 / moves as f64);
    for (k, (ok, n)) in kind_miss { println!("    bot chose {k}: model agreed {ok}/{n}"); }
}
