//! Port of app/game/engine/effects: the rules for cards and abilities a player
//! chooses to use, as tables keyed by id.
pub mod agenda;
pub mod combat;
pub mod exploration;
pub mod general;
pub mod helpers;
pub mod leaders;
pub mod pok;
pub mod te;
pub mod types;

use std::sync::OnceLock;

pub use types::{Effect, EffectArea, EffectTable};

/// Merges tables as `Object.assign({}, ...tables)`: a later table's entry
/// replaces an earlier one with the same key and keeps the earlier position.
fn merge(tables: Vec<EffectTable>) -> EffectTable {
    let mut merged = EffectTable::new();
    for table in tables {
        for (key, effect) in table {
            merged.insert(key, effect);
        }
    }
    merged
}

/// Every effect the engine resolves (`effects()` in effects/index.ts). Built
/// on first use, merging the areas in the TypeScript's order.
pub fn effects() -> &'static EffectArea {
    static MERGED: OnceLock<EffectArea> = OnceLock::new();
    MERGED.get_or_init(|| {
        let areas = vec![
            general::general_effects(),
            combat::combat_effects(),
            agenda::agenda_effects(),
            exploration::exploration_effects(),
            pok::pok_effects(),
            leaders::leader_effects(),
            te::te_effects(),
        ];
        let mut action_cards = Vec::new();
        let mut abilities = Vec::new();
        let mut notes = Vec::new();
        let mut leaders = Vec::new();
        let mut relics = Vec::new();
        let mut explorations = Vec::new();
        let mut planets = Vec::new();
        for area in areas {
            action_cards.push(area.action_cards);
            abilities.push(area.abilities);
            notes.push(area.notes);
            leaders.push(area.leaders);
            relics.push(area.relics);
            explorations.push(area.explorations);
            planets.push(area.planets);
        }
        EffectArea {
            action_cards: merge(action_cards),
            abilities: merge(abilities),
            notes: merge(notes),
            leaders: merge(leaders),
            relics: merge(relics),
            explorations: merge(explorations),
            planets: merge(planets),
        }
    })
}
