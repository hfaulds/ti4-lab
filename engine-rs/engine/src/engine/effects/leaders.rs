//! Port of app/game/engine/effects/leaders.ts.
//!
//! Prophecy of Kings leaders: agents, commanders and heroes, by leader id.
//! Using an agent exhausts it and using a hero purges it unless the effect
//! keeps the card; commanders work for as long as they are unlocked.
use std::collections::BTreeMap;

use indexmap::IndexSet;

use crate::data::{
    action_cards_by_id, is_ground_force, is_ship, is_structure, technologies_by_id, unit_name, unit_type_str,
    INFINITY,
};
use crate::engine::board::{
    adjacent_systems, controlled_planets, is_gravity_rift, is_home_system, other_ship_owners, planet_influence,
    planet_of, planet_resources, planet_tech_specialties, planet_traits, system_of, systems_with_ships,
    wormholes_of, MECATOL_REX, WORMHOLE_NEXUS_ID,
};
use crate::engine::combat::{enforce_fleet_supply, remove_excess_ships, set_combat_flag};
use crate::engine::control::{check_elimination, explore_frontier, explore_planet};
use crate::engine::economy::{replenish_commodities, Currency};
use crate::engine::effects::general::{produce_within, transfer_ground_forces, TransferOptions, WithinOptions};
use crate::engine::effects::helpers::{
    destroy_units, mark_used, place_units, set_tactical_flag, target_planet, target_player, target_system,
    target_technology, Where,
};
use crate::engine::effects::pok::take_note;
use crate::engine::effects::types::{Bot, Play, Usable};
use crate::engine::effects::{Effect, EffectArea, EffectTable};
use crate::engine::helpers::{
    add_units, any_unit, count_of, draw, draw_action_cards, ensure, has_ships, log, player_name,
    player_of_mut, plural, remove_units, roll_die, shuffle, total_units, unit_of, unit_types, units_available,
    LogExtra,
};
use crate::engine::payment::find_payment;
use crate::engine::relics::{gain_command_tokens, gain_relic, Pool};
use crate::engine::strategic::ask_secondaries;
use crate::engine::tactical::{activate_system, describe_system, ActivateOptions};
use crate::engine::technology::researchable_technologies;
use crate::engine::{GameError, Result};
use crate::state::{
    CapturedUnit, CombatRoll, CombatStage, EffectTargets, FactionId, Forces, GameState, GroundCombat, SpaceCombat, PlayerId, Prediction,
    ProductionTarget, PromptBody, SystemKey, SystemState, Tile, TilePosition, UnitCounts, UnitType, Vote,
    WindowContext, WindowId,
};

// --- Building effects ---------------------------------------------------------------
// Shared with pok.rs and te.rs: the TypeScript writes effects as object
// literals; these wrap closures into the boxed fields of `Effect`.

pub(crate) fn usable(
    f: impl Fn(&GameState, PlayerId, &WindowContext) -> bool + Send + Sync + 'static,
) -> Option<Usable> {
    Some(Box::new(f))
}

/// A `play` or `resolve` function.
pub(crate) fn run(
    f: impl Fn(&mut GameState, PlayerId, &EffectTargets, &WindowContext) -> Result<()> + Send + Sync + 'static,
) -> Option<Play> {
    Some(Box::new(f))
}

pub(crate) fn bot(
    f: impl Fn(&GameState, PlayerId, &WindowContext) -> Option<EffectTargets> + Send + Sync + 'static,
) -> Option<Bot> {
    Some(Box::new(f))
}

pub(crate) fn windows(list: &[WindowId]) -> Option<Vec<WindowId>> {
    Some(list.to_vec())
}

pub(crate) fn targets(list: &[&'static str]) -> Option<Vec<&'static str>> {
    Some(list.to_vec())
}

/// `{}` as a bot's choices: use it, with nothing to choose.
pub(crate) fn nothing() -> Option<EffectTargets> {
    Some(EffectTargets::default())
}

/// A GameError thrown where the effect's signature cannot return one
/// (`usable` and `bot`): it propagates as an exception in the TypeScript.
pub(crate) fn throw<T>(result: Result<T>) -> T {
    result.unwrap_or_else(|GameError(message)| panic!("{message}"))
}

/// `context.player!`.
pub(crate) fn ctx_player(context: &WindowContext) -> PlayerId {
    context.player.expect("context.player is set")
}

/// `context.system!`.
pub(crate) fn ctx_system(context: &WindowContext) -> SystemKey {
    context.system.expect("context.system is set")
}

/// `targets.unit!`.
pub(crate) fn target_unit(targets: &EffectTargets) -> UnitType {
    targets.unit.expect("targets.unit is set")
}

/// A unit type as it reads in a template string: "undefined" when missing.
pub(crate) fn unit_str(kind: Option<UnitType>) -> &'static str {
    kind.map_or("undefined", unit_type_str)
}

/// `choice as UnitType`: the unit type named by a choice, if it names one.
pub(crate) fn unit_type_of(choice: Option<&str>) -> Option<UnitType> {
    serde_json::from_value(serde_json::Value::String(choice?.to_string())).ok()
}

/// The forces in one place: a planet's units, or the system's space area.
pub(crate) fn forces_mut<'a>(state: &'a mut GameState, key: SystemKey, planet: Option<&str>) -> Result<&'a mut Forces> {
    match planet {
        Some(name) => Ok(&mut crate::engine::board::planet_of_mut(state, name)?.units),
        None => Ok(&mut crate::engine::board::system_of_mut(state, key)?.space),
    }
}

/// `[...new Set(items)]`: first occurrences, in order.
pub(crate) fn unique<T: std::hash::Hash + Eq>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    items.into_iter().collect::<IndexSet<T>>().into_iter().collect()
}

/// `list.splice(index, 1)` with an `indexOf` result: -1 (`None`) removes
/// the last item, as JavaScript does.
pub(crate) fn js_splice_one<T>(list: &mut Vec<T>, index: Option<usize>) {
    match index {
        Some(i) if i < list.len() => {
            list.remove(i);
        }
        Some(_) => {}
        None => {
            list.pop();
        }
    }
}

// --- The combat in progress ------------------------------------------------------
// `currentCombat(state)` is `state.tactical?.groundCombat ?? state.tactical?.spaceCombat`,
// a value of either combat type; these are views of the fields used here.

/// The attacker and defender of the combat in progress, ground before space.
pub(crate) fn current_combat_sides(state: &GameState) -> Option<(PlayerId, PlayerId)> {
    let tactical = state.tactical.as_ref()?;
    if let Some(ground) = &tactical.ground_combat {
        return Some((ground.attacker, ground.defender));
    }
    tactical.space_combat.as_ref().map(|space| (space.attacker, space.defender))
}

/// `currentCombat(state)?.rolls`.
pub(crate) fn current_combat_rolls(state: &GameState) -> Option<&Vec<CombatRoll>> {
    let tactical = state.tactical.as_ref()?;
    if let Some(ground) = &tactical.ground_combat {
        return ground.rolls.as_ref();
    }
    tactical.space_combat.as_ref()?.rolls.as_ref()
}

/// Mutable fields of `currentCombat(state)`.
pub(crate) struct CombatFields<'a> {
    pub stage: &'a mut CombatStage,
    pub rolls: &'a mut Option<Vec<CombatRoll>>,
    pub round_modifiers: &'a mut Option<BTreeMap<PlayerId, i32>>,
}

pub(crate) fn current_combat_mut(state: &mut GameState) -> Option<CombatFields<'_>> {
    let tactical = state.tactical.as_mut()?;
    if let Some(ground) = tactical.ground_combat.as_mut() {
        return Some(CombatFields {
            stage: &mut ground.stage,
            rolls: &mut ground.rolls,
            round_modifiers: &mut ground.round_modifiers,
        });
    }
    tactical.space_combat.as_mut().map(|space| CombatFields {
        stage: &mut space.stage,
        rolls: &mut space.rolls,
        round_modifiers: &mut space.round_modifiers,
    })
}

/// `state.tactical!`.
fn tactical_system(state: &GameState) -> SystemKey {
    state.tactical.as_ref().expect("a tactical action is in progress").system
}

/// `state.tactical!.spaceCombat!`.
pub(crate) fn space_combat_mut(state: &mut GameState) -> &mut SpaceCombat {
    state.tactical.as_mut().and_then(|t| t.space_combat.as_mut()).expect("a space combat is in progress")
}

/// `state.tactical!.groundCombat!`.
fn ground_combat_mut(state: &mut GameState) -> &mut GroundCombat {
    state.tactical.as_mut().and_then(|t| t.ground_combat.as_mut()).expect("a ground combat is in progress")
}

/// `state.tactical!.groundCombat!.planet`.
fn ground_combat_planet(state: &GameState) -> String {
    state
        .tactical
        .as_ref()
        .and_then(|t| t.ground_combat.as_ref())
        .expect("a ground combat is in progress")
        .planet
        .clone()
}

// ---------------------------------------------------------------------------------

fn others(state: &GameState, id: PlayerId) -> Vec<PlayerId> {
    state.seating.iter().copied().filter(|&other| other != id && !state.players[&other].eliminated).collect()
}

fn own_turn_end(state: &GameState, id: PlayerId, context: &WindowContext) -> bool {
    context.player == Some(id) && state.turn_ending == Some(id)
}

fn units_in(state: &GameState, id: PlayerId, system: &SystemState) -> i32 {
    total_units(system.space.get(&id), any_unit)
        + system.planets.iter().fold(0, |sum, p| sum + total_units(state.planets[p.as_str()].units.get(&id), any_unit))
}

/// The participants of the combat in progress.
fn combatants(state: &GameState) -> Vec<PlayerId> {
    current_combat_sides(state).map_or(Vec::new(), |(attacker, defender)| vec![attacker, defender])
}

/// Replaces 1 of a player's infantry in a system with a mech, planets first.
fn infantry_to_mech(state: &mut GameState, id: PlayerId, key: SystemKey) -> Result<()> {
    let system = system_of(state, key)?;
    let planet = system
        .planets
        .iter()
        .find(|p| count_of(state.planets[p.as_str()].units.get(&id), UnitType::Infantry) > 0)
        .cloned();
    let infantry = match &planet {
        Some(p) => count_of(state.planets[p.as_str()].units.get(&id), UnitType::Infantry),
        None => count_of(system.space.get(&id), UnitType::Infantry),
    };
    if infantry == 0 || units_available(state, id, UnitType::Mech) == 0 {
        return Ok(());
    }
    let forces = forces_mut(state, key, planet.as_deref())?;
    remove_units(forces, id, UnitType::Infantry, 1, true)?;
    add_units(forces, id, UnitType::Mech, 1, 0);
    log(state, format!("{} replaced 1 infantry with a mech.", player_name(state, id)), LogExtra::player(id));
    Ok(())
}

fn has_infantry_in(state: &GameState, id: PlayerId, key: SystemKey) -> Result<bool> {
    let system = system_of(state, key)?;
    Ok(count_of(system.space.get(&id), UnitType::Infantry) > 0
        || system.planets.iter().any(|p| count_of(state.planets[p.as_str()].units.get(&id), UnitType::Infantry) > 0))
}

const NON_FIGHTER_SHIPS: [UnitType; 6] = [
    UnitType::Destroyer,
    UnitType::Cruiser,
    UnitType::Carrier,
    UnitType::Dreadnought,
    UnitType::Flagship,
    UnitType::Warsun,
];

/// `capture(state, captor, owner, type, count = 1)`.
fn capture(state: &mut GameState, captor: PlayerId, owner: PlayerId, kind: UnitType, count: i32) -> Result<()> {
    let captured = player_of_mut(state, captor)?.captured.get_or_insert_with(Vec::new);
    if let Some(existing) = captured.iter_mut().find(|c| c.owner == owner && c.unit == kind) {
        existing.count += count;
    } else {
        captured.push(CapturedUnit { owner, unit: kind, count });
    }
    let text = format!(
        "{} captured {count} {} of {}.",
        player_name(state, captor),
        unit_name(kind),
        player_name(state, owner)
    );
    log(state, text, LogExtra::player(captor));
    Ok(())
}

/// Cancels 1 hit waiting to be assigned.
fn cancel_one_hit(state: &mut GameState, reference: Option<i32>) {
    let Some(prompt) = state.prompts.iter_mut().find(|p| Some(p.id) == reference) else { return };
    let player = prompt.player;
    let PromptBody::AssignHits { hits, .. } = &mut prompt.body else { return };
    *hits -= 1;
    let left = *hits;
    log(state, format!("1 hit against {} was cancelled.", player_name(state, player)), LogExtra::default());
    if left <= 0 {
        state.prompts.retain(|p| Some(p.id) != reference);
    }
}

// --- Agents ---------------------------------------------------------------------

fn agents() -> EffectTable {
    let mut t = EffectTable::new();
    t.insert(
        "arborecagent",
        Effect {
            action: true,
            targets: targets(&["player", "system", "unit", "choice"]),
            play: run(|state, id, targets, _| {
                let owner = target_player(state, id, targets, false)?;
                let system = target_system(state, targets)?;
                let old = targets.unit;
                ensure(old.is_some_and(|o| is_ship(o) && o != UnitType::Fighter), "Choose a non-fighter ship.")?;
                let old = old.expect("checked");
                ensure(count_of(system.space.get(&owner), old) > 0, "They have no such ship there.")?;
                let replacement = unit_type_of(targets.choice.as_deref());
                let old_cost = unit_of(state, owner, old).and_then(|u| u.cost).unwrap_or(0);
                let new_unit = replacement.and_then(|r| unit_of(state, owner, r));
                ensure(
                    new_unit.is_some_and(|u| {
                        let r = replacement.expect("unit found");
                        is_ship(r) && r != UnitType::Fighter && u.cost.unwrap_or(99) <= old_cost + 2
                    }),
                    "Choose a ship that costs up to 2 more.",
                )?;
                ensure(
                    units_available(state, owner, replacement.expect("unit found")) > 0,
                    "They have none of those in reinforcements.",
                )?;
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let owner = target_player(state, id, targets, false)?;
                let key = target_system(state, targets)?.key;
                let old = target_unit(targets);
                let replacement = unit_type_of(targets.choice.as_deref()).expect("targets.choice is a unit type");
                let space = &mut state.systems.get_mut(&key).expect("system exists").space;
                remove_units(space, owner, old, 1, true)?;
                add_units(space, owner, replacement, 1, 0);
                remove_excess_ships(state, key, owner)?;
                let text = format!(
                    "{} replaced a {} with a {}.",
                    player_name(state, owner),
                    unit_name(old),
                    unit_name(replacement)
                );
                log(state, text, LogExtra::default());
                Ok(())
            }),
            bot: bot(|state, id, _| {
                for (from, to) in [
                    (UnitType::Cruiser, UnitType::Dreadnought),
                    (UnitType::Destroyer, UnitType::Carrier),
                    (UnitType::Destroyer, UnitType::Cruiser),
                ] {
                    if units_available(state, id, to) == 0 {
                        continue;
                    }
                    let system = state.systems.values().find(|s| count_of(s.space.get(&id), from) > 0);
                    if let Some(system) = system {
                        return Some(EffectTargets {
                            player: Some(id),
                            system: Some(system.key),
                            unit: Some(from),
                            choice: Some(unit_type_str(to).to_string()),
                            ..Default::default()
                        });
                    }
                }
                None
            }),
            ..Default::default()
        },
    );
    t.insert(
        "argentagent",
        Effect {
            windows: windows(&[WindowId::ProductionStart]),
            resolve: run(|state, _id, _targets, context| set_tactical_flag(state, "trilossa", ctx_player(context))),
            ..Default::default()
        },
    );
    t.insert(
        "cabalagent",
        Effect {
            windows: windows(&[WindowId::AfterReplenish]),
            targets: targets(&["unit"]),
            usable: usable(|_state, id, context| context.player.is_some() && context.player != Some(id)),
            play: run(|state, _id, targets, context| {
                let victim = ctx_player(context);
                let kind = targets.unit;
                ensure(kind.is_some_and(|k| !is_structure(k)), "Choose a unit.")?;
                ensure(
                    unit_of(state, victim, kind.expect("checked")).and_then(|u| u.cost).unwrap_or(99)
                        <= state.players[&victim].commodities,
                    "Choose a unit that costs no more than their commodities.",
                )?;
                Ok(())
            }),
            resolve: run(|state, id, targets, context| {
                let victim = player_of_mut(state, ctx_player(context))?;
                victim.trade_goods += victim.commodities;
                victim.commodities = 0;
                let victim = victim.id;
                if let Some(unit) = targets.unit {
                    if units_available(state, victim, unit) > 0 {
                        capture(state, id, victim, unit, 1)?;
                    }
                }
                Ok(())
            }),
            bot: bot(|state, _id, context| {
                let victim = ctx_player(context);
                let budget = state.players[&victim].commodities;
                let unit = [
                    UnitType::Dreadnought,
                    UnitType::Carrier,
                    UnitType::Cruiser,
                    UnitType::Destroyer,
                    UnitType::Fighter,
                ]
                .into_iter()
                .find(|&kind| {
                    unit_of(state, victim, kind).and_then(|u| u.cost).unwrap_or(99) <= budget
                        && units_available(state, victim, kind) > 0
                });
                match unit {
                    Some(unit) if budget >= 2 => Some(EffectTargets { unit: Some(unit), ..Default::default() }),
                    _ => None,
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "ghostagent",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: usable(|state, _id, context| {
                context.system.is_some_and(|key| {
                    wormholes_of(throw(system_of(state, key))).iter().any(|&w| w != crate::state::Wormhole::Delta)
                })
            }),
            resolve: run(|state, _id, _targets, context| set_tactical_flag(state, "taivra", ctx_player(context))),
            bot: bot(|_state, id, context| if context.player == Some(id) { nothing() } else { None }),
            ..Default::default()
        },
    );
    t.insert(
        "empyreanagent",
        Effect {
            windows: windows(&[WindowId::AfterMove]),
            usable: usable(|state, _id, context| {
                context.system.is_some_and(|key| throw(system_of(state, key)).planets.is_empty())
            }),
            resolve: run(|state, _id, _targets, context| {
                gain_command_tokens(state, ctx_player(context), 1, Pool::Tactic);
                Ok(())
            }),
            bot: bot(|_state, id, context| if context.player == Some(id) { nothing() } else { None }),
            ..Default::default()
        },
    );
    t.insert(
        "hacanagent",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            targets: targets(&["choice", "player"]),
            usable: usable(own_turn_end),
            resolve: run(|state, id, targets, _| {
                if targets.choice.as_deref() == Some("replenish") && targets.player.is_some() {
                    let other = target_player(state, id, targets, true)?;
                    return replenish_commodities(state, other);
                }
                let player = player_of_mut(state, id)?;
                player.commodities = player.commodity_limit.min(player.commodities + 2);
                let text = format!("{} gained 2 commodities.", player.name);
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let player = &state.players[&id];
                if player.commodities + 2 <= player.commodity_limit {
                    Some(EffectTargets { choice: Some("gain".into()), ..Default::default() })
                } else {
                    None
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "keleresagent",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            targets: targets(&["player"]),
            usable: usable(own_turn_end),
            resolve: run(|state, id, targets, _| {
                let player = player_of_mut(state, targets.player.unwrap_or(id))?;
                player.trade_goods += player.commodities;
                let text = format!("{} may spend {} as trade goods.", player.name, plural(player.commodities, "commodity"));
                log(state, text, LogExtra::default());
                player_of_mut(state, targets.player.unwrap_or(id))?.commodities = 0;
                Ok(())
            }),
            bot: bot(|state, id, _| {
                if state.players[&id].commodities >= 2 {
                    Some(EffectTargets { player: Some(id), ..Default::default() })
                } else {
                    None
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "l1z1xagent",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: usable(|state, _id, context| match (context.player, context.system) {
                (Some(player), Some(key)) => {
                    units_available(state, player, UnitType::Mech) > 0 && throw(has_infantry_in(state, player, key))
                }
                _ => false,
            }),
            resolve: run(|state, _id, _targets, context| {
                infantry_to_mech(state, ctx_player(context), ctx_system(context))
            }),
            bot: bot(|_state, id, context| if context.player == Some(id) { nothing() } else { None }),
            ..Default::default()
        },
    );
    t.insert(
        "letnevagent",
        Effect {
            windows: windows(&[WindowId::RoundStart]),
            targets: targets(&["player", "unit"]),
            usable: usable(|state, _id, _context| {
                state.tactical.as_ref().is_some_and(|t| t.space_combat.is_some())
            }),
            play: run(|state, id, targets, _| {
                let owner = target_player(state, id, targets, false)?;
                let present = match targets.unit {
                    Some(unit) => count_of(system_of(state, tactical_system(state))?.space.get(&owner), unit) > 0,
                    None => false,
                };
                ensure(present, "Choose a ship in the active system.")
            }),
            resolve: run(|state, id, targets, _| {
                let flag = format!("r.die@{}", unit_str(targets.unit));
                set_combat_flag(space_combat_mut(state), &flag, targets.player.unwrap_or(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                if !combatants(state).contains(&id) {
                    return None;
                }
                let space = throw(system_of(state, tactical_system(state))).space.get(&id);
                let unit = [
                    UnitType::Warsun,
                    UnitType::Flagship,
                    UnitType::Dreadnought,
                    UnitType::Cruiser,
                    UnitType::Destroyer,
                ]
                .into_iter()
                .find(|&kind| count_of(space, kind) > 0);
                unit.map(|unit| EffectTargets { player: Some(id), unit: Some(unit), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "mentakagent",
        Effect {
            windows: windows(&[WindowId::AfterPillage]),
            resolve: run(|state, id, _targets, context| {
                draw_action_cards(state, id, 1)?;
                if let Some(player) = context.player {
                    draw_action_cards(state, player, 1)?;
                }
                Ok(())
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t.insert(
        "muaatagent",
        Effect {
            action: true,
            targets: targets(&["system", "production", "payment"]),
            usable: usable(|state, id, _| !forge_systems(state, id).is_empty()),
            play: run(|state, id, targets, _| {
                let forges = forge_systems(state, id);
                ensure(
                    forges.contains(&target_system(state, targets)?.key),
                    "Choose a system with your war sun or flagship.",
                )?;
                for order in targets.production.iter().flatten() {
                    ensure(
                        unit_of(state, id, order.unit).and_then(|u| u.cost).unwrap_or(99) <= 4,
                        "Each unit must cost 4 or less.",
                    )?;
                }
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let key = target_system(state, targets)?.key;
                produce_within(state, id, key, targets, WithinOptions { limit: 2, max_cost: None })
            }),
            bot: bot(|state, id, _| {
                let system = forge_systems(state, id).first().copied();
                let payment = find_payment(state, id, 4, Currency::Resources);
                let (Some(system), Some(payment)) = (system, payment) else { return None };
                if units_available(state, id, UnitType::Cruiser) < 2 {
                    return None;
                }
                Some(EffectTargets {
                    system: Some(system),
                    production: Some(vec![ProductionTarget { unit: UnitType::Cruiser, count: 2, planet: None }]),
                    payment: Some(payment),
                    ..Default::default()
                })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "naaluagent",
        Effect {
            action: true,
            targets: targets(&["system"]),
            play: run(|state, _id, targets, _| {
                let system = target_system(state, targets)?;
                ensure(!is_home_system(system), "Choose a non-home system.")
            }),
            resolve: run(|state, id, targets, _| {
                // The tactical action is this action; it is counted when it finishes.
                state.actions_this_turn -= 1;
                let key = target_system(state, targets)?.key;
                activate_system(state, id, key, ActivateOptions { free: true, influence: None })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "naazagent",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            targets: targets(&["planet"]),
            usable: usable(|state, _id, context| context.player.is_some_and(|p| !explorable(state, p).is_empty())),
            play: run(|state, _id, targets, context| {
                let planets = explorable(state, ctx_player(context));
                ensure(planets.contains(&target_planet(state, targets)?.name), "Choose a planet they control.")
            }),
            resolve: run(|state, _id, targets, context| {
                let name = target_planet(state, targets)?.name.clone();
                explore_planet(state, ctx_player(context), &name)
            }),
            bot: bot(|state, id, context| {
                if context.player != Some(id) {
                    return None;
                }
                explorable(state, id)
                    .into_iter()
                    .next()
                    .map(|planet| EffectTargets { planet: Some(planet), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "nekroagent",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            targets: targets(&["choice", "card"]),
            usable: usable(own_turn_end),
            play: run(|state, id, targets, _| {
                let player = player_of_mut(state, id)?;
                if targets.choice.as_deref() == Some("token") {
                    ensure(
                        player.pools.tactic + player.pools.strategy + player.pools.fleet > 0,
                        "You have no command tokens.",
                    )?;
                    let pool = [Pool::Tactic, Pool::Strategy, Pool::Fleet]
                        .into_iter()
                        .find(|&p| *p.of(&mut player.pools) > 0)
                        .expect("a pool has a token");
                    *pool.of(&mut player.pools) -= 1;
                    if pool == Pool::Fleet {
                        enforce_fleet_supply(state, id)?;
                    }
                } else {
                    let card = targets.card.clone().unwrap_or_default();
                    let index = player.action_cards.iter().position(|c| *c == card);
                    ensure(index.is_some(), "Choose an action card to discard.")?;
                    player.action_cards.remove(index.expect("checked"));
                    state.decks.action_cards.discard.push(card);
                }
                Ok(())
            }),
            resolve: run(|state, id, _, _| {
                player_of_mut(state, id)?.trade_goods += 2;
                log(state, format!("{} gained 2 trade goods.", player_name(state, id)), LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let hand = &state.players[&id].action_cards;
                if hand.len() >= 5 {
                    Some(EffectTargets {
                        choice: Some("discard".into()),
                        card: Some(hand[0].clone()),
                        ..Default::default()
                    })
                } else {
                    None
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "nomadagentartuno",
        Effect {
            windows: windows(&[WindowId::AfterGainTradeGoods]),
            usable: usable(|_state, id, context| context.player == Some(id) && context.amount.unwrap_or(0) > 0),
            resolve: run(|state, id, _targets, context| {
                let amount = context.amount.unwrap_or(0);
                let Some(card) = state
                    .players
                    .get_mut(&id)
                    .and_then(|p| p.leaders.iter_mut().find(|l| l.id == "nomadagentartuno"))
                else {
                    return Ok(());
                };
                card.trade_goods = Some(card.trade_goods.unwrap_or(0) + amount);
                let text = format!(
                    "{} placed {} on Artuno the Betrayer.",
                    player_name(state, id),
                    plural(amount, "trade good")
                );
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|_state, _id, context| if context.amount.unwrap_or(0) >= 2 { nothing() } else { None }),
            ..Default::default()
        },
    );
    t.insert(
        "nomadagentmercer",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            targets: targets(&["transfers"]),
            usable: usable(|state, _id, context| context.player.is_some() && state.last_activated.is_some()),
            play: run(|state, _id, targets, _| {
                for transfer in targets.transfers.iter().flatten() {
                    ensure(
                        Some(planet_of(state, &transfer.to)?.system) == state.last_activated,
                        "Place them on planets in the active system.",
                    )?;
                }
                Ok(())
            }),
            resolve: run(|state, _id, targets, context| {
                transfer_ground_forces(state, ctx_player(context), targets, TransferOptions { limit: 2, ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "nomadagentthundarian",
        Effect {
            windows: windows(&[WindowId::AfterRolls]),
            usable: usable(|state, _, _| current_combat_rolls(state).is_some()),
            resolve: run(|state, _, _, _| {
                let combat = current_combat_mut(state).expect("a combat is in progress");
                *combat.rolls = None;
                *combat.stage = CombatStage::Roll;
                log(state, "The Thundarian: the combat round's dice are rolled again.", LogExtra::default());
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let rolls = current_combat_rolls(state)?;
                if !combatants(state).contains(&id) {
                    return None;
                }
                let (attacker, defender) = current_combat_sides(state).expect("a combat is in progress");
                let hits = |player: PlayerId| rolls.iter().filter(|r| r.player == player).fold(0, |sum, r| sum + r.hits);
                let opponent = if attacker == id { defender } else { attacker };
                if hits(id) < hits(opponent) {
                    nothing()
                } else {
                    None
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "sardakkagent",
        Effect {
            windows: windows(&[WindowId::AfterTacticalAction]),
            targets: targets(&["planet"]),
            usable: usable(|state, _id, context| match (context.player, context.system) {
                (Some(_), Some(key)) => throw(system_of(state, key))
                    .planets
                    .iter()
                    .any(|p| state.planets.get(p).and_then(|p| p.controller) == context.player),
                _ => false,
            }),
            play: run(|state, _id, targets, context| {
                let planet = target_planet(state, targets)?;
                ensure(
                    Some(planet.system) == context.system && planet.controller == context.player,
                    "Choose a planet they control in the active system.",
                )
            }),
            resolve: run(|state, _id, targets, context| {
                let planet = target_planet(state, targets)?;
                let (key, name) = (planet.system, planet.name.clone());
                place_units(state, ctx_player(context), UnitType::Infantry, 2, &Where::planet(key, &name))?;
                Ok(())
            }),
            bot: bot(|state, id, context| {
                if context.player != Some(id) {
                    return None;
                }
                let planet = throw(system_of(state, ctx_system(context)))
                    .planets
                    .iter()
                    .find(|p| state.planets.get(p.as_str()).and_then(|p| p.controller) == Some(id));
                planet.map(|planet| EffectTargets { planet: Some(planet.clone()), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "saaragent",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            resolve: run(|state, _id, _targets, context| set_tactical_flag(state, "mendosa", ctx_player(context))),
            ..Default::default()
        },
    );
    t.insert(
        "solagent",
        Effect {
            windows: windows(&[WindowId::RoundStart]),
            targets: targets(&["player", "unit"]),
            usable: usable(|state, _, _| state.tactical.as_ref().is_some_and(|t| t.ground_combat.is_some())),
            play: run(|state, id, targets, _| {
                let owner = target_player(state, id, targets, false)?;
                let present = targets.unit.is_some_and(|unit| {
                    is_ground_force(unit)
                        && count_of(state.planets[ground_combat_planet(state).as_str()].units.get(&owner), unit) > 0
                });
                ensure(present, "Choose a ground force in the combat.")
            }),
            resolve: run(|state, id, targets, _| {
                let flag = format!("r.die@{}", unit_str(targets.unit));
                set_combat_flag(ground_combat_mut(state), &flag, targets.player.unwrap_or(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                if !combatants(state).contains(&id) {
                    return None;
                }
                let units = state.planets[ground_combat_planet(state).as_str()].units.get(&id);
                let unit = if count_of(units, UnitType::Mech) > 0 {
                    Some(UnitType::Mech)
                } else if count_of(units, UnitType::Infantry) > 0 {
                    Some(UnitType::Infantry)
                } else {
                    None
                };
                unit.map(|unit| EffectTargets { player: Some(id), unit: Some(unit), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "titansagent",
        Effect {
            windows: windows(&[WindowId::BeforeHits]),
            usable: usable(|state, _id, context| {
                state.prompts.iter().any(|p| {
                    Some(p.id) == context.reference && matches!(p.body, PromptBody::AssignHits { hits, .. } if hits > 0)
                })
            }),
            resolve: run(|state, _id, _targets, context| {
                cancel_one_hit(state, context.reference);
                Ok(())
            }),
            bot: bot(|_state, id, context| if context.player == Some(id) { nothing() } else { None }),
            ..Default::default()
        },
    );
    t.insert(
        "winnuagent",
        Effect {
            windows: windows(&[WindowId::ProductionStart]),
            resolve: run(|state, _id, _targets, context| set_tactical_flag(state, "berekar", ctx_player(context))),
            bot: bot(|_state, id, context| if context.player == Some(id) { nothing() } else { None }),
            ..Default::default()
        },
    );
    t.insert(
        "xxchaagent",
        Effect {
            action: true,
            targets: targets(&["planet", "choice"]),
            play: run(|state, _id, targets, _| {
                target_planet(state, targets)?;
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let name = target_planet(state, targets)?.name.clone();
                let planet = state.planets.get_mut(&name).expect("planet exists");
                planet.exhausted = false;
                let key = planet.system;
                log(state, format!("{name} was readied."), LogExtra::default());
                if targets.choice.as_deref() != Some("remove") {
                    return Ok(());
                }
                let mut near = false;
                for adjacent in adjacent_systems(state, key, None) {
                    if system_of(state, adjacent)?
                        .planets
                        .iter()
                        .any(|p| state.planets[p.as_str()].controller == Some(id))
                    {
                        near = true;
                        break;
                    }
                }
                let planet = &state.planets[name.as_str()];
                let owner = planet
                    .units
                    .keys()
                    .copied()
                    .find(|&o| o != id && count_of(planet.units.get(&o), UnitType::Infantry) > 0);
                if let (true, Some(owner)) = (near, owner) {
                    remove_units(
                        &mut state.planets.get_mut(&name).expect("planet exists").units,
                        owner,
                        UnitType::Infantry,
                        1,
                        true,
                    )?;
                    let text = format!("{}'s infantry on {name} was returned.", player_name(state, owner));
                    log(state, text, LogExtra::default());
                }
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let mut planets: Vec<_> = controlled_planets(state, id).into_iter().filter(|p| p.exhausted).collect();
                planets.sort_by(|a, b| planet_resources(state, &b.name).cmp(&planet_resources(state, &a.name)));
                let planet = planets.first()?;
                if planet_resources(state, &planet.name) >= 3 {
                    Some(EffectTargets { planet: Some(planet.name.clone()), ..Default::default() })
                } else {
                    None
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "yinagent",
        Effect {
            windows: windows(&[WindowId::UnitDestroyedInCombat]),
            usable: usable(|_state, _id, context| context.player.is_some() && context.unit.is_some()),
            resolve: run(|state, _id, _targets, context| {
                let owner = ctx_player(context);
                if is_ship(context.unit.expect("context.unit is set")) {
                    place_units(state, owner, UnitType::Fighter, 2, &Where::space(ctx_system(context)))?;
                } else if let Some(planet) = context.planet.as_deref().filter(|p| !p.is_empty()) {
                    place_units(state, owner, UnitType::Infantry, 2, &Where::planet(ctx_system(context), planet))?;
                }
                Ok(())
            }),
            bot: bot(|_state, id, context| if context.player == Some(id) { nothing() } else { None }),
            ..Default::default()
        },
    );
    t
}

fn forge_systems(state: &GameState, id: PlayerId) -> Vec<SystemKey> {
    state
        .systems
        .values()
        .filter(|s| {
            count_of(s.space.get(&id), UnitType::Warsun) > 0 || count_of(s.space.get(&id), UnitType::Flagship) > 0
        })
        .map(|s| s.key)
        .collect()
}

fn explorable(state: &GameState, id: PlayerId) -> Vec<String> {
    controlled_planets(state, id)
        .into_iter()
        .filter(|p| !planet_traits(state, &p.name).is_empty())
        .map(|p| p.name.clone())
        .collect()
}

// --- Commanders -------------------------------------------------------------------

fn commanders() -> EffectTable {
    let mut t = EffectTable::new();
    t.insert(
        "arboreccommander",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            targets: targets(&["production", "payment"]),
            usable: usable(|state, id, context| {
                let Some(key) = context.system.filter(|_| context.player != Some(id)) else { return false };
                let system = throw(system_of(state, key));
                let groups = std::iter::once(system.space.get(&id))
                    .chain(system.planets.iter().map(|p| state.planets[p.as_str()].units.get(&id)));
                groups.into_iter().any(|group| {
                    unit_types(group).into_iter().any(|kind| {
                        unit_of(state, id, kind).is_some_and(|u| u.production.is_some()) || kind == UnitType::Spacedock
                    })
                })
            }),
            resolve: run(|state, id, targets, context| produce_within(state, id, ctx_system(context), targets, WithinOptions { limit: 1, max_cost: None })),
            bot: bot(|state, id, context| {
                let planet = throw(system_of(state, ctx_system(context)))
                    .planets
                    .iter()
                    .find(|p| state.planets[p.as_str()].controller == Some(id))
                    .cloned();
                let payment = find_payment(state, id, 1, Currency::Resources);
                match (planet, payment) {
                    (Some(planet), Some(payment)) => Some(EffectTargets {
                        production: Some(vec![ProductionTarget {
                            unit: UnitType::Infantry,
                            count: 1,
                            planet: Some(planet),
                        }]),
                        payment: Some(payment),
                        ..Default::default()
                    }),
                    _ => None,
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "empyreancommander",
        Effect {
            windows: windows(&[WindowId::AfterMove]),
            usable: usable(|state, id, context| {
                context.player != Some(id)
                    && context.system.is_some_and(|key| throw(system_of(state, key)).command_tokens.contains(&id))
            }),
            resolve: run(|state, id, _targets, context| {
                let key = system_of(state, ctx_system(context))?.key;
                state.systems.get_mut(&key).expect("system exists").command_tokens.retain(|&t| t != id);
                let text = format!(
                    "{} returned their command token from {}.",
                    player_name(state, id),
                    describe_system(state, key)?
                );
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t.insert(
        "mentakcommander",
        Effect {
            windows: windows(&[WindowId::AfterCombat]),
            usable: usable(|state, _id, context| {
                context.player.is_some_and(|p| !state.players[&p].promissory_notes.is_empty())
            }),
            resolve: run(|state, id, _targets, context| take_note(state, ctx_player(context), id)),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t.insert(
        "naazcommander",
        Effect {
            windows: windows(&[WindowId::AfterGainControl]),
            usable: usable(|state, id, context| {
                context.player.is_some()
                    && context.player != Some(id)
                    && context.planet.as_deref().is_some_and(|planet| {
                        !planet.is_empty()
                            && state.planets.get(planet).and_then(|p| p.controller) == Some(id)
                            && !planet_traits(state, planet).is_empty()
                    })
            }),
            resolve: run(|state, id, _targets, context| {
                explore_planet(state, id, context.planet.as_deref().expect("context.planet is set"))
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t.insert(
        "nekrocommander",
        Effect {
            windows: windows(&[WindowId::AfterResearch]),
            usable: usable(|_state, id, context| context.player == Some(id)),
            resolve: run(|state, id, _, _| draw_action_cards(state, id, 1)),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t.insert(
        "solcommander",
        Effect {
            windows: windows(&[WindowId::GroundCombatStart]),
            usable: usable(|state, id, _| {
                let Some(ground) = state.tactical.as_ref().and_then(|t| t.ground_combat.as_ref()) else {
                    return false;
                };
                ground.defender == id
                    && state.planets[ground.planet.as_str()].controller == Some(id)
                    && units_available(state, id, UnitType::Infantry) > 0
            }),
            resolve: run(|state, id, _, _| {
                let planet = planet_of(state, &ground_combat_planet(state))?;
                let (key, name) = (planet.system, planet.name.clone());
                place_units(state, id, UnitType::Infantry, 1, &Where::planet(key, &name))?;
                Ok(())
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t
}

// --- Heroes ---------------------------------------------------------------------

/// Systems in or next to a dimensional tear.
fn near_tears(state: &GameState, id: PlayerId) -> Vec<SystemKey> {
    let tears = state.systems.values().filter(|s| {
        is_gravity_rift(state, s)
            && (count_of(s.space.get(&id), UnitType::Spacedock) > 0
                || s.planets.iter().any(|p| count_of(state.planets[p.as_str()].units.get(&id), UnitType::Spacedock) > 0))
    });
    unique(tears.flat_map(|s| std::iter::once(s.key).chain(adjacent_systems(state, s.key, None))))
}

/// Systems whose positions Riftwalker Meian can swap.
fn swappable(state: &GameState, id: PlayerId) -> Vec<&SystemState> {
    state
        .systems
        .values()
        .filter(|s| {
            s.on_board
                && s.system_id != WORMHOLE_NEXUS_ID
                && !(is_home_system(s)
                    && s.home_of.and_then(|h| state.players.get(&h)).map(|p| p.faction) == Some(FactionId::Creuss))
                && (!wormholes_of(s).is_empty() || units_in(state, id, s) > 0)
        })
        .collect()
}

/// A tile's `idx` and `position`.
fn place_of(tile: &mut Tile) -> (&mut i32, &mut TilePosition) {
    match tile {
        Tile::System { idx, position, .. }
        | Tile::Home { idx, position, .. }
        | Tile::Open { idx, position }
        | Tile::Closed { idx, position } => (idx, position),
    }
}

/// `{ ...tile, idx: at.idx, position: at.position }`.
fn moved_to(tile: &Tile, at: &Tile) -> Tile {
    let mut moved = tile.clone();
    let mut at = at.clone();
    let (idx, position) = place_of(&mut at);
    let (to_idx, to_position) = place_of(&mut moved);
    *to_idx = *idx;
    *to_position = position.clone();
    moved
}

/// Swaps the contents of two board positions, as if the tiles changed places.
fn swap_systems(state: &mut GameState, a: SystemKey, b: SystemKey) {
    let first = state.systems[&a].clone();
    let second = state.systems[&b].clone();
    let tile_a = state.map[a as usize].clone();
    let tile_b = state.map[b as usize].clone();
    state.map[a as usize] = moved_to(&tile_b, &tile_a);
    state.map[b as usize] = moved_to(&tile_a, &tile_b);
    state.systems.insert(a, SystemState { key: a, ..second });
    state.systems.insert(b, SystemState { key: b, ..first });
    for name in state.systems[&a].planets.clone() {
        state.planets.get_mut(&name).expect("planet exists").system = a;
    }
    for name in state.systems[&b].planets.clone() {
        state.planets.get_mut(&name).expect("planet exists").system = b;
    }
    for id in state.seating.clone() {
        let player = state.players.get_mut(&id).expect("player exists");
        if player.home == a {
            player.home = b;
        } else if player.home == b {
            player.home = a;
        }
    }
}

/// Planets the Nekro hero can strip: a technology specialty, in a system with Nekro units.
fn flayesh_targets(state: &GameState, id: PlayerId) -> Vec<String> {
    state
        .planets
        .values()
        .filter(|p| !planet_tech_specialties(state, &p.name).is_empty() && units_in(state, id, &state.systems[&p.system]) > 0)
        .map(|p| p.name.clone())
        .collect()
}

fn heroes() -> EffectTable {
    let mut t = EffectTable::new();
    t.insert(
        "arborechero",
        Effect {
            action: true,
            targets: targets(&["system", "production", "payment"]),
            play: run(|state, id, targets, _| {
                let system = target_system(state, targets)?;
                ensure(
                    count_of(system.space.get(&id), UnitType::Infantry) + count_of(system.space.get(&id), UnitType::Mech)
                        > 0
                        || system
                            .planets
                            .iter()
                            .any(|p| total_units(state.planets[p.as_str()].units.get(&id), is_ground_force) > 0),
                    "Choose a system with your ground forces.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let key = target_system(state, targets)?.key;
                produce_within(state, id, key, targets, WithinOptions { limit: INFINITY, max_cost: None })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "argenthero",
        Effect {
            action: true,
            targets: targets(&["systems", "system"]),
            play: run(|state, id, targets, _| {
                let to = target_system(state, targets)?;
                ensure(
                    to.command_tokens.contains(&id) && other_ship_owners(to, id).is_empty(),
                    "Choose a system with your command token and no other players' ships.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let to = target_system(state, targets)?.key;
                let mut moved = 0;
                for &from in targets.systems.iter().flatten() {
                    if !state.systems.contains_key(&from) || from == to {
                        continue;
                    }
                    let group = state.systems.get_mut(&from).expect("system exists").space.remove(&id);
                    let types = unit_types(group.as_ref());
                    let destination = &mut state.systems.get_mut(&to).expect("system exists").space;
                    for kind in types {
                        let stack = &group.as_ref().expect("has units")[&kind];
                        add_units(destination, id, kind, stack.count, stack.damaged);
                        if is_ship(kind) {
                            moved += stack.count;
                        }
                    }
                }
                remove_excess_ships(state, to, id)?;
                let text = format!(
                    "{} moved {} to {}.",
                    player_name(state, id),
                    plural(moved, "ship"),
                    describe_system(state, to)?
                );
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "keleresheroodlynn",
        Effect {
            windows: windows(&[WindowId::AfterAgendaRevealed]),
            targets: targets(&["outcome"]),
            usable: usable(|state, _, _| state.agenda.as_ref().is_some_and(|a| a.card.as_deref().is_some_and(|c| !c.is_empty()))),
            play: run(|_state, _id, targets, _| ensure(targets.outcome.is_some(), "Predict an outcome.")),
            resolve: run(|state, id, targets, _| {
                let outcome = targets.outcome.clone().expect("targets.outcome is set");
                let agenda = state.agenda.as_mut().expect("an agenda is in progress");
                agenda.predictions.get_or_insert_with(Vec::new).push(Prediction {
                    player: id,
                    card: "Odlynn Myrr".into(),
                    outcome: outcome.clone(),
                    planet: None,
                    system: None,
                });
                agenda.votes.push(Vote { player: id, outcome: outcome.clone(), votes: 6 });
                log(state, format!("{} cast 6 votes for {outcome}.", player_name(state, id)), LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "cabalhero",
        Effect {
            action: true,
            usable: usable(|state, id, _| !near_tears(state, id).is_empty()),
            resolve: run(|state, id, _, _| {
                for key in near_tears(state, id) {
                    system_of(state, key)?;
                    for other in others(state, id) {
                        for kind in NON_FIGHTER_SHIPS {
                            let count = count_of(state.systems[&key].space.get(&other), kind);
                            let mut captured = 0;
                            for _ in 0..count {
                                if roll_die(state) <= 3 {
                                    captured += 1;
                                }
                            }
                            if captured == 0 {
                                continue;
                            }
                            remove_units(
                                &mut state.systems.get_mut(&key).expect("system exists").space,
                                other,
                                kind,
                                captured,
                                true,
                            )?;
                            capture(state, id, other, kind, captured)?;
                        }
                        // Cargo with nothing left to carry it is captured too.
                        let cargo = [UnitType::Fighter, UnitType::Infantry, UnitType::Mech];
                        let before = cargo.map(|kind| count_of(state.systems[&key].space.get(&other), kind));
                        remove_excess_ships(state, key, other)?;
                        for (i, kind) in cargo.into_iter().enumerate() {
                            let lost = before[i] - count_of(state.systems[&key].space.get(&other), kind);
                            if lost > 0 {
                                capture(state, id, other, kind, lost)?;
                            }
                        }
                    }
                }
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let near = near_tears(state, id).into_iter().any(|key| {
                    others(state, id).into_iter().any(|o| has_ships(state.systems[&key].space.get(&o)))
                });
                if near {
                    nothing()
                } else {
                    None
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "empyreanhero",
        Effect {
            action: true,
            resolve: run(|state, id, _, _| {
                for system in state.systems.values_mut() {
                    if system.planets.is_empty() && !is_home_system(system) {
                        system.frontier = true;
                    }
                }
                let keys: Vec<SystemKey> = systems_with_ships(state, id).iter().map(|s| s.key).collect();
                for key in keys {
                    if state.systems[&key].frontier {
                        explore_frontier(state, id, key)?;
                    }
                }
                Ok(())
            }),
            bot: bot(|state, id, _| {
                if systems_with_ships(state, id).iter().filter(|s| s.planets.is_empty()).count() >= 2 {
                    nothing()
                } else {
                    None
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "ghosthero",
        Effect {
            action: true,
            targets: targets(&["systems"]),
            play: run(|state, id, targets, _| {
                let systems = targets.systems.clone().unwrap_or_default();
                let (a, b) = (systems.first().copied(), systems.get(1).copied());
                let allowed: Vec<SystemKey> = swappable(state, id).iter().map(|s| s.key).collect();
                ensure(a.is_some() && b.is_some() && a != b, "Choose 2 systems.")?;
                ensure(
                    allowed.contains(&a.expect("checked")) && allowed.contains(&b.expect("checked")),
                    "Choose systems with wormholes or your units.",
                )
            }),
            resolve: run(|state, _id, targets, _| {
                let systems = targets.systems.as_ref().expect("targets.systems is set");
                let (a, b) = (systems[0], systems[1]);
                swap_systems(state, a, b);
                let text = format!("{} and {} swapped places.", describe_system(state, a)?, describe_system(state, b)?);
                log(state, text, LogExtra::default());
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "hacanhero",
        Effect {
            windows: windows(&[WindowId::ProductionStart]),
            usable: usable(|_state, id, context| context.player == Some(id)),
            resolve: run(|state, id, _, _| set_tactical_flag(state, "gefhara", id)),
            bot: bot(|state, id, context| {
                let system = context.system.and_then(|key| state.systems.get(&key))?;
                let docks = system
                    .planets
                    .iter()
                    .filter(|p| count_of(state.planets[p.as_str()].units.get(&id), UnitType::Spacedock) > 0);
                if docks.into_iter().any(|p| planet_resources(state, p) >= 3) {
                    nothing()
                } else {
                    None
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "jolnarhero",
        Effect {
            action: true,
            targets: targets(&["cards"]),
            play: run(|state, id, targets, _| {
                for pair in targets.cards.iter().flatten() {
                    let mut parts = pair.split('>');
                    let from = parts.next().unwrap_or_default();
                    let to = parts.next();
                    let old = technologies_by_id().get(from);
                    let replacement = to.and_then(|to| technologies_by_id().get(to));
                    ensure(
                        old.is_some_and(|old| {
                            state.players[&id].technologies.iter().any(|t| t == from) && !old.unit_upgrade
                        }),
                        "Replace your own non-unit upgrade technologies.",
                    )?;
                    let old = old.expect("checked");
                    ensure(
                        replacement.is_some_and(|r| {
                            r.color == old.color
                                && researchable_technologies(state, id).iter().any(|t| Some(t.id.as_str()) == to)
                        }),
                        "Replace each technology with another of the same color.",
                    )?;
                }
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let player = player_of_mut(state, id)?;
                let pairs = targets.cards.clone().unwrap_or_default();
                for pair in &pairs {
                    let mut parts = pair.split('>');
                    let from = parts.next().unwrap_or_default();
                    let to = parts.next().expect("a technology to change to");
                    for t in player.technologies.iter_mut() {
                        if t == from {
                            *t = to.to_string();
                        }
                    }
                    player.exhausted_technologies.retain(|t| t != from);
                }
                let text = format!("{} replaced {}.", player.name, plural(pairs.len() as i32, "technology"));
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "keleresherokuuasi",
        Effect {
            windows: windows(&[WindowId::RoundStart]),
            targets: targets(&["units"]),
            usable: usable(|state, id, _| {
                let Some(tactical) = state.tactical.as_ref().filter(|t| t.space_combat.is_some()) else {
                    return false;
                };
                throw(system_of(state, tactical.system))
                    .planets
                    .iter()
                    .any(|p| state.planets[p.as_str()].controller == Some(id))
            }),
            play: run(|_state, _id, targets, _| {
                let empty = UnitCounts::new();
                let units = targets.units.as_ref().unwrap_or(&empty);
                ensure(
                    units.keys().all(|&t| t == UnitType::Cruiser || t == UnitType::Destroyer)
                        && units.get(&UnitType::Cruiser).copied().unwrap_or(0)
                            + units.get(&UnitType::Destroyer).copied().unwrap_or(0)
                            <= 2,
                    "Choose up to 2 cruisers and destroyers.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let key = tactical_system(state);
                place_units(state, id, UnitType::Flagship, 1, &Where::space(key))?;
                for (&kind, &count) in targets.units.iter().flatten() {
                    place_units(state, id, kind, count, &Where::space(key))?;
                }
                Ok(())
            }),
            bot: bot(|_, _, _| {
                Some(EffectTargets {
                    units: Some(UnitCounts::from_iter([(UnitType::Cruiser, 2)])),
                    ..Default::default()
                })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "keleresheroharka",
        Effect {
            action: true,
            resolve: run(|state, id, _, _| {
                let mut drawn: Vec<String> = Vec::new();
                let mut passed: Vec<String> = Vec::new();
                while drawn.len() < 3 {
                    let Some(card) = draw(&mut state.rng, &mut state.decks.action_cards) else { break };
                    if action_cards_by_id().get(&card).is_some_and(|c| c.component_action) {
                        drawn.push(card);
                    } else {
                        passed.push(card);
                    }
                }
                let mut pile = state.decks.action_cards.draw.clone();
                pile.extend(passed);
                state.decks.action_cards.draw = shuffle(state, &pile);
                let count = drawn.len() as i32;
                player_of_mut(state, id)?.action_cards.extend(drawn);
                let text = format!("{} drew {}.", player_name(state, id), plural(count, "action card"));
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t.insert(
        "l1z1xhero",
        Effect {
            action: true,
            targets: targets(&["system"]),
            play: run(|state, id, targets, _| {
                ensure(
                    other_ship_owners(target_system(state, targets)?, id).is_empty(),
                    "Choose a system without other players' ships.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let to = target_system(state, targets)?.key;
                let keys: Vec<SystemKey> = state.systems.keys().copied().collect();
                for key in keys {
                    if key == to {
                        continue;
                    }
                    for kind in [UnitType::Flagship, UnitType::Dreadnought] {
                        let Some(stack) = state.systems[&key].space.get(&id).and_then(|g| g.get(&kind)).cloned()
                        else {
                            continue;
                        };
                        add_units(
                            &mut state.systems.get_mut(&to).expect("system exists").space,
                            id,
                            kind,
                            stack.count,
                            stack.damaged,
                        );
                        remove_units(
                            &mut state.systems.get_mut(&key).expect("system exists").space,
                            id,
                            kind,
                            stack.count,
                            true,
                        )?;
                    }
                    remove_excess_ships(state, key, id)?;
                }
                remove_excess_ships(state, to, id)?;
                let text = format!(
                    "{} gathered their dreadnoughts in {}.",
                    player_name(state, id),
                    describe_system(state, to)?
                );
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "letnevhero",
        Effect {
            action: true,
            resolve: run(|state, id, _, _| {
                mark_used(state, id, "darktalon")?;
                let text =
                    format!("{}'s fleets are not limited by their fleet pool this round.", player_name(state, id));
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "mentakhero",
        Effect {
            windows: windows(&[WindowId::CombatStart]),
            usable: usable(|state, id, _| {
                state.tactical.as_ref().is_some_and(|t| t.space_combat.is_some()) && combatants(state).contains(&id)
            }),
            resolve: run(|state, id, _, _| {
                set_combat_flag(space_combat_mut(state), "ipswitch", id);
                Ok(())
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t.insert(
        "muaathero",
        Effect {
            windows: windows(&[WindowId::AfterMove]),
            usable: usable(|state, id, context| {
                let Some(key) = context.system.filter(|_| context.player == Some(id)) else { return false };
                let system = throw(system_of(state, key));
                !is_home_system(system)
                    && !system.planets.iter().any(|p| p == MECATOL_REX)
                    && count_of(system.space.get(&id), UnitType::Warsun) > 0
            }),
            resolve: run(|state, id, _targets, context| {
                let key = system_of(state, ctx_system(context))?.key;
                let planets = state.systems[&key].planets.clone();
                for other in others(state, id) {
                    for kind in unit_types(state.systems[&key].space.get(&other)) {
                        let count = count_of(state.systems[&key].space.get(&other), kind);
                        destroy_units(state, other, &Where::space(key), kind, count, Some(id))?;
                    }
                    for planet in &planets {
                        for kind in unit_types(state.planets[planet.as_str()].units.get(&other)) {
                            let count = count_of(state.planets[planet.as_str()].units.get(&other), kind);
                            destroy_units(state, other, &Where::planet(key, planet), kind, count, Some(id))?;
                        }
                    }
                }
                let planets = state.systems[&key].planets.clone();
                let lost: Vec<PlayerId> = planets.iter().filter_map(|p| state.planets[p.as_str()].controller).collect();
                for planet in &planets {
                    state.planets.shift_remove(planet);
                }
                let system = state.systems.get_mut(&key).expect("system exists");
                system.planets = Vec::new();
                system.system_id = "80".into();
                if let Some(Tile::System { system_id, .. }) =
                    usize::try_from(key).ok().and_then(|k| state.map.get_mut(k))
                {
                    *system_id = "80".into();
                }
                for owner in unique(lost) {
                    check_elimination(state, owner);
                }
                let text =
                    format!("{} turned {} into a supernova.", player_name(state, id), describe_system(state, key)?);
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, context| {
                let system = throw(system_of(state, ctx_system(context)));
                let value = system.planets.iter().fold(0, |sum, p| {
                    sum + if state.planets[p.as_str()].controller != Some(id) {
                        planet_resources(state, p) + planet_influence(state, p)
                    } else {
                        -10
                    }
                });
                let enemies = others(state, id).into_iter().any(|o| units_in(state, o, system) > 0);
                if value >= 0 && enemies {
                    nothing()
                } else {
                    None
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "naaluhero",
        Effect {
            windows: windows(&[WindowId::StatusEnd]),
            resolve: run(|state, id, _, _| {
                for other in others(state, id) {
                    take_note(state, other, id)?;
                }
                Ok(())
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t.insert(
        "naazhero",
        Effect {
            action: true,
            targets: targets(&["cards"]),
            play: run(|state, _id, targets, _| {
                let cards = targets.cards.clone().unwrap_or_default();
                ensure(cards.len() <= 2, "Choose up to 2 strategy cards.")?;
                let readied: Vec<&String> = state
                    .strategy_cards
                    .iter()
                    .filter(|&card| {
                        !state.seating.iter().any(|p| {
                            state.players[p].strategy_cards.iter().any(|held| held.id == *card && held.exhausted)
                        })
                    })
                    .collect();
                ensure(cards.iter().all(|c| readied.contains(&c)), "Choose readied or unchosen strategy cards.")
            }),
            resolve: run(|state, id, targets, _| {
                gain_relic(state, id, None)?;
                for card in targets.cards.iter().flatten() {
                    ask_secondaries(state, id, card, &[id], &[id]);
                }
                Ok(())
            }),
            bot: bot(|state, _, _| {
                let cards = &state.strategy_cards;
                let slice = cards[cards.len().min(2)..cards.len().min(4)].to_vec();
                Some(EffectTargets { cards: Some(slice), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "nekrohero",
        Effect {
            action: true,
            targets: targets(&["planet", "technology"]),
            usable: usable(|state, id, _| !flayesh_targets(state, id).is_empty()),
            play: run(|state, id, targets, _| {
                let planet = target_planet(state, targets)?;
                ensure(
                    flayesh_targets(state, id).contains(&planet.name),
                    "Choose a planet with a technology specialty where you have units.",
                )?;
                let tech = technologies_by_id().get(&target_technology(targets)?);
                ensure(
                    tech.and_then(|t| t.color)
                        .is_some_and(|color| planet_tech_specialties(state, &planet.name).contains(&color)),
                    "Choose a technology of the planet's specialty.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let planet = target_planet(state, targets)?;
                let (key, name) = (planet.system, planet.name.clone());
                let owners: Vec<PlayerId> = planet.units.keys().copied().collect();
                for owner in owners {
                    if owner == id {
                        continue;
                    }
                    for kind in unit_types(state.planets[name.as_str()].units.get(&owner)) {
                        let count = count_of(state.planets[name.as_str()].units.get(&owner), kind);
                        destroy_units(state, owner, &Where::planet(key, &name), kind, count, Some(id))?;
                    }
                }
                let value = planet_resources(state, &name) + planet_influence(state, &name);
                let player = player_of_mut(state, id)?;
                player.trade_goods += value;
                let tech = target_technology(targets)?;
                if !player.technologies.contains(&tech) {
                    player.technologies.push(tech.clone());
                }
                let text = format!(
                    "{} gained {} and {}.",
                    player.name,
                    plural(value, "trade good"),
                    technologies_by_id()[tech.as_str()].name
                );
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                for planet in flayesh_targets(state, id) {
                    let color = planet_tech_specialties(state, &planet).first().copied();
                    let tech = researchable_technologies(state, id).into_iter().find(|t| t.color == color);
                    if let Some(tech) = tech {
                        return Some(EffectTargets {
                            planet: Some(planet),
                            technology: Some(tech.id.clone()),
                            ..Default::default()
                        });
                    }
                }
                None
            }),
            ..Default::default()
        },
    );
    t.insert(
        "nomadhero",
        Effect {
            action: true,
            resolve: run(|state, id, _, _| {
                mark_used(state, id, "siven")?;
                let text = format!(
                    "{}'s flagship may leave systems with their command tokens this round.",
                    player_name(state, id)
                );
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "saarhero",
        Effect {
            action: true,
            targets: targets(&["system"]),
            usable: usable(|state, id, _| !gurno_targets(state, id).is_empty()),
            play: run(|state, id, targets, _| {
                let near = gurno_targets(state, id);
                ensure(near.contains(&target_system(state, targets)?.key), "Choose a system next to your space dock.")
            }),
            resolve: run(|state, id, targets, _| {
                let system = target_system(state, targets)?;
                let (key, planets) = (system.key, system.planets.clone());
                for other in others(state, id) {
                    for kind in [UnitType::Infantry, UnitType::Fighter] {
                        let count = count_of(state.systems[&key].space.get(&other), kind);
                        destroy_units(state, other, &Where::space(key), kind, count, Some(id))?;
                        for planet in &planets {
                            let count = count_of(state.planets[planet.as_str()].units.get(&other), kind);
                            destroy_units(state, other, &Where::planet(key, planet), kind, count, Some(id))?;
                        }
                    }
                }
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let mut ranked: Vec<(SystemKey, i32)> = gurno_targets(state, id)
                    .into_iter()
                    .map(|key| {
                        let system = &state.systems[&key];
                        let count = others(state, id).into_iter().fold(0, |sum, o| {
                            sum + count_of(system.space.get(&o), UnitType::Fighter)
                                + count_of(system.space.get(&o), UnitType::Infantry)
                                + system.planets.iter().fold(0, |n, p| {
                                    n + count_of(state.planets[p.as_str()].units.get(&o), UnitType::Infantry)
                                })
                        });
                        (key, count)
                    })
                    .collect();
                ranked.sort_by(|a, b| b.1.cmp(&a.1));
                match ranked.first() {
                    Some(&(key, count)) if count >= 4 => Some(EffectTargets { system: Some(key), ..Default::default() }),
                    _ => None,
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "solhero",
        Effect {
            action: true,
            resolve: run(|state, id, _, _| {
                let mut returned = 0;
                for system in state.systems.values_mut() {
                    if !system.command_tokens.contains(&id) {
                        continue;
                    }
                    system.command_tokens.retain(|&t| t != id);
                    returned += 1;
                }
                let text = format!(
                    "{} returned {} to their reinforcements.",
                    player_name(state, id),
                    plural(returned, "command token")
                );
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                if state.systems.values().filter(|s| s.command_tokens.contains(&id)).count() >= 5 {
                    nothing()
                } else {
                    None
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "titanshero",
        Effect {
            action: true,
            usable: usable(|state, id, _| state.planets.get("Elysium").and_then(|p| p.controller) == Some(id)),
            resolve: run(|state, _, _, _| {
                let elysium = state.planets.get_mut("Elysium").expect("Elysium is in the game");
                elysium.exhausted = false;
                elysium.attachments.push("titanshero".into());
                log(state, "Ul the Progenitor awakened Elysium.", LogExtra::default());
                Ok(())
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t.insert(
        "yssarilhero",
        Effect {
            action: true,
            resolve: run(|state, id, _, _| {
                for other in others(state, id) {
                    let hand = state.players[&other].action_cards.clone();
                    if hand.is_empty() {
                        continue;
                    }
                    let card = shuffle(state, &hand).swap_remove(0);
                    let hand = &mut state.players.get_mut(&other).expect("player exists").action_cards;
                    let index = hand.iter().position(|c| *c == card).expect("card in hand");
                    hand.remove(index);
                    player_of_mut(state, id)?.action_cards.push(card);
                }
                let text = format!("{} took an action card from each other player.", player_name(state, id));
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                if others(state, id).into_iter().filter(|o| !state.players[o].action_cards.is_empty()).count() >= 3 {
                    nothing()
                } else {
                    None
                }
            }),
            ..Default::default()
        },
    );
    t
}

/// Systems next to the Saar's space docks.
fn gurno_targets(state: &GameState, id: PlayerId) -> Vec<SystemKey> {
    let docks = state.systems.values().filter(|s| {
        count_of(s.space.get(&id), UnitType::Spacedock) > 0
            || s.planets.iter().any(|p| count_of(state.planets[p.as_str()].units.get(&id), UnitType::Spacedock) > 0)
    });
    unique(docks.flat_map(|s| adjacent_systems(state, s.key, None)))
}

/// `LEADER_EFFECTS`.
pub fn leader_effects() -> EffectArea {
    let mut leaders = agents();
    leaders.extend(commanders());
    leaders.extend(heroes());
    EffectArea { leaders, ..Default::default() }
}
