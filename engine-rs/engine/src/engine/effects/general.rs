//! Port of app/game/engine/effects/general.ts: action cards, abilities and
//! promissory notes that act outside combat and the agenda phase: component
//! actions, movement, planets, the strategy and status phases, and trade.
use std::collections::HashSet;

use crate::actions::{ProductionOrder, Research};
use crate::data::{action_cards_by_id, is_ground_force, is_ship, technologies_by_id, unit_name, PlanetTrait, INFINITY};
use crate::engine::agenda::discard_law;
use crate::engine::board::{
    adjacent_systems, are_neighbors, controlled_planets, is_home_system, other_ship_owners, planet_of, planet_of_mut,
    planet_resources, planet_traits, system_of, system_of_mut, wormholes_of, MECATOL_REX,
};
use crate::engine::combat::{enforce_fleet_supply, remove_excess_ships};
use crate::engine::control::{gain_control, GainControlOptions};
use crate::engine::economy::{pay, produce, production_capacity, production_cost, CapacityOptions, Currency, ProduceOptions};
use crate::engine::events::gain_trade_goods_from;
use crate::engine::helpers::{
    add_units, any_unit, ask, count_of, draw_action_cards, ensure, has_ships, has_tech, log, player_name, player_of,
    player_of_mut, plural, random, remove_units, roll_die, sum_counts, tokens_in_reinforcements, total_units, unit_of,
    unit_types, units_available, LogExtra, NewPrompt,
};
use crate::engine::leaders::has_commander;
use crate::engine::phases::{end_turn_now, undo_last_pick};
use crate::engine::reactions::{cancel_pending, close_windows, open_window};
use crate::engine::strategic::set_pools;
use crate::engine::tactical::describe_system;
use crate::engine::technology::research;
use crate::engine::units::unit_is;
use crate::engine::Result;
use crate::state::{
    CombatRoll, EffectTargets, FactionId, GameState, HitSource, Payment, PlayerId, PromptBody, SystemKey, SystemState,
    TacticalStep, UnitType, WindowContext, WindowId, Wormhole,
};

use super::helpers::{
    can_spend_strategy_token, destroy_units, exhaust_tech, mark_used, own_planet, place_command_token, place_units,
    ready_tech, set_tactical_flag, spend_strategy_token, target_planet, target_player, target_system,
    target_technology, Where,
};
use super::types::{play, try_usable, usable, Effect, EffectArea, EffectTable};

/// A value the TypeScript asserts is there (`x!`).
fn need<T>(value: Option<T>) -> T {
    value.expect("value asserted present")
}

/// A system key no system has: `undefined` passed where a key is expected,
/// so lookups fail as they do in the TypeScript.
const UNDEFINED_KEY: SystemKey = i32::MIN;

fn key_or_undefined(key: Option<SystemKey>) -> SystemKey {
    key.unwrap_or(UNDEFINED_KEY)
}

/// A planet name, or "undefined" as the TypeScript prints a missing one.
fn name_or_undefined(name: Option<&str>) -> &str {
    name.unwrap_or("undefined")
}

/// `playerOf(state, id)` where `id` may be undefined.
fn player_mut(state: &mut GameState, id: Option<PlayerId>) -> Result<&mut crate::state::PlayerState> {
    match id {
        Some(id) => player_of_mut(state, id),
        None => crate::engine::helpers::fail("Unknown player undefined."),
    }
}

fn is_sabotage(card: Option<&str>) -> bool {
    card.is_some_and(|card| action_cards_by_id().get(card).is_some_and(|c| c.name == "Sabotage"))
}

fn has_strategy_token(state: &GameState, id: PlayerId) -> bool {
    can_spend_strategy_token(state, id)
}

fn units_in(state: &GameState, id: PlayerId, key: SystemKey) -> Result<i32> {
    let system = system_of(state, key)?;
    Ok(total_units(system.space.get(&id), any_unit)
        + system.planets.iter().map(|p| total_units(state.planets[p].units.get(&id), any_unit)).sum::<i32>())
}

fn require_ready(state: &GameState, name: &str) -> Result<()> {
    ensure(!planet_of(state, name)?.exhausted, format!("{name} is already exhausted."))
}

fn is_non_home_planet(state: &GameState, name: &str) -> Result<bool> {
    Ok(!is_home_system(system_of(state, planet_of(state, name)?.system)?))
}

/// The tactical action's player and step, if one is in progress.
fn tactical_is(state: &GameState, id: PlayerId) -> bool {
    state.tactical.as_ref().is_some_and(|t| t.player == id)
}

fn in_movement(state: &GameState, id: PlayerId) -> bool {
    state.tactical.as_ref().is_some_and(|t| t.player == id && t.step == TacticalStep::Movement)
}

// --- Creuss wormhole tokens -----------------------------------------------------

const CREUSS_TOKENS: [Wormhole; 2] = [Wormhole::Alpha, Wormhole::Beta];

fn place_creuss_token(state: &mut GameState, id: PlayerId, targets: &EffectTargets) -> Result<()> {
    let choice = targets.choice.clone().unwrap_or_default().to_uppercase();
    let wormhole = match choice.as_str() {
        "ALPHA" => Some(Wormhole::Alpha),
        "BETA" => Some(Wormhole::Beta),
        _ => None,
    };
    ensure(
        wormhole.is_some_and(|w| CREUSS_TOKENS.contains(&w)),
        "Choose the \"alpha\" or \"beta\" wormhole token.",
    )?;
    let wormhole = need(wormhole);
    let system = target_system(state, targets)?;
    let key = system.key;
    let owns_planet = system.planets.iter().any(|p| state.planets[p].controller == Some(id));
    ensure(
        owns_planet || (!is_home_system(system) && other_ship_owners(system, id).is_empty()),
        "Choose a system with a planet you control, or a non-home system without other players' ships.",
    )?;
    for other in state.systems.values_mut() {
        other.added_wormholes.retain(|&w| w != wormhole);
    }
    system_of_mut(state, key)?.added_wormholes.push(wormhole);
    let text = format!(
        "{} placed the {} wormhole token in {}.",
        player_name(state, id),
        choice.to_lowercase(),
        describe_system(state, key)?
    );
    log(state, text, LogExtra::player(id));
    Ok(())
}

// --- Moving ground forces -------------------------------------------------------

/// `transferGroundForces`' options.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TransferOptions {
    /// `INFINITY` for no limit.
    pub limit: i32,
    pub near: bool,
    pub infantry_only: bool,
    pub from_planets: bool,
}

/// Moves ground forces to planets the player controls. `near` limits each
/// move to the same or an adjacent system (Bioplasmosis).
pub fn transfer_ground_forces(
    state: &mut GameState,
    id: PlayerId,
    targets: &EffectTargets,
    options: TransferOptions,
) -> Result<()> {
    let transfers = targets.transfers.clone().unwrap_or_default();
    let total: i64 = transfers.iter().map(|t| t.count as i64).sum();
    let limit = if options.limit == INFINITY { "Infinity".to_string() } else { options.limit.to_string() };
    ensure(options.limit == INFINITY || total <= options.limit as i64, format!("Move at most {limit} units."))?;
    for transfer in &transfers {
        ensure(transfer.count > 0, "Move a whole number of units.")?;
        ensure(is_ground_force(transfer.unit), "Only ground forces can be moved this way.")?;
        ensure(
            !options.infantry_only || transfer.unit == UnitType::Infantry,
            "Only infantry can be moved this way.",
        )?;
        let destination = planet_of(state, &transfer.to)?;
        ensure(destination.controller == Some(id), format!("You do not control {}.", transfer.to))?;
        let destination_system = destination.system;
        let from = &transfer.from;
        let from_planet = from.planet.as_deref().filter(|p| !p.is_empty());
        if let Some(from_planet) = from_planet {
            let origin = planet_of(state, from_planet)?;
            ensure(!options.from_planets || origin.controller == Some(id), format!("You do not control {from_planet}."))?;
        } else {
            ensure(!options.from_planets, "Move units from planets you control.")?;
        }
        let from_system = match from_planet {
            Some(p) => planet_of(state, p)?.system,
            None => from.system,
        };
        if options.near {
            ensure(
                from_system == destination_system
                    || adjacent_systems(state, from_system, None).contains(&destination_system),
                format!("{} is not in the same or an adjacent system.", transfer.to),
            )?;
        }
        let forces = match from_planet {
            Some(p) => &mut planet_of_mut(state, p)?.units,
            None => &mut system_of_mut(state, from_system)?.space,
        };
        remove_units(forces, id, transfer.unit, transfer.count, true)?;
        add_units(&mut planet_of_mut(state, &transfer.to)?.units, id, transfer.unit, transfer.count, 0);
    }
    if total > 0 {
        log(
            state,
            format!("{} moved {}.", player_name(state, id), plural(total as i32, "ground force")),
            LogExtra::player(id),
        );
    }
    Ok(())
}

// --- Production outside the production step ---------------------------------------

/// `produceWithin`'s options.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WithinOptions {
    /// `INFINITY` for no limit.
    pub limit: i32,
    pub max_cost: Option<i32>,
}

pub fn produce_within(
    state: &mut GameState,
    id: PlayerId,
    key: SystemKey,
    targets: &EffectTargets,
    options: WithinOptions,
) -> Result<()> {
    let orders: Vec<ProductionOrder> = targets
        .production
        .iter()
        .flatten()
        .filter(|o| o.count > 0)
        .map(|o| ProductionOrder { unit: o.unit, count: o.count, planet: o.planet.clone() })
        .collect();
    if orders.is_empty() {
        return Ok(());
    }
    if let Some(max_cost) = options.max_cost {
        let cost = production_cost(state, id, &orders)?;
        ensure(cost <= max_cost, format!("Those units cost {cost}, more than the {max_cost} allowed."))?;
    }
    let payment = targets.payment.clone().unwrap_or(Payment { planets: vec![], trade_goods: 0 });
    produce(state, id, key, &orders, &payment, ProduceOptions { limit: Some(options.limit), ..Default::default() })
}

fn insert(table: &mut EffectTable, key: &'static str, effect: Effect) {
    table.insert(key, effect);
}

fn windows(list: &[WindowId]) -> Option<Vec<WindowId>> {
    Some(list.to_vec())
}

fn targets(list: &[&'static str]) -> Option<Vec<&'static str>> {
    Some(list.to_vec())
}

/// Destroys every unit of a type on a planet, owner by owner.
fn destroy_all_on(state: &mut GameState, id: PlayerId, targets: &EffectTargets, kind: UnitType) -> Result<()> {
    let planet = target_planet(state, targets)?;
    let (system, name) = (planet.system, planet.name.clone());
    let owners: Vec<PlayerId> = planet.units.keys().copied().collect();
    for owner in owners {
        let count = count_of(state.planets[&name].units.get(&owner), kind);
        destroy_units(state, owner, &Where::planet(system, name.clone()), kind, count, Some(id))?;
    }
    Ok(())
}

// --- Action cards -------------------------------------------------------------

fn action_cards() -> EffectTable {
    let mut t = EffectTable::new();
    insert(
        &mut t,
        "Sabotage",
        Effect {
            windows: windows(&[WindowId::ActionCardPlayed]),
            usable: usable(|state, _id, context| {
                !is_sabotage(context.card.as_deref())
                    && !context.player.is_some_and(|p| has_commander(state, p, "bastioncommander"))
            }),
            resolve: play(|state, _id, _targets, context| {
                cancel_pending(state, context.reference);
                Ok(())
            }),
            ..Default::default()
        },
    );

    // Component actions
    insert(
        &mut t,
        "Cripple Defenses",
        Effect {
            action: true,
            targets: targets(&["planet"]),
            play: play(|state, _id, targets, _| {
                target_planet(state, targets)?;
                Ok(())
            }),
            resolve: play(|state, id, targets, _| destroy_all_on(state, id, targets, UnitType::Pds)),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Economic Initiative",
        Effect {
            action: true,
            resolve: play(|state, id, _, _| {
                let names: Vec<String> = controlled_planets(state, id).iter().map(|p| p.name.clone()).collect();
                for name in names {
                    if planet_traits(state, &name).contains(&PlanetTrait::Cultural) {
                        state.planets.get_mut(&name).expect("planet exists").exhausted = false;
                    }
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Focused Research",
        Effect {
            action: true,
            targets: targets(&["technology", "planets"]),
            usable: usable(|state, id, _| {
                state.players[&id].trade_goods >= 4 && state.players[&id].faction != FactionId::Nekro
            }),
            play: play(|state, id, targets, _| {
                target_technology(targets)?;
                player_of_mut(state, id)?.trade_goods -= 4;
                Ok(())
            }),
            resolve: play(|state, id, targets, _| {
                let request = Research {
                    technology: target_technology(targets)?,
                    skips: targets.planets.clone(),
                    use_aida: None,
                    inheritance: None,
                    prophets_tears: None,
                    riftmeld: None,
                };
                research(state, id, &request)
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Frontline Deployment",
        Effect {
            action: true,
            targets: targets(&["planet"]),
            play: play(|state, id, targets, _| {
                own_planet(state, id, targets)?;
                Ok(())
            }),
            resolve: play(|state, id, targets, _| {
                let planet = own_planet(state, id, targets)?;
                let place = Where::planet(planet.system, planet.name.clone());
                place_units(state, id, UnitType::Infantry, 3, &place)?;
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Ghost Ship",
        Effect {
            action: true,
            targets: targets(&["system"]),
            usable: usable(|state, id, _| units_available(state, id, UnitType::Destroyer) > 0),
            play: play(|state, id, targets, _| {
                let system = target_system(state, targets)?;
                ensure(!is_home_system(system), "Choose a non-home system.")?;
                ensure(!wormholes_of(system).is_empty(), "Choose a system with a wormhole.")?;
                ensure(other_ship_owners(system, id).is_empty(), "That system contains other players' ships.")
            }),
            resolve: play(|state, id, targets, _| {
                let key = target_system(state, targets)?.key;
                place_units(state, id, UnitType::Destroyer, 1, &Where::space(key))?;
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Industrial Initiative",
        Effect {
            action: true,
            resolve: play(|state, id, _, _| {
                let industrial = controlled_planets(state, id)
                    .iter()
                    .filter(|p| planet_traits(state, &p.name).contains(&PlanetTrait::Industrial))
                    .count() as i32;
                gain_trade_goods_from(state, id, industrial, "Industrial Initiative");
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Insubordination",
        Effect {
            action: true,
            targets: targets(&["player"]),
            play: play(|state, id, targets, _| {
                target_player(state, id, targets, true)?;
                Ok(())
            }),
            resolve: play(|state, id, targets, _| {
                let target = target_player(state, id, targets, true)?;
                let target = player_of_mut(state, target)?;
                if target.pools.tactic > 0 {
                    target.pools.tactic -= 1;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Lucky Shot",
        Effect {
            action: true,
            targets: targets(&["system", "player", "unit"]),
            play: play(|state, id, targets, _| {
                let system = target_system(state, targets)?;
                ensure(
                    system.planets.iter().any(|p| state.planets[p].controller == Some(id)),
                    "Choose a system that contains a planet you control.",
                )?;
                let victim = target_player(state, id, targets, true)?;
                let unit = targets.unit;
                ensure(
                    matches!(unit, Some(UnitType::Dreadnought | UnitType::Cruiser | UnitType::Destroyer)),
                    "Choose a dreadnought, cruiser or destroyer.",
                )?;
                let unit = need(unit);
                ensure(
                    count_of(system.space.get(&victim), unit) > 0,
                    format!("{} has no {} there.", player_name(state, victim), unit_name(unit)),
                )
            }),
            resolve: play(|state, id, targets, _| {
                destroy_units(
                    state,
                    need(targets.player),
                    &Where::space(need(targets.system)),
                    need(targets.unit),
                    1,
                    Some(id),
                )?;
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Mining Initiative",
        Effect {
            action: true,
            targets: targets(&["planet"]),
            play: play(|state, id, targets, _| {
                own_planet(state, id, targets)?;
                Ok(())
            }),
            resolve: play(|state, id, targets, _| {
                let name = own_planet(state, id, targets)?.name.clone();
                let resources = planet_resources(state, &name);
                gain_trade_goods_from(state, id, resources, "Mining Initiative");
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Plague",
        Effect {
            action: true,
            targets: targets(&["planet"]),
            play: play(|state, id, targets, _| {
                let planet = target_planet(state, targets)?;
                ensure(
                    planet.controller.is_some_and(|c| c != id),
                    "Choose a planet another player controls.",
                )
            }),
            resolve: play(|state, id, targets, _| {
                let planet = target_planet(state, targets)?;
                let (system, name, owner) = (planet.system, planet.name.clone(), planet.controller);
                let infantry = owner.map_or(0, |o| count_of(planet.units.get(&o), UnitType::Infantry));
                let rolls: Vec<i32> = (0..infantry).map(|_| roll_die(state)).collect();
                let hits = rolls.iter().filter(|&&r| r >= 6).count() as i32;
                let rolled: Vec<String> = rolls.iter().map(|r| r.to_string()).collect();
                let rolled = if rolled.is_empty() { "nothing".to_string() } else { rolled.join(", ") };
                log(state, format!("Plague on {name}: rolled {rolled}."), LogExtra::player(id));
                // With no controller (undefined in the TypeScript) nothing is destroyed.
                if let Some(owner) = owner {
                    destroy_units(state, owner, &Where::planet(system, name), UnitType::Infantry, hits, Some(id))?;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Reactor Meltdown",
        Effect {
            action: true,
            targets: targets(&["planet", "system", "player"]),
            play: play(|state, _id, targets, _| {
                if targets.planet.as_deref().is_some_and(|p| !p.is_empty()) {
                    let planet = target_planet(state, targets)?;
                    ensure(is_non_home_planet(state, &planet.name)?, "Choose a planet outside home systems.")?;
                    ensure(
                        planet.units.values().any(|g| count_of(Some(g), UnitType::Spacedock) > 0),
                        "There is no space dock on that planet.",
                    )
                } else {
                    let system = target_system(state, targets)?;
                    ensure(!is_home_system(system), "Choose a non-home system.")?;
                    ensure(
                        targets.player.is_some_and(|p| count_of(system.space.get(&p), UnitType::Spacedock) > 0),
                        "Choose a player with a space dock in that system.",
                    )
                }
            }),
            resolve: play(|state, id, targets, _| {
                if targets.planet.as_deref().is_some_and(|p| !p.is_empty()) {
                    let planet = target_planet(state, targets)?;
                    let owner = planet
                        .units
                        .iter()
                        .find(|(_, g)| count_of(Some(g), UnitType::Spacedock) > 0)
                        .map(|(&o, _)| o);
                    let place = Where::planet(planet.system, planet.name.clone());
                    // No owner is NaN in the TypeScript: nothing is destroyed.
                    if let Some(owner) = owner {
                        destroy_units(state, owner, &place, UnitType::Spacedock, 1, Some(id))?;
                    }
                } else {
                    destroy_units(
                        state,
                        need(targets.player),
                        &Where::space(need(targets.system)),
                        UnitType::Spacedock,
                        1,
                        Some(id),
                    )?;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Repeal Law",
        Effect {
            action: true,
            targets: targets(&["card"]),
            usable: usable(|state, _, _| !state.laws.is_empty()),
            play: play(|state, _id, targets, _| {
                ensure(
                    state.laws.iter().any(|law| Some(&law.id) == targets.card.as_ref()),
                    "Choose a law in play.",
                )
            }),
            resolve: play(|state, _id, targets, _| {
                discard_law(state, need(targets.card.as_deref()));
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Rise of a Messiah",
        Effect {
            action: true,
            resolve: play(|state, id, _, _| {
                let places: Vec<Where> =
                    controlled_planets(state, id).iter().map(|p| Where::planet(p.system, p.name.clone())).collect();
                for place in places {
                    place_units(state, id, UnitType::Infantry, 1, &place)?;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Signal Jamming",
        Effect {
            action: true,
            targets: targets(&["system", "player"]),
            play: play(|state, id, targets, _| {
                let system = target_system(state, targets)?;
                ensure(!is_home_system(system), "Choose a non-home system.")?;
                let mut near = vec![system.key];
                near.extend(adjacent_systems(state, system.key, None));
                ensure(
                    near.iter().any(|key| has_ships(state.systems[key].space.get(&id))),
                    "Choose a system that contains or is next to 1 of your ships.",
                )?;
                target_player(state, id, targets, true)?;
                Ok(())
            }),
            resolve: play(|state, id, targets, _| {
                let victim = target_player(state, id, targets, true)?;
                let key = need(targets.system);
                if place_command_token(state, victim, key)? {
                    let text =
                        format!("{} placed a command token in {}.", player_name(state, victim), describe_system(state, key)?);
                    log(state, text, LogExtra::default());
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Spy",
        Effect {
            action: true,
            targets: targets(&["player"]),
            play: play(|state, id, targets, _| {
                target_player(state, id, targets, true)?;
                Ok(())
            }),
            resolve: play(|state, id, targets, _| {
                let victim = target_player(state, id, targets, true)?;
                let count = player_of(state, victim)?.action_cards.len();
                if count == 0 {
                    return Ok(());
                }
                let index = (random(state) * count as f64).floor() as usize;
                let victim = player_of_mut(state, victim)?;
                let card = victim.action_cards.remove(index);
                let victim_name = victim.name.clone();
                player_of_mut(state, id)?.action_cards.push(card);
                let text = format!("{victim_name} gave {} a random action card.", player_name(state, id));
                log(state, text, LogExtra::default());
                draw_action_cards(state, id, 0)
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Tactical Bombardment",
        Effect {
            action: true,
            targets: targets(&["system"]),
            play: play(|state, id, targets, _| {
                let system = target_system(state, targets)?;
                ensure(
                    unit_types(system.space.get(&id))
                        .into_iter()
                        .any(|kind| unit_of(state, id, kind).is_some_and(|u| u.bombardment.is_some())),
                    "Choose a system with 1 of your units that has BOMBARDMENT.",
                )
            }),
            resolve: play(|state, id, targets, _| {
                let names = target_system(state, targets)?.planets.clone();
                for name in names {
                    let planet = state.planets.get_mut(&name).expect("planet exists");
                    if planet.controller.is_some_and(|c| c != id) {
                        planet.exhausted = true;
                    }
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Unexpected Action",
        Effect {
            action: true,
            targets: targets(&["system"]),
            play: play(|state, id, targets, _| {
                ensure(target_system(state, targets)?.command_tokens.contains(&id), "You have no command token there.")
            }),
            resolve: play(|state, id, targets, _| {
                let key = target_system(state, targets)?.key;
                system_of_mut(state, key)?.command_tokens.retain(|&t| t != id);
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Unstable Planet",
        Effect {
            action: true,
            targets: targets(&["planet"]),
            play: play(|state, _id, targets, _| {
                let name = &target_planet(state, targets)?.name;
                ensure(planet_traits(state, name).contains(&PlanetTrait::Hazardous), "Choose a hazardous planet.")
            }),
            resolve: play(|state, id, targets, _| {
                let name = target_planet(state, targets)?.name.clone();
                let planet = planet_of_mut(state, &name)?;
                planet.exhausted = true;
                let system = planet.system;
                let owners: Vec<PlayerId> = planet.units.keys().copied().collect();
                let mut remaining = 3;
                for owner in owners {
                    remaining -= destroy_units(
                        state,
                        owner,
                        &Where::planet(system, name.clone()),
                        UnitType::Infantry,
                        remaining,
                        Some(id),
                    )?;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Uprising",
        Effect {
            action: true,
            targets: targets(&["planet"]),
            play: play(|state, id, targets, _| {
                let planet = target_planet(state, targets)?;
                ensure(
                    planet.controller.is_some_and(|c| c != id),
                    "Choose a planet another player controls.",
                )?;
                ensure(is_non_home_planet(state, &planet.name)?, "Choose a planet outside home systems.")?;
                require_ready(state, &planet.name)
            }),
            resolve: play(|state, id, targets, _| {
                let name = target_planet(state, targets)?.name.clone();
                planet_of_mut(state, &name)?.exhausted = true;
                let resources = planet_resources(state, &name);
                gain_trade_goods_from(state, id, resources, "Uprising");
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "War Effort",
        Effect {
            action: true,
            targets: targets(&["system"]),
            usable: usable(|state, id, _| units_available(state, id, UnitType::Cruiser) > 0),
            play: play(|state, id, targets, _| {
                ensure(
                    has_ships(target_system(state, targets)?.space.get(&id)),
                    "Choose a system with 1 or more of your ships.",
                )
            }),
            resolve: play(|state, id, targets, _| {
                let key = target_system(state, targets)?.key;
                place_units(state, id, UnitType::Cruiser, 1, &Where::space(key))?;
                Ok(())
            }),
            ..Default::default()
        },
    );

    // Strategy and status phases
    insert(
        &mut t,
        "Summit",
        Effect {
            windows: windows(&[WindowId::StrategyStart]),
            targets: targets(&["pools"]),
            play: play(|_state, _id, targets, _| ensure(targets.pools.is_some(), "Choose how to split your command tokens.")),
            resolve: play(|state, id, targets, _| {
                let received = set_pools(state, id, need(targets.pools.as_ref()), 2)?;
                let text = format!("{} gained {}.", player_name(state, id), plural(received, "command token"));
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Public Disgrace",
        Effect {
            windows: windows(&[WindowId::AfterPickStrategyCard]),
            usable: usable(|state, id, context| state.last_pick.is_some() && context.player != Some(id)),
            resolve: play(|state, _, _, _| {
                let pick = state.last_pick.clone();
                undo_last_pick(state);
                if let Some(pick) = pick {
                    let text = format!("{} must choose a different strategy card.", player_name(state, pick.player));
                    log(state, text, LogExtra::default());
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Political Stability",
        Effect {
            windows: windows(&[WindowId::ReturnStrategyCards]),
            usable: usable(|state, id, _| !state.players[&id].strategy_cards.is_empty()),
            resolve: play(|state, id, _, _| {
                player_of_mut(state, id)?.keeps_strategy_cards = Some(true);
                Ok(())
            }),
            ..Default::default()
        },
    );

    // Tactical actions
    insert(
        &mut t,
        "Flank Speed",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: usable(|state, id, _| in_movement(state, id)),
            resolve: play(|state, id, _, _| set_tactical_flag(state, "flank", id)),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Lost Star Chart",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: usable(|state, id, _| in_movement(state, id)),
            resolve: play(|state, id, _, _| set_tactical_flag(state, "lostStar", id)),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "In The Silence Of Space",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            targets: targets(&["system"]),
            usable: usable(|state, id, _| in_movement(state, id)),
            play: play(|state, _id, targets, _| {
                target_system(state, targets)?;
                Ok(())
            }),
            resolve: play(|state, id, targets, _| {
                let system = targets.system.map_or_else(|| "undefined".to_string(), |s| s.to_string());
                set_tactical_flag(state, &format!("silence@{system}"), id)
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Upgrade",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: try_usable(|state, id, _| {
                let Some(tactical) = state.tactical.as_ref().filter(|t| t.player == id) else { return Ok(false) };
                Ok(count_of(system_of(state, tactical.system)?.space.get(&id), UnitType::Cruiser) > 0
                    && units_available(state, id, UnitType::Dreadnought) > 0)
            }),
            resolve: play(|state, id, _, _| {
                let key = need(state.tactical.as_ref()).system;
                let space = &mut system_of_mut(state, key)?.space;
                if count_of(space.get(&id), UnitType::Cruiser) == 0 {
                    return Ok(());
                }
                remove_units(space, id, UnitType::Cruiser, 1, true)?;
                add_units(space, id, UnitType::Dreadnought, 1, 0);
                let text = format!("{} upgraded a cruiser to a dreadnought.", player_name(state, id));
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Experimental Battlestation",
        Effect {
            windows: windows(&[WindowId::AfterMove]),
            targets: targets(&["planet", "system"]),
            usable: usable(|state, id, context| {
                context.player != Some(id)
                    && context.system.is_some_and(|key| dock_near(state, id, key).is_some_and(|d| !d.is_empty()))
            }),
            play: play(|state, id, targets, context| {
                let docks = need(dock_near(state, id, need(context.system)));
                ensure(
                    docks.iter().any(|dock| {
                        dock.planet.as_ref() == targets.planet.as_ref()
                            && dock.system == targets.system.unwrap_or(dock.system)
                    }) || docks.len() == 1,
                    "Choose 1 of your space docks in or next to the active system.",
                )
            }),
            resolve: play(|state, id, _targets, context| {
                let active = need(context.player);
                let key = need(context.system);
                if !has_ships(system_of(state, key)?.space.get(&active)) {
                    return Ok(());
                }
                let rolls: Vec<i32> = (0..3).map(|_| roll_die(state)).collect();
                // Antimass Deflectors make it harder to hit.
                let modifier = if state.players[&active].technologies.iter().any(|t| t == "amd") { -1 } else { 0 };
                let hits = rolls.iter().filter(|&&r| r + modifier >= 5).count() as i32;
                let rolled: Vec<String> = rolls.iter().map(|r| r.to_string()).collect();
                log(
                    state,
                    format!("Experimental Battlestation rolled {}: {}.", rolled.join(", "), plural(hits, "hit")),
                    LogExtra {
                        player: Some(id),
                        rolls: Some(vec![CombatRoll {
                            player: id,
                            unit: UnitType::Spacedock,
                            target: 5,
                            dice: rolls,
                            hits,
                            modifier: None,
                        }]),
                        ..Default::default()
                    },
                );
                if hits > 0 {
                    ask(
                        state,
                        vec![NewPrompt::new(
                            active,
                            PromptBody::AssignHits {
                                hits,
                                source: HitSource::SpaceCannonOffense,
                                system: key,
                                planet: None,
                                from: Some(id),
                                non_fighter: None,
                            },
                        )],
                    );
                }
                Ok(())
            }),
            ..Default::default()
        },
    );

    // Planets
    insert(
        &mut t,
        "Infiltrate",
        Effect {
            windows: windows(&[WindowId::AfterGainControl]),
            usable: usable(|state, id, context| {
                context.planet.as_ref().is_some_and(|p| state.planets.get(p).is_some_and(|p| p.controller == Some(id)))
                    && sum_counts(context.units.as_ref()) > 0
            }),
            resolve: play(|state, id, _targets, context| {
                let planet = planet_of(state, name_or_undefined(context.planet.as_deref()))?;
                let (system, name) = (planet.system, planet.name.clone());
                for kind in [UnitType::Pds, UnitType::Spacedock] {
                    let count = context.units.as_ref().and_then(|u| u.get(&kind)).copied().unwrap_or(0);
                    if count > 0 {
                        place_units(state, id, kind, count, &Where::planet(system, name.clone()))?;
                    }
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "Reparations",
        Effect {
            windows: windows(&[WindowId::AfterGainControl]),
            targets: targets(&["planet", "planets"]),
            usable: usable(|state, id, context| {
                context.player == Some(id)
                    && context.planet.as_ref().is_some_and(|p| state.planets.get(p).and_then(|p| p.controller) != Some(id))
            }),
            play: play(|state, id, targets, context| {
                let gainer = state.planets[need(context.planet.as_deref())].controller;
                if targets.planet.as_deref().is_some_and(|p| !p.is_empty()) {
                    let gainer_name = gainer.map_or_else(|| "Player undefined".to_string(), |g| player_name(state, g));
                    ensure(
                        target_planet(state, targets)?.controller == gainer,
                        format!("Choose a planet {gainer_name} controls."),
                    )?;
                }
                for name in targets.planets.iter().flatten() {
                    ensure(planet_of(state, name)?.controller == Some(id), format!("You do not control {name}."))?;
                }
                ensure(targets.planets.as_ref().map_or(0, |p| p.len()) <= 1, "Ready 1 planet.")
            }),
            resolve: play(|state, _id, targets, _| {
                if let Some(planet) = targets.planet.as_deref().filter(|p| !p.is_empty()) {
                    planet_of_mut(state, planet)?.exhausted = true;
                }
                for name in targets.planets.iter().flatten() {
                    planet_of_mut(state, name)?.exhausted = false;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    t
}

/// A space dock: in a system's space area, or on a planet.
struct Dock {
    system: SystemKey,
    planet: Option<String>,
}

/// Space docks of a player in or next to a system; `None` where the
/// TypeScript would throw (a system missing from the state).
fn dock_near(state: &GameState, id: PlayerId, key: SystemKey) -> Option<Vec<Dock>> {
    let mut docks = Vec::new();
    let mut near = vec![key];
    near.extend(adjacent_systems(state, key, None));
    for near in near {
        let system = state.systems.get(&near)?;
        if count_of(system.space.get(&id), UnitType::Spacedock) > 0 {
            docks.push(Dock { system: near, planet: None });
        }
        for planet in &system.planets {
            if count_of(state.planets[planet].units.get(&id), UnitType::Spacedock) > 0 {
                docks.push(Dock { system: near, planet: Some(planet.clone()) });
            }
        }
    }
    Some(docks)
}

// --- Abilities ----------------------------------------------------------------

fn war_sun_systems(state: &GameState, id: PlayerId) -> Vec<&SystemState> {
    state.systems.values().filter(|s| count_of(s.space.get(&id), UnitType::Warsun) > 0).collect()
}

fn flagship_system(state: &GameState, id: PlayerId) -> Option<&SystemState> {
    state.systems.values().find(|s| count_of(s.space.get(&id), UnitType::Flagship) > 0)
}

fn abilities() -> EffectTable {
    let mut t = EffectTable::new();
    // Instinct Training (Xxcha)
    insert(
        &mut t,
        "it",
        Effect {
            windows: windows(&[WindowId::ActionCardPlayed]),
            usable: usable(|state, id, _| ready_tech(state, id, "it") && has_strategy_token(state, id)),
            play: play(|state, id, _, _| {
                exhaust_tech(state, id, "it")?;
                spend_strategy_token(state, id)
            }),
            resolve: play(|state, _id, _targets, context| {
                cancel_pending(state, context.reference);
                Ok(())
            }),
            ..Default::default()
        },
    );

    // Muaat
    insert(
        &mut t,
        "star_forge",
        Effect {
            action: true,
            targets: targets(&["system", "choice"]),
            usable: usable(|state, id, _| has_strategy_token(state, id) && !war_sun_systems(state, id).is_empty()),
            play: play(|state, id, targets, _| {
                ensure(
                    count_of(target_system(state, targets)?.space.get(&id), UnitType::Warsun) > 0,
                    "Choose a system with 1 of your war suns.",
                )?;
                ensure(
                    matches!(targets.choice.as_deref(), Some("fighters" | "destroyer")),
                    "Choose \"fighters\" or \"destroyer\".",
                )?;
                spend_strategy_token(state, id)
            }),
            resolve: play(|state, id, targets, _| {
                let key = target_system(state, targets)?.key;
                if targets.choice.as_deref() == Some("destroyer") {
                    place_units(state, id, UnitType::Destroyer, 1, &Where::space(key))?;
                } else {
                    place_units(state, id, UnitType::Fighter, 2, &Where::space(key))?;
                }
                // Ember Colossus: an infantry with each mech in or next to the system.
                if !unit_is(state, id, UnitType::Mech, &["muaat_mech"]) {
                    return Ok(());
                }
                let mut near = vec![key];
                near.extend(adjacent_systems(state, key, None));
                for near in near {
                    let mechs = count_of(state.systems[&near].space.get(&id), UnitType::Mech);
                    if mechs > 0 {
                        place_units(state, id, UnitType::Infantry, mechs, &Where::space(near))?;
                    }
                    let planets = state.systems[&near].planets.clone();
                    for planet in planets {
                        let mechs = count_of(state.planets[&planet].units.get(&id), UnitType::Mech);
                        if mechs > 0 {
                            place_units(state, id, UnitType::Infantry, mechs, &Where::planet(near, planet))?;
                        }
                    }
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "muaat_flagship",
        Effect {
            action: true,
            usable: usable(|state, id, _| {
                has_strategy_token(state, id)
                    && flagship_system(state, id).is_some()
                    && units_available(state, id, UnitType::Cruiser) > 0
            }),
            play: play(|state, id, _, _| spend_strategy_token(state, id)),
            resolve: play(|state, id, _, _| {
                if let Some(key) = flagship_system(state, id).map(|s| s.key) {
                    place_units(state, id, UnitType::Cruiser, 1, &Where::space(key))?;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );

    // Sol
    insert(
        &mut t,
        "orbital_drop",
        Effect {
            action: true,
            targets: targets(&["planet", "choice", "payment"]),
            usable: usable(|state, id, _| has_strategy_token(state, id)),
            play: play(|state, id, targets, _| {
                own_planet(state, id, targets)?;
                spend_strategy_token(state, id)?;
                // ZS Thunderbolt M2: 3 resources for a mech as well.
                if targets.choice.as_deref() == Some("mech") {
                    ensure(unit_is(state, id, UnitType::Mech, &["sol_mech"]), "You cannot deploy a mech this way.")?;
                    pay(state, id, targets.payment.as_ref(), Currency::Resources, 3, None)?;
                }
                Ok(())
            }),
            resolve: play(|state, id, targets, _| {
                let planet = own_planet(state, id, targets)?;
                let place = Where::planet(planet.system, planet.name.clone());
                place_units(state, id, UnitType::Infantry, 2, &place)?;
                if targets.choice.as_deref() == Some("mech") {
                    place_units(state, id, UnitType::Mech, 1, &place)?;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );

    // Yssaril
    insert(
        &mut t,
        "stall_tactics",
        Effect {
            action: true,
            targets: targets(&["card", "planet"]),
            usable: usable(|state, id, _| !state.players[&id].action_cards.is_empty()),
            play: play(|state, id, targets, _| {
                let card = targets.card.clone().unwrap_or_default();
                let index = player_of(state, id)?.action_cards.iter().position(|c| *c == card);
                ensure(index.is_some(), "Choose an action card from your hand.")?;
                if targets.planet.as_deref().is_some_and(|p| !p.is_empty()) {
                    own_planet(state, id, targets)?;
                    ensure(
                        unit_is(state, id, UnitType::Mech, &["yssaril_mech"]),
                        "You cannot deploy a mech this way.",
                    )?;
                }
                player_of_mut(state, id)?.action_cards.remove(need(index));
                state.decks.action_cards.discard.push(need(targets.card.clone()));
                // Reverse Engineer
                open_window(
                    state,
                    WindowId::AfterActionCardDiscarded,
                    WindowContext { player: Some(id), card: targets.card.clone(), ..Default::default() },
                    None,
                    None,
                );
                Ok(())
            }),
            resolve: play(|state, id, targets, _| {
                // Blackshade Infiltrator
                if !targets.planet.as_deref().is_some_and(|p| !p.is_empty()) {
                    return Ok(());
                }
                let planet = own_planet(state, id, targets)?;
                let place = Where::planet(planet.system, planet.name.clone());
                place_units(state, id, UnitType::Mech, 1, &place)?;
                Ok(())
            }),
            ..Default::default()
        },
    );

    // Arborec
    insert(
        &mut t,
        "mitosis",
        Effect {
            windows: windows(&[WindowId::StatusStart]),
            targets: targets(&["planet", "choice"]),
            usable: usable(|state, id, _| !controlled_planets(state, id).is_empty()),
            play: play(|state, id, targets, _| {
                if targets.choice.as_deref() != Some("mech") {
                    own_planet(state, id, targets)?;
                    return Ok(());
                }
                // Letani Behemoth: replace 1 infantry with a mech instead.
                let planet = target_planet(state, targets)?;
                ensure(unit_is(state, id, UnitType::Mech, &["arborec_mech"]), "You cannot deploy a mech this way.")?;
                ensure(
                    count_of(planet.units.get(&id), UnitType::Infantry) > 0,
                    format!("You have no infantry on {}.", planet.name),
                )?;
                ensure(units_available(state, id, UnitType::Mech) > 0, "You have no mechs in your reinforcements.")
            }),
            resolve: play(|state, id, targets, _| {
                if targets.choice.as_deref() == Some("mech") {
                    let planet = target_planet(state, targets)?;
                    let (system, name) = (planet.system, planet.name.clone());
                    remove_units(&mut planet_of_mut(state, &name)?.units, id, UnitType::Infantry, 1, true)?;
                    let place = Where::planet(system, name);
                    place_units(state, id, UnitType::Mech, 1, &place)?;
                    return Ok(());
                }
                let planet = own_planet(state, id, targets)?;
                let place = Where::planet(planet.system, planet.name.clone());
                place_units(state, id, UnitType::Infantry, 1, &place)?;
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "arborec_flagship",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            targets: targets(&["production", "payment"]),
            usable: try_usable(|state, id, _| {
                let Some(tactical) = state.tactical.as_ref().filter(|t| t.player == id) else { return Ok(false) };
                Ok(count_of(system_of(state, tactical.system)?.space.get(&id), UnitType::Flagship) > 0)
            }),
            resolve: play(|state, id, targets, _| {
                let key = need(state.tactical.as_ref()).system;
                produce_within(state, id, key, targets, WithinOptions { limit: 5, max_cost: None })
            }),
            ..Default::default()
        },
    );

    // Naalu
    insert(
        &mut t,
        "foresight",
        Effect {
            windows: windows(&[WindowId::AfterMove]),
            targets: targets(&["system"]),
            usable: try_usable(|state, id, context| {
                Ok(context.player != Some(id)
                    && match context.system {
                        None => false,
                        Some(key) => {
                            has_strategy_token(state, id) && has_ships(system_of(state, key)?.space.get(&id))
                        }
                    })
            }),
            play: play(|state, id, targets, context| {
                let system = target_system(state, targets)?;
                ensure(
                    adjacent_systems(state, key_or_undefined(context.system), None).contains(&system.key),
                    "Choose a system next to the active system.",
                )?;
                ensure(other_ship_owners(system, id).is_empty(), "That system contains other players' ships.")?;
                spend_strategy_token(state, id)
            }),
            resolve: play(|state, id, targets, context| {
                let from = system_of(state, key_or_undefined(context.system))?.key;
                let to = target_system(state, targets)?.key;
                let to_system = system_of_mut(state, to)?;
                if !to_system.command_tokens.contains(&id) {
                    to_system.command_tokens.push(id);
                }
                let types = unit_types(system_of(state, from)?.space.get(&id));
                for kind in types {
                    let stack = &state.systems[&from].space[&id][&kind];
                    let (count, damaged) = (stack.count, stack.damaged);
                    add_units(&mut system_of_mut(state, to)?.space, id, kind, count, damaged);
                }
                system_of_mut(state, from)?.space.remove(&id);
                remove_excess_ships(state, to, id)?;
                let text = format!("Foresight: {} withdrew to {}.", player_name(state, id), describe_system(state, to)?);
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );

    // Xxcha
    insert(
        &mut t,
        "peace_accords",
        Effect {
            windows: windows(&[WindowId::AfterStrategicAction]),
            targets: targets(&["planet"]),
            usable: usable(|state, id, context| {
                context.player == Some(id)
                    && context.card.as_deref() == Some("diplomacy")
                    && !peace_accords_planets(state, id).is_empty()
            }),
            play: play(|state, id, targets, _| {
                let name = &target_planet(state, targets)?.name;
                ensure(
                    peace_accords_planets(state, id).contains(name),
                    "Choose a planet with no units, other than Mecatol Rex, next to a planet you control.",
                )
            }),
            resolve: play(|state, id, targets, _| {
                let name = target_planet(state, targets)?.name.clone();
                gain_control(state, id, &name, GainControlOptions::default())
            }),
            ..Default::default()
        },
    );

    // Mentak
    insert(
        &mut t,
        "pillage",
        Effect {
            windows: windows(&[WindowId::AfterGainTradeGoods]),
            targets: targets(&["choice"]),
            usable: usable(|state, id, context| {
                let Some(victim) = context.player.filter(|&v| v != id) else { return false };
                let Some(target) = state.players.get(&victim) else { return false };
                target.trade_goods >= 3
                    && are_neighbors(state, id, victim)
                    && !target.promissory_notes_in_play.iter().any(|n| n.id == "pop" && n.owner == id)
            }),
            play: play(|_state, _id, targets, _| {
                ensure(
                    matches!(targets.choice.as_deref(), None | Some("tradeGood" | "commodity")),
                    "Choose \"tradeGood\" or \"commodity\".",
                )
            }),
            resolve: play(|state, id, targets, context| {
                let victim = player_mut(state, context.player)?;
                let take_commodity = targets.choice.as_deref() == Some("commodity") && victim.commodities > 0;
                if take_commodity {
                    victim.commodities -= 1;
                } else if victim.trade_goods > 0 {
                    victim.trade_goods -= 1;
                } else {
                    return Ok(());
                }
                let victim_name = victim.name.clone();
                // A commodity taken this way becomes a trade good.
                player_of_mut(state, id)?.trade_goods += 1;
                let text = format!(
                    "Pillage: {} took 1 {} from {victim_name}.",
                    player_name(state, id),
                    if take_commodity { "commodity" } else { "trade good" }
                );
                log(state, text, LogExtra::player(id));
                open_window(
                    state,
                    WindowId::AfterPillage,
                    WindowContext { player: context.player, ..Default::default() },
                    None,
                    None,
                );
                Ok(())
            }),
            ..Default::default()
        },
    );

    // Technologies
    insert(
        &mut t,
        "x89_base",
        Effect {
            action: true,
            targets: targets(&["planet"]),
            usable: usable(|state, id, _| ready_tech(state, id, "x89_base")),
            play: play(|state, id, targets, _| {
                let planet = target_planet(state, targets)?;
                let system = system_of(state, planet.system)?;
                ensure(
                    unit_types(system.space.get(&id))
                        .into_iter()
                        .any(|kind| is_ship(kind) && unit_of(state, id, kind).is_some_and(|u| u.bombardment.is_some())),
                    "Choose a planet in a system with your ships that have BOMBARDMENT.",
                )?;
                exhaust_tech(state, id, "x89_base")
            }),
            resolve: play(|state, id, targets, _| destroy_all_on(state, id, targets, UnitType::Infantry)),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "td",
        Effect {
            windows: windows(&[WindowId::TurnStart]),
            targets: targets(&["transfers"]),
            usable: usable(|state, id, context| context.player == Some(id) && ready_tech(state, id, "td")),
            play: play(|state, id, _, _| exhaust_tech(state, id, "td")),
            resolve: play(|state, id, targets, _| {
                transfer_ground_forces(state, id, targets, TransferOptions { limit: 4, ..Default::default() })
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "ie",
        Effect {
            windows: windows(&[WindowId::AfterGainControl]),
            targets: targets(&["production", "payment"]),
            usable: usable(|state, id, context| {
                context.planet.as_ref().is_some_and(|p| state.planets.get(p).is_some_and(|p| p.controller == Some(id)))
            }),
            resolve: play(|state, id, targets, context| {
                let planet = planet_of(state, name_or_undefined(context.planet.as_deref()))?;
                let (system, name) = (planet.system, planet.name.clone());
                for order in targets.production.iter().flatten() {
                    ensure(
                        order.planet.as_deref().is_none_or(|p| p.is_empty() || p == name),
                        format!("Integrated Economy produces on {name}."),
                    )?;
                }
                let max_cost = planet_resources(state, &name);
                produce_within(state, id, system, targets, WithinOptions { limit: INFINITY, max_cost: Some(max_cost) })
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "cm",
        Effect {
            windows: windows(&[WindowId::TurnStart]),
            targets: targets(&["system", "production", "payment"]),
            usable: usable(|_state, id, context| context.player == Some(id)),
            play: play(|state, id, targets, _| {
                let key = target_system(state, targets)?.key;
                ensure(
                    production_capacity(state, key, id, CapacityOptions::default())? > 0,
                    "Choose a system with 1 of your units that has PRODUCTION.",
                )?;
                ensure(
                    targets.production.iter().flatten().map(|o| o.count).sum::<i32>() <= 1,
                    "Chaos Mapping produces 1 unit.",
                )
            }),
            resolve: play(|state, id, targets, _| {
                produce_within(state, id, need(targets.system), targets, WithinOptions { limit: 1, max_cost: None })
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "qdn",
        Effect {
            windows: windows(&[WindowId::StrategyEnd]),
            targets: targets(&["player", "card", "choice"]),
            usable: usable(|state, id, _| {
                has_strategy_token(state, id)
                    && state.players[&id].trade_goods >= 3
                    && !state.players[&id].strategy_cards.is_empty()
            }),
            play: play(|state, id, targets, _| {
                let other_id = target_player(state, id, targets, true)?;
                let other = player_of(state, other_id)?;
                ensure(
                    state.players[&id].strategy_cards.iter().any(|c| Some(&c.id) == targets.card.as_ref()),
                    "Choose 1 of your strategy cards to give.",
                )?;
                ensure(
                    other.strategy_cards.iter().any(|c| Some(&c.id) == targets.choice.as_ref()),
                    format!("Choose 1 of {}'s strategy cards to take.", other.name),
                )?;
                spend_strategy_token(state, id)?;
                player_of_mut(state, id)?.trade_goods -= 3;
                player_of_mut(state, other_id)?.trade_goods += 3;
                Ok(())
            }),
            resolve: play(|state, id, targets, _| {
                let other_id = need(targets.player);
                player_of(state, id)?;
                player_of(state, other_id)?;
                let mine_at = state.players[&id].strategy_cards.iter().position(|c| Some(&c.id) == targets.card.as_ref());
                let theirs_at =
                    state.players[&other_id].strategy_cards.iter().position(|c| Some(&c.id) == targets.choice.as_ref());
                let (mine_at, theirs_at) = (need(mine_at), need(theirs_at));
                let mine = state.players[&id].strategy_cards[mine_at].clone();
                let theirs = state.players[&other_id].strategy_cards[theirs_at].clone();
                state.players.get_mut(&id).expect("player exists").strategy_cards[mine_at] = theirs;
                state.players.get_mut(&other_id).expect("player exists").strategy_cards[theirs_at] = mine;
                let text =
                    format!("{} swapped strategy cards with {}.", state.players[&id].name, state.players[&other_id].name);
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "scc",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: try_usable(|state, id, _| {
                let Some(tactical) = state.tactical.as_ref() else { return Ok(false) };
                Ok(tactical.player == id
                    && tactical.step == TacticalStep::Movement
                    && ready_tech(state, id, "scc")
                    && units_in(state, id, tactical.system)? > 0)
            }),
            play: play(|state, id, _, _| exhaust_tech(state, id, "scc")),
            resolve: play(|state, id, _, _| set_tactical_flag(state, "scc", id)),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "lgf",
        Effect {
            action: true,
            usable: usable(|state, id, _| {
                ready_tech(state, id, "lgf") && state.planets.get(MECATOL_REX).is_some_and(|p| p.controller == Some(id))
            }),
            play: play(|state, id, _, _| exhaust_tech(state, id, "lgf")),
            resolve: play(|state, id, _, _| {
                let system = state.planets[MECATOL_REX].system;
                place_units(state, id, UnitType::Infantry, 1, &Where::planet(system, MECATOL_REX))?;
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "mi",
        Effect {
            action: true,
            targets: targets(&["player", "card"]),
            usable: usable(|state, id, _| ready_tech(state, id, "mi")),
            play: play(|state, id, targets, _| {
                target_player(state, id, targets, true)?;
                exhaust_tech(state, id, "mi")
            }),
            resolve: play(|state, id, targets, _| take_card(state, id, need(targets.player), targets.card.as_deref())),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "bio",
        Effect {
            windows: windows(&[WindowId::StatusEnd]),
            targets: targets(&["transfers"]),
            usable: usable(|state, id, _| has_tech(state, id, &["bio"])),
            resolve: play(|state, id, targets, _| {
                transfer_ground_forces(
                    state,
                    id,
                    targets,
                    TransferOptions { limit: INFINITY, near: true, infantry_only: true, from_planets: true },
                )
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "pm",
        Effect {
            action: true,
            targets: targets(&["player"]),
            usable: usable(|state, id, _| ready_tech(state, id, "pm") && has_strategy_token(state, id)),
            play: play(|state, id, targets, _| {
                target_player(state, id, targets, true)?;
                exhaust_tech(state, id, "pm")?;
                spend_strategy_token(state, id)
            }),
            resolve: play(|state, id, targets, _| {
                gain_trade_goods_from(state, id, 4, "Production Biomes");
                gain_trade_goods_from(state, need(targets.player), 2, "Production Biomes");
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "wg",
        Effect {
            action: true,
            targets: targets(&["system", "choice"]),
            usable: usable(|state, id, _| ready_tech(state, id, "wg")),
            play: play(|state, id, targets, _| {
                exhaust_tech(state, id, "wg")?;
                target_system(state, targets)?;
                Ok(())
            }),
            resolve: play(|state, id, targets, _| place_creuss_token(state, id, targets)),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "nf",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: try_usable(|state, id, context| {
                if !context.player.is_some_and(|p| p != id) {
                    return Ok(false);
                }
                let Some(key) = context.system else { return Ok(false) };
                Ok(has_ships(system_of(state, key)?.space.get(&id))
                    && ready_tech(state, id, "nf")
                    && has_strategy_token(state, id))
            }),
            play: play(|state, id, _, _| {
                exhaust_tech(state, id, "nf")?;
                spend_strategy_token(state, id)
            }),
            resolve: play(|state, id, _targets, context| {
                let player = need(context.player);
                let text = format!("Nullification Field: {}'s turn ends.", player_name(state, player));
                log(state, text, LogExtra::player(id));
                close_windows(state, &[WindowId::AfterActivate]);
                state.tactical = None;
                end_turn_now(state, player)
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "htp",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            targets: targets(&["planet"]),
            usable: usable(|state, id, _| tactical_is(state, id) && ready_tech(state, id, "htp")),
            play: play(|state, id, targets, _| {
                own_planet(state, id, targets)?;
                exhaust_tech(state, id, "htp")
            }),
            resolve: play(|state, id, targets, _| {
                let planet = targets.planet.clone().unwrap_or_else(|| "undefined".to_string());
                set_tactical_flag(state, &format!("htp@{planet}"), id)
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "yso",
        Effect {
            windows: windows(&[WindowId::AfterProduce]),
            targets: targets(&["planet", "system", "amount"]),
            usable: usable(|state, id, context| context.player == Some(id) && has_tech(state, id, &["yso"])),
            play: play(|state, id, targets, _| {
                if targets.planet.as_deref().is_some_and(|p| !p.is_empty()) {
                    own_planet(state, id, targets)?;
                    Ok(())
                } else {
                    ensure(
                        has_ships(target_system(state, targets)?.space.get(&id)),
                        "Choose a planet you control or a space area with your ships.",
                    )
                }
            }),
            resolve: play(|state, id, targets, _| {
                let count = 0.max(2.min(targets.amount.unwrap_or(2)));
                if targets.planet.as_deref().is_some_and(|p| !p.is_empty()) {
                    let planet = own_planet(state, id, targets)?;
                    let place = Where::planet(planet.system, planet.name.clone());
                    place_units(state, id, UnitType::Infantry, count, &place)?;
                } else {
                    place_units(state, id, UnitType::Infantry, count, &Where::space(need(targets.system)))?;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    t
}

fn peace_accords_planets(state: &GameState, id: PlayerId) -> Vec<String> {
    let mine: HashSet<SystemKey> = controlled_planets(state, id).iter().map(|p| p.system).collect();
    state
        .planets
        .values()
        .filter(|p| {
            p.name != MECATOL_REX
                && p.controller != Some(id)
                && p.units.values().all(|g| total_units(Some(g), any_unit) == 0)
                && state.systems.get(&p.system).is_some_and(|s| s.on_board)
                && std::iter::once(p.system)
                    .chain(adjacent_systems(state, p.system, None))
                    .any(|key| mine.contains(&key))
        })
        .map(|p| p.name.clone())
        .collect()
}

/// Moves a card from another player's hand: the one named, or a random one.
fn take_card(state: &mut GameState, id: PlayerId, from: PlayerId, card: Option<&str>) -> Result<()> {
    let victim = player_of(state, from)?;
    if victim.action_cards.is_empty() {
        return Ok(());
    }
    let named = card.filter(|c| !c.is_empty()).and_then(|c| victim.action_cards.iter().position(|held| held == c));
    let index = match named {
        Some(index) => index,
        None => {
            let len = victim.action_cards.len();
            (random(state) * len as f64).floor() as usize
        }
    };
    let victim = player_of_mut(state, from)?;
    let taken = victim.action_cards.remove(index);
    let victim_name = victim.name.clone();
    player_of_mut(state, id)?.action_cards.push(taken);
    let text = format!("{} took an action card from {victim_name}.", player_name(state, id));
    log(state, text, LogExtra::player(id));
    draw_action_cards(state, id, 0)
}

// --- Promissory notes -----------------------------------------------------------

/// Whether the context's player is another player whose note this is.
fn note_of_other(id: PlayerId, context: &WindowContext) -> bool {
    context.player.is_some_and(|p| p != id) && context.note_owner == context.player
}

/// The note's owner is "the <color> player" in its text.
fn notes() -> EffectTable {
    let mut t = EffectTable::new();
    insert(
        &mut t,
        "cf",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: try_usable(|state, id, context| {
                if !context.player.is_some_and(|p| p != id) {
                    return Ok(false);
                }
                let Some(key) = context.system else { return Ok(false) };
                Ok(units_in(state, id, key)? > 0 && context.note_owner == context.player)
            }),
            resolve: play(|state, _id, _targets, context| match context.player {
                Some(player) => set_tactical_flag(state, "ceasefire", player),
                None => {
                    let Some(tactical) = state.tactical.as_mut() else {
                        return crate::engine::helpers::fail("No tactical action is in progress.");
                    };
                    tactical.flags.get_or_insert_with(Vec::new).push("ceasefire:undefined".to_string());
                    Ok(())
                }
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "ta",
        Effect {
            windows: windows(&[WindowId::AfterReplenish]),
            usable: usable(|_state, id, context| note_of_other(id, context)),
            resolve: play(|state, id, _targets, context| {
                let owner = player_mut(state, context.player)?;
                let amount = owner.commodities;
                owner.commodities = 0;
                let source = format!("Trade Agreement with {}", owner.name);
                gain_trade_goods_from(state, id, amount, &source);
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "fires",
        Effect {
            action: true,
            resolve: play(|state, id, _targets, context| {
                if let Some(owner) = context.note_owner {
                    if state.players[&owner].pools.fleet > 0 {
                        state.players.get_mut(&owner).expect("owner exists").pools.fleet -= 1;
                        enforce_fleet_supply(state, owner)?;
                    }
                }
                let player = player_of_mut(state, id)?;
                if !player.technologies.iter().any(|t| t == "ws") {
                    player.technologies.push("ws".to_string());
                    let text = format!("{} gained {}.", player.name, technologies_by_id()["ws"].name);
                    log(state, text, LogExtra::player(id));
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(&mut t, "convoys", Effect { action: true, resolve: play(|_, _, _, _| Ok(())), ..Default::default() });
    insert(&mut t, "pop", Effect { action: true, resolve: play(|_, _, _, _| Ok(())), ..Default::default() });
    insert(
        &mut t,
        "ms",
        Effect {
            windows: windows(&[WindowId::TurnStart]),
            targets: targets(&["planet"]),
            usable: usable(|_state, id, context| note_of_other(id, context)),
            play: play(|state, id, targets, _| {
                if targets.planet.as_deref().is_some_and(|p| !p.is_empty()) {
                    own_planet(state, id, targets)?;
                }
                Ok(())
            }),
            resolve: play(|state, id, targets, context| {
                let sol = player_mut(state, context.player)?;
                if sol.pools.strategy > 0 {
                    sol.pools.strategy -= 1;
                }
                if targets.planet.as_deref().is_some_and(|p| !p.is_empty()) {
                    let planet = own_planet(state, id, targets)?;
                    let place = Where::planet(planet.system, planet.name.clone());
                    place_units(state, id, UnitType::Infantry, 2, &place)?;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "iff",
        Effect {
            windows: windows(&[WindowId::TurnStart]),
            targets: targets(&["system", "choice"]),
            usable: usable(|_state, id, context| context.player == Some(id)),
            play: play(|state, _id, targets, _| {
                target_system(state, targets)?;
                Ok(())
            }),
            resolve: play(|state, id, targets, _| place_creuss_token(state, id, targets)),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "ce",
        Effect {
            windows: windows(&[WindowId::GainStatusTokens]),
            usable: usable(|state, id, _| {
                state.prompts.iter().any(|p| matches!(p.body, PromptBody::Redistribute { .. }) && p.player == id)
            }),
            resolve: play(|state, id, _, _| {
                let prompt = state
                    .prompts
                    .iter_mut()
                    .find(|p| matches!(p.body, PromptBody::Redistribute { .. }) && p.player == id);
                if let Some(prompt) = prompt {
                    if let PromptBody::Redistribute { gained } = &mut prompt.body {
                        *gained += 1;
                    }
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "gift",
        Effect {
            windows: windows(&[WindowId::StrategyEnd]),
            usable: usable(|state, id, _| state.zero_token.is_none() && !state.players[&id].strategy_cards.is_empty()),
            resolve: play(|state, id, _, _| {
                state.zero_token = Some(id);
                let naalu = state.seating.iter().copied().find(|p| state.players[p].faction == FactionId::Naalu);
                if let Some(naalu) = naalu {
                    mark_used(state, naalu, "telepathic")?;
                }
                let text = format!("{} placed the Naalu \"0\" token on their strategy card.", player_name(state, id));
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "ra",
        Effect {
            windows: windows(&[WindowId::AfterResearch]),
            usable: usable(|state, id, context| {
                context.player.is_some_and(|p| p != id)
                    && context.card.as_ref().is_some_and(|card| {
                        technologies_by_id().get(card).is_none_or(|t| t.faction.is_none())
                            && !state.players[&id].technologies.contains(card)
                    })
                    && context.note_owner == context.player
            }),
            resolve: play(|state, id, _targets, context| {
                let card = need(context.card.clone());
                let player = player_of_mut(state, id)?;
                if player.technologies.contains(&card) {
                    return Ok(());
                }
                player.technologies.push(card.clone());
                let text = format!("{} gained {}.", player.name, technologies_by_id()[&card].name);
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "acq",
        Effect {
            windows: windows(&[WindowId::AfterStrategicAction]),
            usable: usable(|state, id, context| {
                note_of_other(id, context)
                    && state.prompts.iter().any(|p| matches!(p.body, PromptBody::Secondary { .. }) && p.player == id)
            }),
            resolve: play(|state, id, _, _| {
                for prompt in state.prompts.iter_mut() {
                    if prompt.player == id {
                        if let PromptBody::Secondary { free, .. } = &mut prompt.body {
                            *free = Some(true);
                        }
                    }
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "spynet",
        Effect {
            windows: windows(&[WindowId::TurnStart]),
            targets: targets(&["card"]),
            usable: usable(|_state, id, context| context.player == Some(id)),
            resolve: play(|state, id, targets, context| {
                if let Some(owner) = context.note_owner {
                    take_card(state, id, owner, targets.card.as_deref())?;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    insert(
        &mut t,
        "stymie",
        Effect {
            windows: windows(&[WindowId::AfterMove]),
            targets: targets(&["system"]),
            usable: try_usable(|state, id, context| {
                let Some(player) = context.player.filter(|&p| p != id) else { return Ok(false) };
                let Some(key) = context.system else { return Ok(false) };
                Ok(units_in(state, id, key)? > 0 && tokens_in_reinforcements(state, player) > 0)
            }),
            play: play(|state, _id, targets, _| {
                ensure(!is_home_system(target_system(state, targets)?), "Choose a non-home system.")
            }),
            resolve: play(|state, _id, targets, context| {
                let player = need(context.player);
                let key = need(targets.system);
                if place_command_token(state, player, key)? {
                    let text =
                        format!("{} placed a command token in {}.", player_name(state, player), describe_system(state, key)?);
                    log(state, text, LogExtra::default());
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    t
}

/// `GENERAL_EFFECTS`.
pub fn general_effects() -> EffectArea {
    EffectArea { action_cards: action_cards(), abilities: abilities(), notes: notes(), ..Default::default() }
}
