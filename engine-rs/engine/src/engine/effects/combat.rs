//! Port of app/game/engine/effects/combat.ts: action cards, abilities,
//! technologies, unit abilities and promissory notes used during space
//! combat, invasions and ground combat.
use std::collections::BTreeMap;

use crate::actions::ProductionOrder;
use crate::data::{is_ground_force, is_ship, technologies_by_id, unit_name, Anomaly};
use crate::engine::board::{
    adjacent_systems, controlled_planets, has_anomaly, other_ship_owners, planet_of, system_of, system_of_mut, wormholes_in,
};
use crate::engine::combat::{combat_flag, current_combat, current_combat_mut, reroll_all, reroll_misses, roll_hits, set_combat_flag};
use crate::engine::economy::{pay, produce, Currency, ProduceOptions};
use crate::engine::effects::helpers::{Where, destroy_units, exhaust_tech, ready_tech, target_system, target_technology};
use crate::engine::effects::types::{Bot, Effect, EffectArea, EffectTable, Play, Usable};
use crate::engine::helpers::{
    add_units, count_of, ensure, entries, has_ground_forces, has_ships, has_tech, log, player_name,
    player_of_mut, plural, remove_units, roll_die, sum_counts, unit_of, unit_types, units_available, LogExtra,
    NewPrompt,
};
use crate::engine::reactions::close_windows;
use crate::engine::tactical::{execute_retreat, queue_hits};
use crate::engine::units::unit_is;
use crate::engine::Result;
use crate::state::{
    CombatRoll, EffectTargets, Forces, GameState, GroundCombat, HitSource, Payment, PlayerId, PromptBody,
    SpaceCombat, SystemKey, UnitType, WindowContext, WindowId,
};

// --- Building effects -------------------------------------------------------------
// Shared with effects/agenda.rs and effects/exploration.rs.

pub(super) fn windows(ids: &[WindowId]) -> Option<Vec<WindowId>> {
    Some(ids.to_vec())
}

pub(super) fn targets(kinds: &[&'static str]) -> Option<Vec<&'static str>> {
    Some(kinds.to_vec())
}

pub(super) fn usable(f: impl Fn(&GameState, PlayerId, &WindowContext) -> bool + Send + Sync + 'static) -> Option<Usable> {
    Some(Box::new(f))
}

/// For `play` and `resolve`.
pub(super) fn run(
    f: impl Fn(&mut GameState, PlayerId, &EffectTargets, &WindowContext) -> Result<()> + Send + Sync + 'static,
) -> Option<Play> {
    Some(Box::new(f))
}

pub(super) fn bot(
    f: impl Fn(&GameState, PlayerId, &WindowContext) -> Option<EffectTargets> + Send + Sync + 'static,
) -> Option<Bot> {
    Some(Box::new(f))
}

/// `playerName` of a possibly undefined id, as JavaScript prints it.
pub(super) fn name_of(state: &GameState, id: Option<PlayerId>) -> String {
    match id {
        Some(id) => player_name(state, id),
        None => "Player undefined".to_string(),
    }
}

pub(super) fn orders_of(targets: &EffectTargets) -> Vec<ProductionOrder> {
    targets
        .production
        .iter()
        .flatten()
        .filter(|o| o.count > 0)
        .map(|o| ProductionOrder { unit: o.unit, count: o.count, planet: o.planet.clone() })
        .collect()
}

pub(super) fn no_payment() -> Payment {
    Payment { planets: vec![], trade_goods: 0 }
}

// --- Reading the combat in progress ---------------------------------------------

/// `CombatEffects`: either combat, read-only.
#[derive(Clone, Copy)]
enum CombatRef<'a> {
    Space(&'a SpaceCombat),
    Ground(&'a GroundCombat),
}

impl<'a> CombatRef<'a> {
    fn attacker(self) -> PlayerId {
        match self {
            CombatRef::Space(c) => c.attacker,
            CombatRef::Ground(c) => c.attacker,
        }
    }
    fn defender(self) -> PlayerId {
        match self {
            CombatRef::Space(c) => c.defender,
            CombatRef::Ground(c) => c.defender,
        }
    }
    fn rolls(self) -> &'a [CombatRoll] {
        match self {
            CombatRef::Space(c) => c.rolls.as_deref().unwrap_or(&[]),
            CombatRef::Ground(c) => c.rolls.as_deref().unwrap_or(&[]),
        }
    }
}

fn space_combat_of(state: &GameState) -> Option<&SpaceCombat> {
    let tactical = state.tactical.as_ref()?;
    if tactical.ground_combat.is_some() {
        return None;
    }
    tactical.space_combat.as_ref()
}

fn space_combat_of_mut(state: &mut GameState) -> Option<&mut SpaceCombat> {
    let tactical = state.tactical.as_mut()?;
    if tactical.ground_combat.is_some() {
        return None;
    }
    tactical.space_combat.as_mut()
}

fn ground_combat_of(state: &GameState) -> Option<&GroundCombat> {
    state.tactical.as_ref()?.ground_combat.as_ref()
}

fn ground_combat_of_mut(state: &mut GameState) -> Option<&mut GroundCombat> {
    state.tactical.as_mut()?.ground_combat.as_mut()
}

fn combat_of(state: &GameState) -> Option<CombatRef<'_>> {
    ground_combat_of(state).map(CombatRef::Ground).or_else(|| space_combat_of(state).map(CombatRef::Space))
}

fn combat_rolls_mut(state: &mut GameState) -> Option<&mut Option<Vec<CombatRoll>>> {
    let tactical = state.tactical.as_mut()?;
    match (&mut tactical.ground_combat, &mut tactical.space_combat) {
        (Some(ground), _) => Some(&mut ground.rolls),
        (None, Some(space)) => Some(&mut space.rolls),
        (None, None) => None,
    }
}

fn combat_round_modifiers_mut(state: &mut GameState) -> Option<&mut Option<BTreeMap<PlayerId, i32>>> {
    let tactical = state.tactical.as_mut()?;
    match (&mut tactical.ground_combat, &mut tactical.space_combat) {
        (Some(ground), _) => Some(&mut ground.round_modifiers),
        (None, Some(space)) => Some(&mut space.round_modifiers),
        (None, None) => None,
    }
}

/// Runs `f` on the dice of the combat in progress, taken out of the state so
/// that rerolls can draw from its generator. With no combat (or no dice) `f`
/// gets an empty list, as `ownRolls` gives `[]`, and nothing is put back.
fn with_combat_rolls<R>(state: &mut GameState, f: impl FnOnce(&mut GameState, &mut Vec<CombatRoll>) -> R) -> R {
    let taken = combat_rolls_mut(state).and_then(|rolls| rolls.take());
    let had = taken.is_some();
    let mut rolls = taken.unwrap_or_default();
    let out = f(state, &mut rolls);
    if had {
        if let Some(slot) = combat_rolls_mut(state) {
            *slot = Some(rolls);
        }
    }
    out
}

fn in_combat(state: &GameState, id: PlayerId) -> bool {
    combat_of(state).is_some_and(|c| c.attacker() == id || c.defender() == id)
}

fn in_space_combat(state: &GameState, id: PlayerId) -> bool {
    space_combat_of(state).is_some_and(|c| c.attacker == id || c.defender == id)
}

fn in_ground_combat(state: &GameState, id: PlayerId) -> bool {
    ground_combat_of(state).is_some_and(|c| c.attacker == id || c.defender == id)
}

/// `opponentOf`; `None` where the TypeScript would throw (no combat).
fn opponent_of(state: &GameState, id: PlayerId) -> Option<PlayerId> {
    let combat = combat_of(state)?;
    Some(if id == combat.attacker() { combat.defender() } else { combat.attacker() })
}

/// `activeKey`; `None` where the TypeScript would throw (no tactical action).
fn active_key(state: &GameState) -> Option<SystemKey> {
    state.tactical.as_ref().map(|t| t.system)
}

fn active_space(state: &GameState) -> Option<&Forces> {
    let key = active_key(state)?;
    system_of(state, key).ok().map(|s| &s.space)
}

fn own_rolls(state: &GameState, id: PlayerId) -> Vec<&CombatRoll> {
    match combat_of(state) {
        Some(combat) => combat.rolls().iter().filter(|r| r.player == id).collect(),
        None => Vec::new(),
    }
}

/// Cancels hits waiting in an assignHits prompt (Shields Holding, Maneuvering Jets).
fn cancel_hits(state: &mut GameState, reference: Option<i32>, count: i32) {
    let Some(prompt) = state.prompts.iter_mut().find(|p| Some(p.id) == reference) else { return };
    let player = prompt.player;
    let PromptBody::AssignHits { hits, .. } = &mut prompt.body else { return };
    *hits -= count.min(*hits);
    let remaining = *hits;
    log(state, format!("{} cancelled {}.", player_name(state, player), plural(count, "hit")), LogExtra::player(player));
    if remaining <= 0 {
        state.prompts.retain(|p| Some(p.id) != reference);
    }
}

fn hits_waiting(state: &GameState, reference: Option<i32>) -> bool {
    state
        .prompts
        .iter()
        .any(|p| Some(p.id) == reference && matches!(p.body, PromptBody::AssignHits { hits, .. } if hits > 0))
}

/// Units immune to Direct Hit say so in their text.
fn resists_direct_hit(state: &GameState, id: PlayerId, kind: UnitType) -> bool {
    unit_of(state, id, kind).is_some_and(|u| u.ability.as_ref().is_some_and(|a| a.contains("\"Direct Hit\"")))
}

/// `hitOpponent`; `non_fighter` is `options.nonFighter`.
fn hit_opponent(state: &mut GameState, id: PlayerId, hits: i32, non_fighter: bool) {
    let opponent = opponent_of(state, id).expect("a combat is in progress");
    let system = active_key(state).expect("a tactical action is in progress");
    queue_hits(
        state,
        vec![NewPrompt::new(
            opponent,
            PromptBody::AssignHits {
                hits,
                source: HitSource::SpaceCombat,
                system,
                planet: None,
                from: Some(id),
                non_fighter: if non_fighter { Some(hits) } else { None },
            },
        )],
    );
}

/// Replaces 1 of the opponent's infantry on the planet with 1 of your own.
fn convert_infantry(state: &mut GameState, id: PlayerId, into: UnitType) -> Result<()> {
    let combat_planet = ground_combat_of(state).expect("a ground combat is in progress").planet.clone();
    let planet = planet_of(state, &combat_planet)?;
    let (name, system) = (planet.name.clone(), planet.system);
    let opponent = opponent_of(state, id).expect("a combat is in progress");
    if count_of(planet.units.get(&opponent), UnitType::Infantry) == 0 {
        return Ok(());
    }
    destroy_units(state, opponent, &Where { system, planet: Some(name.to_string()) }, UnitType::Infantry, 1, Some(id))?;
    if units_available(state, id, into) > 0 {
        let planet = state.planets.get_mut(&name).expect("planet exists");
        add_units(&mut planet.units, id, into, 1, 0);
    }
    log(
        state,
        format!("{} replaced 1 of {}'s infantry on {}.", player_name(state, id), player_name(state, opponent), name),
        LogExtra::player(id),
    );
    Ok(())
}

/// Rolls 1 die per ship against its combat value; returns the hits.
fn roll_ships(state: &mut GameState, id: PlayerId, types: &[UnitType], label: &str) -> i32 {
    let dice: Vec<(UnitType, i32)> = types.iter().map(|&kind| (kind, roll_die(state))).collect();
    let hits = dice
        .iter()
        .filter(|(kind, roll)| *roll >= unit_of(state, id, *kind).and_then(|u| u.combat).unwrap_or(11))
        .count() as i32;
    let rolled: Vec<String> = dice.iter().map(|(_, roll)| roll.to_string()).collect();
    log(
        state,
        format!("{label}: {} rolled {} ({}).", player_name(state, id), rolled.join(", "), plural(hits, "hit")),
        LogExtra::player(id),
    );
    hits
}

fn repair_all(state: &mut GameState, id: PlayerId) -> Result<()> {
    let key = active_key(state).expect("a tactical action is in progress");
    let system = system_of_mut(state, key)?;
    if let Some(group) = system.space.get_mut(&id) {
        for stack in group.values_mut() {
            stack.damaged = 0;
        }
    }
    let planets = system.planets.clone();
    for name in &planets {
        let planet = state.planets.get_mut(name).expect("planet exists");
        if let Some(group) = planet.units.get_mut(&id) {
            for stack in group.values_mut() {
                stack.damaged = 0;
            }
        }
    }
    log(state, format!("{} repaired their units.", player_name(state, id)), LogExtra::player(id));
    Ok(())
}

// --- Action cards -------------------------------------------------------------

fn action_cards() -> EffectTable {
    let mut table = EffectTable::new();
    table.insert(
        "Morale Boost",
        Effect {
            windows: windows(&[WindowId::RoundStart]),
            usable: usable(|state, id, _| in_combat(state, id)),
            resolve: run(|state, id, _, _| {
                let Some(modifiers) = combat_round_modifiers_mut(state) else { return Ok(()) };
                let modifiers = modifiers.get_or_insert_with(BTreeMap::new);
                *modifiers.entry(id).or_insert(0) += 1;
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Fighter Prototype",
        Effect {
            windows: windows(&[WindowId::RoundStart]),
            usable: usable(|state, id, _| {
                in_space_combat(state, id)
                    && space_combat_of(state).is_some_and(|c| c.round == 1)
                    && active_space(state).is_some_and(|space| count_of(space.get(&id), UnitType::Fighter) > 0)
            }),
            resolve: run(|state, id, _, _| {
                if let Some(combat) = space_combat_of_mut(state) {
                    set_combat_flag(combat, "r.prototype", id);
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Skilled Retreat",
        Effect {
            windows: windows(&[WindowId::RoundStart]),
            targets: targets(&["system"]),
            usable: usable(|state, id, _| {
                in_space_combat(state, id) && skilled_retreat_options(state, id).is_some_and(|o| !o.is_empty())
            }),
            play: run(|state, id, targets, _| {
                let options = skilled_retreat_options(state, id).expect("a tactical action is in progress");
                let key = target_system(state, targets)?.key;
                ensure(options.contains(&key), "Choose an adjacent system without other players' ships.")
            }),
            resolve: run(|state, id, targets, _| {
                if space_combat_of(state).is_none() {
                    return Ok(());
                }
                execute_retreat(state, id, targets.system.expect("a system was chosen"), true)?;
                if let Some(combat) = space_combat_of_mut(state) {
                    combat.retreat = None;
                    let attacker = combat.attacker;
                    set_combat_flag(combat, "draw", attacker);
                }
                close_windows(state, &[WindowId::RoundStart]);
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Emergency Repairs",
        Effect {
            windows: windows(&[WindowId::RoundStart, WindowId::RoundEnd]),
            usable: usable(|state, id, _| in_combat(state, id)),
            resolve: run(|state, id, _, _| repair_all(state, id)),
            ..Default::default()
        },
    );
    table.insert(
        "Shields Holding",
        Effect {
            windows: windows(&[WindowId::BeforeCombatHits]),
            usable: usable(|state, _, context| hits_waiting(state, context.reference)),
            resolve: run(|state, _, _, context| {
                cancel_hits(state, context.reference, 2);
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Maneuvering Jets",
        Effect {
            windows: windows(&[WindowId::BeforeSpaceCannonHits]),
            usable: usable(|state, _, context| hits_waiting(state, context.reference)),
            resolve: run(|state, _, _, context| {
                cancel_hits(state, context.reference, 1);
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Direct Hit",
        Effect {
            windows: windows(&[WindowId::AfterSustain]),
            usable: usable(|state, _, context| {
                let (Some(player), Some(unit), Some(key)) = (context.player, context.unit, context.system) else {
                    return false;
                };
                let Ok(system) = system_of(state, key) else { return false };
                system.space.get(&player).and_then(|g| g.get(&unit)).map_or(0, |s| s.damaged) > 0
                    && !resists_direct_hit(state, player, unit)
            }),
            resolve: run(|state, id, _, context| {
                destroy_units(state, context.player.expect("context.player"), &Where::space(context.system.expect("context.system")), context.unit.expect("context.unit"), 1, Some(id))?;
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Courageous to the End",
        Effect {
            windows: windows(&[WindowId::AfterShipDestroyed]),
            usable: usable(|state, _, context| {
                let (Some(player), Some(key)) = (context.player, context.system) else { return false };
                system_of(state, key).is_ok_and(|s| has_ships(s.space.get(&player)))
            }),
            resolve: run(|state, id, _, context| {
                let target = context.unit.and_then(|unit| unit_of(state, id, unit)).and_then(|u| u.combat).unwrap_or(11);
                let dice = [roll_die(state), roll_die(state)];
                let hits = dice.iter().filter(|&&d| d >= target).count() as i32;
                let rolled: Vec<String> = dice.iter().map(|d| d.to_string()).collect();
                log(
                    state,
                    format!("Courageous to the End: rolled {} ({}).", rolled.join(", "), plural(hits, "hit")),
                    LogExtra::player(id),
                );
                queue_hits(
                    state,
                    vec![NewPrompt::new(
                        context.player.expect("context.player"),
                        PromptBody::AssignHits {
                            hits,
                            source: HitSource::DestroyShips,
                            system: context.system.expect("context.system"),
                            planet: None,
                            from: Some(id),
                            non_fighter: None,
                        },
                    )],
                );
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Intercept",
        Effect {
            windows: windows(&[WindowId::AfterRetreat]),
            usable: usable(|state, _, context| {
                space_combat_of(state).and_then(|c| c.retreat.as_ref()).map(|r| r.player) == context.player
            }),
            resolve: run(|state, _, _, context| {
                let Some(combat) = space_combat_of_mut(state) else { return Ok(()) };
                if combat.retreat.as_ref().map(|r| r.player) == context.player {
                    combat.retreat = None;
                    log(state, format!("{} cannot retreat this round.", name_of(state, context.player)), LogExtra::default());
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Salvage",
        Effect {
            windows: windows(&[WindowId::AfterCombat]),
            usable: usable(|state, _, context| {
                context.player.and_then(|p| state.players.get(&p)).is_some_and(|p| p.commodities > 0)
            }),
            resolve: run(|state, id, _, context| {
                let loser = player_of_mut(state, context.player.expect("context.player"))?;
                let amount = loser.commodities;
                loser.commodities = 0;
                let loser_name = loser.name.clone();
                player_of_mut(state, id)?.trade_goods += amount;
                log(
                    state,
                    format!("{loser_name} gave {} {}.", player_name(state, id), plural(amount, "commodity")),
                    LogExtra::player(id),
                );
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Bunker",
        Effect {
            windows: windows(&[WindowId::InvasionStart]),
            usable: usable(|state, id, context| {
                context.player != Some(id)
                    && context.system.is_some_and(|key| {
                        system_of(state, key).is_ok_and(|s| {
                            s.planets.iter().any(|p| state.planets.get(p).is_some_and(|p| p.controller == Some(id)))
                        })
                    })
            }),
            resolve: run(|state, id, _, _| {
                let tactical = state.tactical.as_mut().expect("a tactical action is in progress");
                tactical.flags.get_or_insert_with(Vec::new).push(format!("bunker:{id}"));
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Disable",
        Effect {
            windows: windows(&[WindowId::InvasionStart]),
            usable: usable(|state, id, context| {
                context.player == Some(id)
                    && context.system.is_some_and(|key| {
                        system_of(state, key).is_ok_and(|s| {
                            s.planets.iter().any(|p| {
                                state.planets.get(p).is_some_and(|planet| {
                                    planet
                                        .units
                                        .iter()
                                        .any(|(&owner, group)| owner != id && count_of(Some(group), UnitType::Pds) > 0)
                                })
                            })
                        })
                    })
            }),
            resolve: run(|state, id, _, _| {
                let tactical = state.tactical.as_mut().expect("a tactical action is in progress");
                tactical.flags.get_or_insert_with(Vec::new).push(format!("disable:{id}"));
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Parley",
        Effect {
            windows: windows(&[WindowId::AfterCommit]),
            usable: usable(|state, id, context| {
                context.planet.is_some()
                    && context.player != Some(id)
                    && context.planet.as_ref().and_then(|p| state.planets.get(p)).and_then(|p| p.controller) == Some(id)
            }),
            resolve: run(|state, _, _, context| {
                let invader = context.player.expect("context.player");
                let planet = planet_of(state, context.planet.as_deref().expect("context.planet"))?;
                let (name, key) = (planet.name.clone(), planet.system);
                let group = planet.units.get(&invader).cloned();
                system_of(state, key)?;
                let types = unit_types(group.as_ref());
                let space = &mut state.systems.get_mut(&key).expect("system exists").space;
                for kind in types {
                    let stack = &group.as_ref().expect("units on the planet")[&kind];
                    add_units(space, invader, kind, stack.count, stack.damaged);
                }
                state.planets.get_mut(&name).expect("planet exists").units.remove(&invader);
                let tactical = state.tactical.as_mut().expect("a tactical action is in progress");
                tactical.invaded.retain(|p| *p != name);
                log(state, format!("Parley: the units committed to {name} went back to space."), LogExtra::default());
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Fire Team",
        Effect {
            windows: windows(&[WindowId::AfterRolls]),
            usable: usable(|state, id, _| in_ground_combat(state, id) && !own_rolls(state, id).is_empty()),
            resolve: run(|state, id, _, _| {
                with_combat_rolls(state, |state, rolls| {
                    reroll_misses(state, rolls, |r| r.player == id, None);
                });
                Ok(())
            }),
            ..Default::default()
        },
    );
    table
}

/// `skilledRetreatOptions`; `None` where the TypeScript would throw.
fn skilled_retreat_options(state: &GameState, id: PlayerId) -> Option<Vec<SystemKey>> {
    let key = active_key(state)?;
    Some(
        adjacent_systems(state, key, None)
            .into_iter()
            .filter(|other| {
                let system = &state.systems[other];
                if !other_ship_owners(system, id).is_empty() {
                    return false;
                }
                if has_anomaly(system, Anomaly::Supernova) {
                    return false;
                }
                if has_anomaly(system, Anomaly::AsteroidField) && !has_tech(state, id, &["amd"]) {
                    return false;
                }
                true
            })
            .collect(),
    )
}

// --- Abilities ----------------------------------------------------------------

fn cruisers_and_destroyers(state: &GameState, id: PlayerId) -> i32 {
    let space = active_space(state).and_then(|s| s.get(&id));
    count_of(space, UnitType::Cruiser) + count_of(space, UnitType::Destroyer)
}

fn flagship_here(state: &GameState, id: PlayerId, unit: &str) -> bool {
    count_of(active_space(state).and_then(|s| s.get(&id)), UnitType::Flagship) > 0
        && unit_of(state, id, UnitType::Flagship).is_some_and(|u| u.id == unit)
}

fn sacrifice(state: &mut GameState, id: PlayerId, unit: Option<UnitType>) -> Result<()> {
    let space = active_space(state).expect("a tactical action is in progress").get(&id);
    let kind = match unit {
        Some(UnitType::Cruiser) => UnitType::Cruiser,
        Some(UnitType::Destroyer) => UnitType::Destroyer,
        _ if count_of(space, UnitType::Destroyer) > 0 => UnitType::Destroyer,
        _ => UnitType::Cruiser,
    };
    ensure(count_of(space, kind) > 0, format!("You have no {} there.", unit_name(kind)))?;
    let key = active_key(state).expect("a tactical action is in progress");
    destroy_units(state, id, &Where::space(key), kind, 1, None)?;
    Ok(())
}

fn abilities() -> EffectTable {
    let mut table = EffectTable::new();
    // Mentak
    table.insert(
        "ambush",
        Effect {
            windows: windows(&[WindowId::CombatStart]),
            usable: usable(|state, id, _| in_space_combat(state, id) && cruisers_and_destroyers(state, id) > 0),
            resolve: run(|state, id, _, _| {
                // Up to 2 cruisers or destroyers, cruisers first as they hit more often.
                let space = active_space(state).expect("a tactical action is in progress").get(&id);
                let mut types: Vec<UnitType> = Vec::new();
                for kind in [UnitType::Cruiser, UnitType::Destroyer] {
                    let mut i = 0;
                    while i < count_of(space, kind) && types.len() < 2 {
                        types.push(kind);
                        i += 1;
                    }
                }
                let hits = roll_ships(state, id, &types, "Ambush");
                hit_opponent(state, id, hits, false);
                Ok(())
            }),
            ..Default::default()
        },
    );
    // Letnev
    table.insert(
        "munitions",
        Effect {
            windows: windows(&[WindowId::RoundStart]),
            usable: usable(|state, id, _| in_space_combat(state, id) && state.players[&id].trade_goods >= 2),
            play: run(|state, id, _, _| {
                player_of_mut(state, id)?.trade_goods -= 2;
                Ok(())
            }),
            resolve: run(|state, id, _, _| {
                if let Some(combat) = space_combat_of_mut(state) {
                    set_combat_flag(combat, "r.munitions", id);
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    // Yin
    table.insert(
        "devotion",
        Effect {
            windows: windows(&[WindowId::RoundEnd]),
            targets: targets(&["unit"]),
            usable: usable(|state, id, _| {
                in_space_combat(state, id)
                    && !combat_flag(space_combat_of(state), "r.devotion", id)
                    && cruisers_and_destroyers(state, id) > 0
                    && opponent_of(state, id).is_some_and(|opponent| {
                        has_ships(active_space(state).and_then(|s| s.get(&opponent)))
                    })
            }),
            play: run(|state, id, targets, _| {
                let combat = space_combat_of_mut(state).expect("a space combat is in progress");
                set_combat_flag(combat, "r.devotion", id);
                sacrifice(state, id, targets.unit)
            }),
            resolve: run(|state, id, _, _| {
                hit_opponent(state, id, 1, false);
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "indoctrination",
        Effect {
            windows: windows(&[WindowId::GroundCombatStart]),
            targets: targets(&["payment", "choice"]),
            usable: usable(|state, id, _| {
                if !in_ground_combat(state, id) {
                    return false;
                }
                let Some(combat) = ground_combat_of(state) else { return false };
                let Some(planet) = state.planets.get(&combat.planet) else { return false };
                let Some(opponent) = opponent_of(state, id) else { return false };
                count_of(planet.units.get(&opponent), UnitType::Infantry) > 0
            }),
            play: run(|state, id, targets, _| {
                // Moyin's Ashes: 1 more influence for a mech instead.
                let mech = targets.choice.as_deref() == Some("mech");
                if mech {
                    ensure(unit_is(state, id, UnitType::Mech, &["yin_mech"]), "You cannot deploy a mech this way.")?;
                    ensure(
                        units_available(state, id, UnitType::Mech) > 0,
                        "You have no mechs in your reinforcements.",
                    )?;
                }
                pay(state, id, targets.payment.as_ref(), Currency::Influence, if mech { 3 } else { 2 }, None)?;
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let into = if targets.choice.as_deref() == Some("mech") { UnitType::Mech } else { UnitType::Infantry };
                convert_infantry(state, id, into)
            }),
            ..Default::default()
        },
    );
    table.insert(
        "ic",
        Effect {
            windows: windows(&[WindowId::CombatStart]),
            targets: targets(&["unit"]),
            usable: usable(|state, id, _| in_space_combat(state, id) && cruisers_and_destroyers(state, id) > 0),
            play: run(|state, id, targets, _| sacrifice(state, id, targets.unit)),
            resolve: run(|state, id, _, _| {
                hit_opponent(state, id, 1, true);
                Ok(())
            }),
            ..Default::default()
        },
    );
    // Nekro
    table.insert(
        "technological_singularity",
        Effect {
            windows: windows(&[WindowId::AfterUnitDestroyed]),
            targets: targets(&["technology"]),
            usable: usable(|state, id, context| {
                let Some(player) = context.player else { return false };
                in_combat(state, id)
                    && player != id
                    && !combat_flag(current_combat(state), "singularity", id)
                    && state.players.get(&player).is_some_and(|p| {
                        !p.promissory_notes_in_play.iter().any(|n| n.id == "antivirus" && n.owner == id)
                    })
                    && singularity_techs(state, id, player).is_some_and(|t| !t.is_empty())
            }),
            play: run(|state, id, targets, context| {
                let from = context.player.expect("context.player");
                let techs = singularity_techs(state, id, from).expect("player exists");
                let tech = target_technology(targets)?;
                ensure(
                    techs.contains(&tech),
                    format!("Choose a technology {} owns that you do not.", player_name(state, from)),
                )?;
                let combat = current_combat_mut(state).expect("a combat is in progress");
                set_combat_flag(combat, "singularity", id);
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let tech = targets.technology.clone().expect("a technology was chosen");
                let player = player_of_mut(state, id)?;
                if player.technologies.contains(&tech) {
                    return Ok(());
                }
                player.technologies.push(tech.clone());
                let name = player.name.clone();
                let tech_name = &technologies_by_id().get(tech.as_str()).expect("known technology").name;
                log(state, format!("{name} gained {tech_name}."), LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "nekro_flagship",
        Effect {
            windows: windows(&[WindowId::CombatStart]),
            usable: usable(|state, id, _| {
                in_space_combat(state, id)
                    && flagship_here(state, id, "nekro_flagship")
                    && has_ground_forces(active_space(state).and_then(|s| s.get(&id)))
            }),
            resolve: run(|state, id, _, _| {
                if let Some(combat) = space_combat_of_mut(state) {
                    set_combat_flag(combat, "alastor", id);
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    // Creuss
    table.insert(
        "ds",
        Effect {
            windows: windows(&[WindowId::CombatStart]),
            usable: usable(|state, id, _| {
                in_space_combat(state, id)
                    && active_key(state)
                        .and_then(|key| system_of(state, key).ok())
                        .is_some_and(|system| !wormholes_in(state, system, Some(id)).is_empty())
            }),
            resolve: run(|state, id, _, _| {
                hit_opponent(state, id, 1, false);
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "md_base",
        Effect {
            windows: windows(&[WindowId::RoundStart]),
            usable: usable(|state, id, _| {
                if !in_ground_combat(state, id) || !ready_tech(state, id, "md_base") {
                    return false;
                }
                let Some(planet) = ground_combat_of(state).and_then(|c| state.planets.get(&c.planet)) else {
                    return false;
                };
                unit_types(planet.units.get(&id))
                    .into_iter()
                    .any(|kind| unit_of(state, id, kind).is_some_and(|u| u.planetary_shield == Some(true)))
            }),
            play: run(|state, id, _, _| exhaust_tech(state, id, "md_base")),
            resolve: run(|state, id, _, _| {
                if let Some(combat) = ground_combat_of_mut(state) {
                    set_combat_flag(combat, "r.magen", id);
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "hacan_flagship",
        Effect {
            windows: windows(&[WindowId::AfterRolls]),
            targets: targets(&["amount"]),
            usable: usable(|state, id, _| {
                in_space_combat(state, id)
                    && flagship_here(state, id, "hacan_flagship")
                    && state.players[&id].trade_goods > 0
            }),
            play: run(|state, id, targets, _| {
                let amount = targets.amount.unwrap_or(1);
                ensure(
                    amount > 0 && amount <= state.players[&id].trade_goods,
                    "Spend a whole number of trade goods you have.",
                )?;
                player_of_mut(state, id)?.trade_goods -= amount;
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                // Each trade good lifts the missed die closest to hitting.
                let mut budget = targets.amount.unwrap_or(1);
                with_combat_rolls(state, |state, rolls| {
                    let own: Vec<usize> = (0..rolls.len()).filter(|&i| rolls[i].player == id).collect();
                    while budget > 0 {
                        let mut candidates: Vec<(usize, usize, i32)> = Vec::new();
                        for &r in &own {
                            let roll = &rolls[r];
                            for (index, d) in roll.dice.iter().enumerate() {
                                candidates.push((r, index, roll.target - (d + roll.modifier.unwrap_or(0))));
                            }
                        }
                        candidates.retain(|c| c.2 > 0);
                        if candidates.is_empty() {
                            break;
                        }
                        candidates.sort_by(|a, b| a.2.cmp(&b.2));
                        let (r, index, _) = candidates[0];
                        rolls[r].dice[index] += 1;
                        rolls[r].hits = roll_hits(state, &rolls[r]);
                        budget -= 1;
                    }
                });
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "sardakk_dreadnought2",
        Effect {
            windows: windows(&[WindowId::RoundEnd]),
            targets: targets(&["units"]),
            usable: usable(|state, id, _| {
                in_space_combat(state, id)
                    && count_of(active_space(state).and_then(|s| s.get(&id)), UnitType::Dreadnought) > 0
            }),
            play: run(|state, id, targets, _| {
                let opponent = opponent_of(state, id).expect("a combat is in progress");
                let chosen = entries(targets.units.as_ref());
                ensure(sum_counts(targets.units.as_ref()) <= 2, "Destroy up to 2 ships.")?;
                for (kind, count) in chosen {
                    ensure(is_ship(kind), format!("{} is not a ship.", unit_name(kind)))?;
                    let space = active_space(state).expect("a tactical action is in progress");
                    ensure(
                        count_of(space.get(&opponent), kind) >= count,
                        format!("{} does not have {count} {} there.", player_name(state, opponent), unit_name(kind)),
                    )?;
                }
                let key = active_key(state).expect("a tactical action is in progress");
                destroy_units(state, id, &Where::space(key), UnitType::Dreadnought, 1, None)?;
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let opponent = opponent_of(state, id).expect("a combat is in progress");
                for (kind, count) in entries(targets.units.as_ref()) {
                    let key = active_key(state).expect("a tactical action is in progress");
                    destroy_units(state, opponent, &Where::space(key), kind, count, Some(id))?;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    // Salvage Operations: rebuild a ship type lost in the combat just won.
    table.insert(
        "so",
        Effect {
            windows: windows(&[WindowId::AfterCombat]),
            targets: targets(&["production", "payment"]),
            usable: usable(|_, _, context| sum_counts(context.units.as_ref()) > 0),
            resolve: run(|state, id, targets, context| {
                let orders = orders_of(targets);
                if orders.is_empty() {
                    return Ok(());
                }
                ensure(
                    orders.len() == 1
                        && orders[0].count == 1
                        && is_ship(orders[0].unit)
                        && context.units.as_ref().and_then(|u| u.get(&orders[0].unit)).copied().unwrap_or(0) > 0,
                    "Produce 1 ship of a type destroyed in the combat.",
                )?;
                let payment = targets.payment.clone().unwrap_or_else(no_payment);
                produce(
                    state,
                    id,
                    context.system.expect("context.system"),
                    &orders,
                    &payment,
                    ProduceOptions { limit: Some(1), ..Default::default() },
                )
            }),
            ..Default::default()
        },
    );
    // The Crown of Thalnos (law)
    table.insert(
        "crown_of_thalnos",
        Effect {
            windows: windows(&[WindowId::AfterRolls]),
            usable: usable(|state, id, _| {
                in_combat(state, id)
                    && !combat_flag(current_combat(state), "r.thalnos", id)
                    && own_rolls(state, id).iter().any(|r| (r.hits as usize) < r.dice.len())
            }),
            resolve: run(|state, id, _, _| {
                let combat = current_combat_mut(state).expect("a combat is in progress");
                set_combat_flag(combat, "r.thalnos", id);
                let mut losses: Vec<UnitType> = Vec::new();
                with_combat_rolls(state, |state, rolls| {
                    reroll_misses(state, rolls, |r| r.player == id, Some(&mut |roll: &CombatRoll| losses.push(roll.unit)));
                });
                let key = active_key(state).expect("a tactical action is in progress");
                let planet = ground_combat_of(state).map(|g| g.planet.clone());
                for kind in losses {
                    destroy_units(state, id, &Where { system: key, planet: planet.as_deref().map(str::to_string) }, kind, 1, None)?;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    table
}

/// `singularityTechs`; `None` where the TypeScript would throw (no such player).
fn singularity_techs(state: &GameState, id: PlayerId, from: PlayerId) -> Option<Vec<String>> {
    let mine = &state.players.get(&id)?.technologies;
    let assimilator = has_tech(state, id, &["vax", "vay"]);
    Some(
        state
            .players
            .get(&from)?
            .technologies
            .iter()
            .filter(|tech| {
                !mine.contains(tech)
                    && (technologies_by_id().get(tech.as_str()).and_then(|t| t.faction).is_none() || assimilator)
            })
            .cloned()
            .collect(),
    )
}

// --- Promissory notes -----------------------------------------------------------

fn note_owner(state: &GameState, id: PlayerId, note: &str) -> Option<PlayerId> {
    state.players[&id].promissory_notes.iter().find(|n| n.id == note).map(|n| n.owner)
}

fn notes() -> EffectTable {
    let mut table = EffectTable::new();
    table.insert(
        "war_funding",
        Effect {
            windows: windows(&[WindowId::AfterRolls]),
            usable: usable(|state, id, _| {
                let owner = note_owner(state, id, "war_funding");
                owner.is_some() && owner != Some(id) && in_space_combat(state, id)
            }),
            resolve: run(|state, id, _, _| {
                let opponent = opponent_of(state, id).expect("a combat is in progress");
                with_combat_rolls(state, |state, rolls| {
                    for roll in rolls.iter_mut().filter(|r| r.player == opponent) {
                        reroll_all(state, std::slice::from_mut(roll));
                    }
                    reroll_misses(state, rolls, |r| r.player == id, None);
                });
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "antivirus",
        Effect {
            windows: windows(&[WindowId::CombatStart, WindowId::GroundCombatStart]),
            usable: usable(|state, id, context| in_combat(state, id) && context.note_owner == context.player),
            resolve: run(|_, _, _, _| Ok(())),
            ..Default::default()
        },
    );
    table.insert(
        "tekklar",
        Effect {
            windows: windows(&[WindowId::GroundCombatStart]),
            usable: usable(|state, id, _| {
                let owner = note_owner(state, id, "tekklar");
                owner.is_some() && owner != Some(id) && in_ground_combat(state, id)
            }),
            resolve: run(|state, id, _, _| {
                if ground_combat_of(state).is_none() {
                    return Ok(());
                }
                let opponent = opponent_of(state, id).expect("a combat is in progress");
                let sardakk = state.players[&opponent].faction == crate::state::FactionId::Sardakk;
                let combat = ground_combat_of_mut(state).expect("a ground combat is in progress");
                let modifiers = combat.modifiers.get_or_insert_with(BTreeMap::new);
                *modifiers.entry(id).or_insert(0) += 1;
                if sardakk {
                    *modifiers.entry(opponent).or_insert(0) -= 1;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "greyfire",
        Effect {
            windows: windows(&[WindowId::GroundCombatStart]),
            usable: usable(|state, id, _| {
                let owner = note_owner(state, id, "greyfire");
                if owner.is_none() || owner == Some(id) || !in_ground_combat(state, id) {
                    return false;
                }
                let Some(planet) = ground_combat_of(state).and_then(|c| state.planets.get(&c.planet)) else {
                    return false;
                };
                let Some(opponent) = opponent_of(state, id) else { return false };
                let group = planet.units.get(&opponent);
                let defenders: i32 = unit_types(group)
                    .into_iter()
                    .filter(|&kind| is_ground_force(kind))
                    .map(|kind| count_of(group, kind))
                    .sum();
                state.players[&opponent].faction != crate::state::FactionId::Yin
                    && defenders >= 2
                    && count_of(group, UnitType::Infantry) > 0
            }),
            resolve: run(|state, id, _, _| convert_infantry(state, id, UnitType::Infantry)),
            ..Default::default()
        },
    );
    table.insert(
        "ragh",
        Effect {
            windows: windows(&[WindowId::AfterCommit]),
            targets: targets(&["planet"]),
            usable: usable(|state, id, context| {
                let owner = note_owner(state, id, "ragh");
                let (Some(owner), Some(planet)) = (owner, context.planet.as_ref()) else { return false };
                context.player == Some(id)
                    && owner != id
                    && state.planets.get(planet).is_some_and(|p| has_ground_forces(p.units.get(&owner)))
            }),
            resolve: run(|state, id, targets, context| {
                let Some(saar) =
                    state.seating.iter().copied().find(|p| state.players[p].faction == crate::state::FactionId::Saar)
                else {
                    return Ok(());
                };
                let from = planet_of(state, context.planet.as_deref().expect("context.planet"))?;
                let from_name = from.name.clone();
                let destinations: Vec<String> = controlled_planets(state, saar)
                    .into_iter()
                    .filter(|p| p.name != from_name)
                    .map(|p| p.name.clone())
                    .collect();
                let to = destinations
                    .iter()
                    .find(|p| Some(*p) == targets.planet.as_ref())
                    .or(destinations.first())
                    .cloned();
                let kinds: Vec<UnitType> =
                    unit_types(from.units.get(&saar)).into_iter().filter(|&k| is_ground_force(k)).collect();
                for kind in kinds {
                    let from = state.planets.get_mut(&from_name).expect("planet exists");
                    let count = count_of(from.units.get(&saar), kind);
                    remove_units(&mut from.units, saar, kind, count, true)?;
                    if let Some(to) = &to {
                        let to = state.planets.get_mut(to).expect("planet exists");
                        add_units(&mut to.units, saar, kind, count, 0);
                    }
                }
                let suffix = to.as_ref().map(|t| format!(" for {t}")).unwrap_or_default();
                log(
                    state,
                    format!("Ragh's Call: the Saar ground forces left {from_name}{suffix}."),
                    LogExtra::player(id),
                );
                Ok(())
            }),
            ..Default::default()
        },
    );
    table
}

/// `COMBAT_EFFECTS`.
pub fn combat_effects() -> EffectArea {
    EffectArea { action_cards: action_cards(), abilities: abilities(), notes: notes(), ..Default::default() }
}
