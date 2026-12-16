//! How often bot B's action-phase choice equals bot A's, on A's games.
//!   cargo run --release --example search_agree -- BOT_A BOT_B SEEDS FIRST
use ti4_engine::actions::GameAction;
use ti4_engine::arena::arena::{play_game, ArenaOptions, FactionPool, GameJob, DEFAULT_OPTIONS};
use ti4_engine::arena::bots::bot_named;
use ti4_engine::engine::helpers::open_prompts;
use ti4_engine::state::{GameState, Phase};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let options = ArenaOptions { factions: FactionPool::All, ..DEFAULT_OPTIONS };
    let (mut same, mut total) = (0, 0);
    let mut kinds: std::collections::BTreeMap<String, (usize, usize)> = Default::default();
    for seed in 0..a[2].parse::<i32>().unwrap() {
        let seed = a[3].parse::<i32>().unwrap() + seed;
        let job = GameJob { seed, rotation: 0, lineup: vec![a[0].clone(); 6] };
        let mut bot_a = bot_named(&a[0]);
        let mut bot_b = bot_named(&a[1]);
        let mut positions: Vec<GameState> = Vec::new();
        let mut observe = |s: &GameState, _: usize, _: i32, _: &GameAction| {
            if s.phase == Phase::Action && open_prompts(s).is_empty() && s.tactical.is_none() && s.strategic.is_none()
                && s.pending.is_none() && s.actions_this_turn == 0 && s.transactions.is_empty()
                && s.version % 7 == 0 {
                positions.push(s.clone());
            }
        };
        play_game(&job, &options, Some(&mut observe));
        for s in positions.iter().take(30) {
            let id = s.active_player.unwrap();
            if s.players[&id].passed { continue; }
            let x = bot_a.decide(s, id);
            let y = bot_b.decide(s, id);
            let k = match &x { Some(GameAction::ActivateSystem { .. }) => "tactical", Some(GameAction::Pass) => "pass",
                Some(GameAction::StrategicAction { .. }) => "strategic", _ => "other" }.to_string();
            let e = kinds.entry(k).or_default();
            total += 1; e.1 += 1;
            if serde_json::to_value(&x).unwrap() == serde_json::to_value(&y).unwrap() { same += 1; e.0 += 1; }
        }
    }
    println!("agree {same}/{total}");
    for (k, (s, t)) in kinds { println!("  A chose {k}: B agreed {s}/{t}"); }
}
