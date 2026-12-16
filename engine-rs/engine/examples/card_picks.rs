//! Tallies strategy-card picks by bot, card kind and pick position.
//!   cargo run --release --example card_picks -- BOT_A BOT_B SEEDS FIRST
use std::collections::BTreeMap;
use ti4_engine::actions::GameAction;
use ti4_engine::arena::arena::{play_game, schedule, ArenaOptions, FactionPool, DEFAULT_OPTIONS};
use ti4_engine::engine::strategic::strategy_kind;
use ti4_engine::state::{GameState, Phase};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let names = vec![a[0].clone(), a[1].clone()];
    let seeds: Vec<i32> = (0..a[2].parse::<i32>().unwrap()).map(|k| a[3].parse::<i32>().unwrap() + k).collect();
    let options = ArenaOptions { factions: FactionPool::All, ..DEFAULT_OPTIONS };
    let mut tally: BTreeMap<(usize, String, usize), usize> = BTreeMap::new();
    for job in schedule(&names, &seeds) {
        let mut picks_this_round = 0;
        let mut round = 0;
        let mut observe = |s: &GameState, _: usize, p: i32, act: &GameAction| {
            if let GameAction::PickStrategyCard { card } = act {
                if s.round != round { round = s.round; picks_this_round = 0; }
                let bot = names.iter().position(|n| *n == job.lineup[p as usize]).unwrap();
                *tally.entry((bot, strategy_kind(card), picks_this_round.min(2))).or_insert(0) += 1;
                picks_this_round += 1;
                let _ = Phase::Strategy;
            }
        };
        play_game(&job, &options, Some(&mut observe));
    }
    for bot in 0..2 {
        println!("{}", if bot == 0 { "A" } else { "B" });
        for pos in 0..3 {
            let row: Vec<String> = tally.iter().filter(|((b, _, p), _)| *b == bot && *p == pos)
                .map(|((_, k, _), n)| format!("{k} {n}")).collect();
            println!("  pick {}: {}", ["1st", "2nd", "3rd+"][pos], row.join(", "));
        }
    }
}
