//! Port of app/game/engine/thundersEdge.ts: Thunder's Edge breakthroughs,
//! synergy and expeditions.
use indexmap::IndexMap;

use crate::data::{breakthroughs_by_id, TechColor};
use crate::engine::helpers::{ensure, log, player_name, roll_die, LogExtra};
use crate::engine::Result;
use crate::state::{GameState, PlayerId};

const ALL_COLORS: [TechColor; 4] =
    [TechColor::Biotic, TechColor::Cybernetic, TechColor::Propulsion, TechColor::Warfare];

/// Slices of the expedition token; the 6th places Thunder's Edge.
pub const EXPEDITION_SLICES: i32 = 6;

pub fn has_breakthrough(state: &GameState, id: PlayerId) -> bool {
    state.players.get(&id).and_then(|p| p.breakthrough.as_ref()).is_some_and(|b| b.unlocked)
}

/// The player's breakthrough, if they have gained it and it is ready.
pub fn ready_breakthrough(state: &GameState, id: PlayerId, breakthrough: &str) -> bool {
    state
        .players
        .get(&id)
        .and_then(|p| p.breakthrough.as_ref())
        .is_some_and(|own| own.unlocked && own.id == breakthrough && !own.exhausted)
}

pub fn exhaust_breakthrough(state: &mut GameState, id: PlayerId, breakthrough: &str) -> Result<()> {
    ensure(ready_breakthrough(state, id, breakthrough), "Your breakthrough is exhausted.")?;
    state.players.get_mut(&id).and_then(|p| p.breakthrough.as_mut()).expect("breakthrough is ready").exhausted = true;
    Ok(())
}

/// Gives a player their breakthrough and makes the breakthrough roll; on a 1
/// or a 10 The Fracture would enter play.
pub fn gain_breakthrough(state: &mut GameState, id: PlayerId) {
    let Some(own) = state.players.get_mut(&id).and_then(|p| p.breakthrough.as_mut()) else { return };
    if own.unlocked {
        return;
    }
    own.unlocked = true;
    let own_id = own.id.clone();
    let name = breakthroughs_by_id().get(&own_id).map_or(own_id, |b| b.name.clone());
    let roll = roll_die(state);
    log(
        state,
        format!("{} gained their breakthrough, {name} (breakthrough roll {roll}).", player_name(state, id)),
        LogExtra::player(id),
    );
    if (roll == 1 || roll == 10) && state.fracture != Some(true) {
        state.fracture = Some(true);
        log(state, "The Fracture enters play.", LogExtra::default());
    }
}

/// Technology colors that can stand in for one another for a player: those
/// of their breakthrough's synergy, or every color with The Quantumcore.
pub fn synergy_colors(state: &GameState, id: PlayerId) -> Vec<TechColor> {
    let Some(player) = state.players.get(&id) else { return Vec::new() };
    if player.relics.iter().any(|r| r == "quantumcore") {
        return ALL_COLORS.to_vec();
    }
    let Some(breakthrough) = player.breakthrough.as_ref().filter(|b| b.unlocked) else { return Vec::new() };
    breakthroughs_by_id().get(&breakthrough.id).map_or_else(Vec::new, |b| b.synergy.clone())
}

/// Uses synergy to cover missing prerequisites with spare technologies of the
/// other color in the pair. `owned` holds the technologies not yet used.
pub fn apply_synergy(
    state: &GameState,
    id: PlayerId,
    owned: &mut IndexMap<TechColor, i32>,
    missing: &mut Vec<TechColor>,
) {
    let flexible = synergy_colors(state, id);
    for color in missing.clone() {
        if !flexible.contains(&color) {
            continue;
        }
        let Some(spare) = flexible.iter().copied().find(|&other| other != color && owned.get(&other).copied().unwrap_or(0) > 0)
        else {
            continue;
        };
        *owned.get_mut(&spare).expect("spare is owned") -= 1;
        let index = missing.iter().position(|&c| c == color).expect("color is missing");
        missing.remove(index);
    }
}
