//! The inference part of app/game/bots/cards/picks.ts: random exploration
//! picks, decided by the game's state.
use crate::engine::phases::available_strategy_cards;
use crate::state::{GameState, PlayerId};

/// Mixes the bits of a number, for drawing from a game's state without its generator.
fn mix(n: i32) -> f64 {
    let mut n = n;
    n = (n ^ ((n as u32) >> 16) as i32).wrapping_mul(0x85ebca6bu32 as i32);
    n = (n ^ ((n as u32) >> 13) as i32).wrapping_mul(0xc2b2ae35u32 as i32);
    ((n ^ ((n as u32) >> 16) as i32) as u32) as f64 / 4294967296.0
}

pub fn exploration_pick(state: &GameState, seat: PlayerId, share: f64) -> Option<String> {
    if share <= 0.0 {
        return None;
    }
    let key = state.rng
        ^ (seat + 1).wrapping_mul(0x9e3779b1u32 as i32)
        ^ state.round.wrapping_mul(0x27d4eb2f);
    if mix(key) >= share {
        return None;
    }
    let cards = available_strategy_cards(state);
    let i = (mix(key ^ 0x5bd1e995) * cards.len() as f64).floor() as usize;
    cards.get(i).cloned()
}
