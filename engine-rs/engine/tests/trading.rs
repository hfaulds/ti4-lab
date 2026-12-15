//! `tradeNet` (engine-rs/TRAINING.md, "Trading"): answering transactions by
//! the learned network's result shares. Skipped when the model is missing
//! (models are not in git).
use std::path::PathBuf;

use ti4_engine::actions::GameAction;
use ti4_engine::arena::arena::{play_game, ArenaOptions, FactionPool, GameJob, MapPool};
use ti4_engine::arena::bots::bot_named;
use ti4_engine::bots::scorer::{public_view, trade_shares, trade_sides};
use ti4_engine::engine::apply_action;
use ti4_engine::engine::control::victory_points;
use ti4_engine::engine::helpers::open_prompts;
use ti4_engine::learn::encode::encode;
use ti4_engine::learn::net::{value_net_named, MODELS_DIR};
use ti4_engine::state::{GameState, Phase, PromissoryNote, TransactionSide};

const MODEL: &str = "gen-029";
const BASE: &str = "scorer:learned=gen-029,netShare=0.427,learnedScale=13.5";

fn have_model() -> bool {
    let path = PathBuf::from(format!("{MODELS_DIR}/{MODEL}.safetensors"));
    if !path.exists() {
        eprintln!("skipped: no {}", path.display());
    }
    path.exists()
}

/// A quiet action-phase position (no prompt, no tactical action, no offer)
/// from round 3 on, from a game of plain scorers.
fn midgame() -> GameState {
    let options = ArenaOptions { victory_points: 10, max_moves: 3000, factions: FactionPool::Test, maps: MapPool::Drafted };
    let job = GameJob { seed: 8_000_123, rotation: 0, lineup: vec!["scorer".to_string(); 6] };
    let mut found: Option<GameState> = None;
    let mut observe = |s: &GameState, _: usize, _, _: &GameAction| {
        if found.is_none()
            && s.round >= 3
            && s.phase == Phase::Action
            && s.tactical.is_none()
            && s.transactions.is_empty()
            && s.actions_this_turn == 0
            && open_prompts(s).is_empty()
            && s.active_player.is_some()
        {
            found = Some(s.clone());
        }
    };
    play_game(&job, &options, Some(&mut observe));
    found.expect("an action-phase position")
}

fn commodities(n: i32) -> TransactionSide {
    TransactionSide { trade_goods: None, commodities: Some(n), promissory_notes: None, relic_fragments: None, action_cards: None }
}

/// The clear leader (9 of 10 VP, the active player) offers 1 commodity for
/// 3 of ours: cheap for us by `evaluate` (commodities are worth less than
/// the trade good we get), but 3 trade goods to the leader.
fn leader_offer() -> (GameState, u8) {
    let mut state = midgame();
    let leader = state.active_player.unwrap();
    let me = *state.seating.iter().find(|&&p| p != leader).unwrap();
    // Trade Convoys lets the leader trade with anyone.
    state.players.get_mut(&leader).unwrap().promissory_notes_in_play.push(PromissoryNote { id: "convoys".into(), owner: me });
    let vp = victory_points(&state, leader);
    state.players.get_mut(&leader).unwrap().bonus_victory_points += 9 - vp;
    assert_eq!(victory_points(&state, leader), 9);
    state.players.get_mut(&leader).unwrap().commodities = 1;
    state.players.get_mut(&me).unwrap().commodities = 3;
    let offer = GameAction::ProposeTransaction { to: me, give: commodities(1), receive: commodities(3) };
    let state = apply_action(&state, leader, &offer).expect("the offer is legal");
    (state, me as u8)
}

fn accepts(bot: &str, state: &GameState, me: u8) -> bool {
    match bot_named(bot).decide(state, me as _) {
        Some(GameAction::AnswerTransaction { accept, .. }) => accept,
        other => panic!("expected an answer, got {other:?}"),
    }
}

#[test]
fn trade_net_refuses_feeding_the_leader() {
    if !have_model() {
        return;
    }
    let (state, me) = leader_offer();
    let t = &state.transactions[0];
    let accepted = apply_action(&state, me as _, &GameAction::AnswerTransaction { transaction: t.id, accept: true }).unwrap();
    let net = value_net_named(MODEL);
    let shares = trade_shares(&net, &[(&state, me as _), (&accepted, me as _), (&state, t.from), (&accepted, t.from)]);
    eprintln!("my share {:.4} -> {:.4}; the leader's {:.4} -> {:.4}", shares[0], shares[1], shares[2], shares[3]);
    assert!(shares[1] < shares[0], "my share falls");
    assert!(accepts(BASE, &state, me), "the old rule takes the trade (its own value rises)");
    assert!(!accepts(&format!("{BASE},tradeNet=1"), &state, me), "tradeNet refuses it");
}

#[test]
fn public_view_hides_only_private_items() {
    let state = midgame();
    let (seat, viewer) = (state.seating[0], state.seating[1]);
    let view = public_view(&state, seat, viewer);
    let (a, b) = (&state.players[&seat], &view.players[&seat]);
    assert_eq!(a.secret_objectives.len(), b.secret_objectives.len());
    assert_eq!(a.action_cards.len(), b.action_cards.len());
    assert!(b.secret_objectives.iter().all(|s| s == "hidden"));
    assert!(b.action_cards.iter().all(|s| s == "hidden"));
    assert_eq!(a.scored_secrets, b.scored_secrets);
    // Nothing of the viewer's or anyone else's changes, and seen from the
    // viewer the position encodes exactly as before.
    assert_eq!(encode(&state, viewer).players, encode(&view, viewer).players);
    assert_eq!(encode(&state, viewer).global, encode(&view, viewer).global);
    assert_eq!(encode(&state, viewer).objectives, encode(&view, viewer).objectives);
}

#[test]
fn trade_sides_stay_small() {
    let state = midgame();
    let me = state.seating[0];
    for &p in &state.seating[1..] {
        assert!(trade_sides(&state, me, p, true).len() <= 40);
    }
}
