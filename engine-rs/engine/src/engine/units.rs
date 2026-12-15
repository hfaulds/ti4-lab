//! Port of app/game/engine/units.ts: faction units whose printed abilities
//! change the general rules: Titans PDS that are also ground forces, mechs
//! that lose their abilities under Articles of War, and the like.
use crate::data::is_ground_force;
use crate::engine::helpers::{count_of, total_units, unit_of};
use crate::state::{FactionId, GameState, PlayerId, UnitGroup, UnitType};

/// Articles of War strips mechs of their printed abilities.
pub fn mech_abilities_active(state: &GameState) -> bool {
    !state.laws.iter().any(|law| law.id == "articles_war" && law.outcome.as_deref() != Some("Against"))
}

/// Whether a player's unit of a type is the named faction unit, with its
/// ability in force.
pub fn unit_is(state: &GameState, id: PlayerId, kind: UnitType, unit_ids: &[&str]) -> bool {
    let Some(unit) = unit_of(state, id, kind) else { return false };
    if !unit_ids.contains(&unit.id.as_str()) {
        return false;
    }
    kind != UnitType::Mech || mech_abilities_active(state)
}

/// Titans PDS (Hel-Titans) are ground forces as well as structures.
pub fn is_ground_force_for(state: &GameState, id: PlayerId, kind: UnitType) -> bool {
    is_ground_force(kind)
        || (kind == UnitType::Pds && state.players.get(&id).is_some_and(|p| p.faction == FactionId::Titans))
}

pub fn ground_forces_in(state: &GameState, id: PlayerId, group: Option<&UnitGroup>) -> i32 {
    total_units(group, |kind| is_ground_force_for(state, id, kind))
}

pub fn has_ground_forces_for(state: &GameState, id: PlayerId, group: Option<&UnitGroup>) -> bool {
    ground_forces_in(state, id, group) > 0
}

/// Whether a group holds a faction unit (with its ability in force).
pub fn holds_unit(
    state: &GameState,
    id: PlayerId,
    group: Option<&UnitGroup>,
    kind: UnitType,
    unit_ids: &[&str],
) -> bool {
    count_of(group, kind) > 0 && unit_is(state, id, kind, unit_ids)
}
