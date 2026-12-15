//! Port of app/game/engine/tactical.ts: activation, movement, space cannon,
//! space combat, bombardment, invasion and production.
//!
//! The TypeScript holds references to `state.tactical`, its combats and
//! systems while it changes the state; here they are looked up again by key
//! each time, which reaches the same objects.
use std::collections::{BTreeMap, HashSet};

use indexmap::IndexMap;

use crate::actions::{BombardTarget, CargoPickup, Landing, ProductionOrder, ShipMove};
use crate::data::{is_ground_force, is_ship, unit_name, unit_type_str, Anomaly, PlanetTrait};
use crate::engine::board::{
    adjacent_systems, anomalies_of, capacity_in, find_route, fleet_problem, free_riders, has_anomaly,
    is_demilitarized, is_legendary, move_rules_for, non_fighter_ships, other_ship_owners, physically_adjacent,
    planet_traits, retreat_options, rift_rolls, route_problem, system_of, system_of_mut, wormholes_in, MoveGroup,
    MoveRules, MECATOL_REX, WORMHOLE_NEXUS_ID,
};
use crate::engine::combat::{
    can_sustain, combat_flag, naalu_fighters_land, plasma_scoring, remove_excess_cargo, remove_excess_ships,
    reroll_misses, roll_ability, roll_hits, roll_unit_ability, set_combat_flag, shooters_in, Ability, CombatEffects,
    RollOptions, Shooter, Shooters,
};
use crate::engine::control::{
    activate_nexus, check_elimination, check_victory, explore_frontier, gain_control, victory_points,
    GainControlOptions,
};
use crate::engine::economy::{pay, produce, production_capacity, production_options, CapacityOptions, Currency, ProduceOptions};
use crate::engine::effects::helpers::{achieve, destroy_units, exhaust_tech};
use crate::engine::events::{after_action, after_activating, after_moving, gain_trade_goods_from};
use crate::engine::helpers::{
    add_units, any_unit, ask, clockwise_from, count_of, ensure, entries, fail, galvanize, has_ground_forces,
    has_ships, has_tech, log, moves_as_ship, player_name, player_of, players_with, plural, remove_units, roll_die,
    sum_counts, tokens_in_reinforcements, total_units, unit_of, unit_types, units_available, LogExtra, NewPrompt,
};
use crate::engine::leaders::{has_commander, unlock_commander};
use crate::engine::phases::{break_duress, end_turn_now};
use crate::engine::reactions::{close_windows, open_window, owns_ability};
use crate::engine::units::{has_ground_forces_for, holds_unit, is_ground_force_for, unit_is};
use crate::engine::Result;
use crate::state::{
    CombatRoll, CombatStage, FactionId, GameState, GroundCombat, HitSource, IonStormSide, Payment, Phase, PlayerId,
    PromptBody, Retreat, SpaceCombat, SystemKey, TacticalAction, TacticalStep, TransferOrigin, UnitCounts, UnitGroup,
    UnitStack, UnitType, WindowContext, WindowId, Wormhole,
};

const CUSTODIANS_COST: i32 = 6;

/// `state.tactical!`.
fn tac(state: &GameState) -> &TacticalAction {
    state.tactical.as_ref().expect("a tactical action is in progress")
}

fn tac_mut(state: &mut GameState) -> &mut TacticalAction {
    state.tactical.as_mut().expect("a tactical action is in progress")
}

/// `tactical.spaceCombat!`.
fn space_combat(state: &GameState) -> &SpaceCombat {
    tac(state).space_combat.as_ref().expect("a space combat is in progress")
}

fn space_combat_mut(state: &mut GameState) -> &mut SpaceCombat {
    tac_mut(state).space_combat.as_mut().expect("a space combat is in progress")
}

fn ground_combat_mut(state: &mut GameState) -> &mut GroundCombat {
    tac_mut(state).ground_combat.as_mut().expect("a ground combat is in progress")
}

/// `systemOf(state, key).space[id]`, for a system known to exist.
fn space_of(state: &GameState, key: SystemKey, id: PlayerId) -> Option<&UnitGroup> {
    state.systems[&key].space.get(&id)
}

/// `state.planets[planet].units[id]`.
fn planet_group<'a>(state: &'a GameState, planet: &str, id: PlayerId) -> Option<&'a UnitGroup> {
    state.planets[planet].units.get(&id)
}

/// An `assignHits` prompt (`HitsPrompt`).
#[allow(clippy::too_many_arguments)]
fn hits_prompt(
    player: PlayerId,
    hits: i32,
    source: HitSource,
    system: SystemKey,
    planet: Option<String>,
    from: PlayerId,
    non_fighter: Option<i32>,
) -> NewPrompt {
    NewPrompt::new(
        player,
        PromptBody::AssignHits { hits, source, system, planet, from: Some(from), non_fighter },
    )
}

/// Every unit type, to read the type back from a flag string.
const UNIT_TYPES: [UnitType; 11] = [
    UnitType::Carrier,
    UnitType::Cruiser,
    UnitType::Destroyer,
    UnitType::Dreadnought,
    UnitType::Fighter,
    UnitType::Flagship,
    UnitType::Infantry,
    UnitType::Mech,
    UnitType::Pds,
    UnitType::Spacedock,
    UnitType::Warsun,
];

fn parse_unit_type(text: &str) -> Option<UnitType> {
    UNIT_TYPES.iter().copied().find(|&t| unit_type_str(t) == text)
}

pub fn tactical_of(state: &GameState, id: PlayerId) -> Result<&TacticalAction> {
    let Some(tactical) = state.tactical.as_ref() else {
        return fail("No tactical action is in progress.");
    };
    ensure(tactical.player == id, "This is not your tactical action.")?;
    Ok(tactical)
}

// --- Activation -------------------------------------------------------------

/// Bonus move for ships leaving a system: Flank Speed, and Slipstream from
/// the Creuss home system or a system with an alpha or beta wormhole.
pub fn move_bonus(state: &GameState, id: PlayerId, from: SystemKey) -> Result<i32> {
    let mut bonus = if tactical_flagged(state, "flank", id) { 1 } else { 0 };
    // Aetherstream
    if tactical_flagged(state, "aetherstream", id) {
        bonus += 1;
    }
    if owns_ability(state, id, "slipstream") {
        let origin = system_of(state, from)?;
        if origin.key == state.players[&id].home
            || wormholes_in(state, origin, Some(id)).iter().any(|w| *w == Wormhole::Alpha || *w == Wormhole::Beta)
        {
            bonus += 1;
        }
    }
    Ok(bonus)
}

/// `activateSystem`'s options.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActivateOptions {
    pub free: bool,
    pub influence: Option<Payment>,
}

pub fn activate_system(state: &mut GameState, id: PlayerId, key: SystemKey, options: ActivateOptions) -> Result<()> {
    player_of(state, id)?;
    let Some(system) = state.systems.get(&key) else {
        return fail("That system is not on the board.");
    };
    // Artemiris: activating the Keleres flagship's system costs 2 influence.
    let artemiris = system.space.keys().any(|&other| {
        other != id && holds_unit(state, other, system.space.get(&other), UnitType::Flagship, &["keleres_flagship"])
    });
    if artemiris {
        pay(state, id, options.influence.as_ref(), Currency::Influence, 2, None)?;
    }
    let system = &state.systems[&key];
    // Chaos Mapping keeps others out of asteroid fields holding Saar ships.
    ensure(
        !has_anomaly(system, Anomaly::AsteroidField)
            || !players_with(&system.space, |g| has_ships(Some(g)))
                .iter()
                .any(|&other| other != id && has_tech(state, other, &["cm"])),
        "Chaos Mapping: you cannot activate that asteroid field.",
    )?;
    // Il Na Viroset: activating a system with their own token returns both and ends the turn.
    if !options.free && system.command_tokens.contains(&id) && has_commander(state, id, "mahactcommander") {
        ensure(state.players[&id].pools.tactic > 0, "Your tactic pool is empty.")?;
        state.players.get_mut(&id).unwrap().pools.tactic -= 1;
        state.systems.get_mut(&key).unwrap().command_tokens.retain(|&t| t != id);
        let text = format!(
            "{} returned their command tokens from {} and ended their turn.",
            state.players[&id].name,
            describe_system(state, key)?
        );
        log(state, text, LogExtra::player(id));
        end_turn_now(state, id)?;
        return Ok(());
    }
    if !options.free {
        ensure(!system.command_tokens.contains(&id), "You already have a command token in that system.")?;
        ensure(state.players[&id].pools.tactic > 0, "Your tactic pool is empty.")?;
        state.players.get_mut(&id).unwrap().pools.tactic -= 1;
        state.systems.get_mut(&key).unwrap().command_tokens.push(id);
    }

    break_duress(state, id, false);
    let notes_from = state.players[&id].promissory_notes_in_play.iter().map(|note| note.owner).collect();
    state.tactical = Some(TacticalAction {
        player: id,
        system: key,
        step: TacticalStep::Movement,
        space_combat: None,
        ground_combat: None,
        invaded: Vec::new(),
        resolved: Vec::new(),
        bombarded: false,
        flags: None,
        notes_from: Some(notes_from),
        gained: None,
    });
    state.last_activated = Some(key);
    let text = format!("{} activated {}.", state.players[&id].name, describe_system(state, key)?);
    log(state, text, LogExtra::player(id));
    after_activating(state, id, key)
}

pub fn describe_system(state: &GameState, key: SystemKey) -> Result<String> {
    let system = system_of(state, key)?;
    if !system.planets.is_empty() {
        return Ok(system.planets.join(" / "));
    }
    Ok(format!("system {}", system.system_id))
}

// --- Movement ---------------------------------------------------------------

struct Planned<'a> {
    ship_move: &'a ShipMove,
    path: Vec<SystemKey>,
    rules: MoveRules,
}

pub fn move_ships(state: &mut GameState, id: PlayerId, moves: &[ShipMove], cargo: &[CargoPickup]) -> Result<()> {
    let tactical = tactical_of(state, id)?;
    ensure(tactical.step == TacticalStep::Movement, "Ships have already moved.")?;
    let active = tactical.system;
    let flags = tactical.flags.clone().unwrap_or_default();
    let has_flag = |flag: &str| flags.iter().any(|f| *f == format!("{flag}:{id}"));
    system_of(state, active)?;
    let name = player_of(state, id)?.name.clone();
    ensure(
        !has_flag("ceasefire") || moves.iter().all(|m| sum_counts(Some(&m.ships)) == 0),
        "Ceasefire: you cannot move units into the active system.",
    )?;

    ensure(
        moves.iter().filter(|m| m.gravity_drive == Some(true)).count() <= 1,
        "Gravity Drive applies to a single ship.",
    )?;
    let dominus = has_flag("dominus");
    let mut mendosa = has_flag("mendosa");
    let mut tempesta = has_flag("tempesta");

    let mut visited: IndexMap<SystemKey, i32> = IndexMap::new();
    let mut planned: Vec<Planned> = Vec::new();

    for ship_move in moves {
        let ships = entries(Some(&ship_move.ships));
        if ships.is_empty() {
            continue;
        }
        ensure(ship_move.from != active, "Those ships are already there.")?;
        let Some(origin) = state.systems.get(&ship_move.from) else {
            return fail("Unknown system.");
        };
        let siven = state.players[&id].used.as_ref().is_some_and(|u| u.iter().any(|x| x == "siven"))
            && ships.iter().all(|(t, _)| *t == UnitType::Flagship);
        if !(!origin.command_tokens.contains(&id) || dominus || siven) {
            return fail(format!(
                "Ships in {} cannot move: you have a command token there.",
                describe_system(state, ship_move.from)?
            ));
        }
        let gravity_drive = ship_move.gravity_drive == Some(true);
        if gravity_drive {
            ensure(has_tech(state, id, &["gd"]), "You do not own Gravity Drive.")?;
            ensure(sum_counts(Some(&ship_move.ships)) == 1, "Gravity Drive applies to a single ship.")?;
        }

        // `Infinity` until a ship sets it; every ship has a move value.
        let mut slowest = i32::MAX;
        let mut capacity = 0;
        for &(kind, count) in &ships {
            ensure(moves_as_ship(state, id, kind), format!("{} cannot move on its own.", unit_name(kind)))?;
            let unit = unit_of(state, id, kind);
            let movement = unit.as_ref().and_then(|u| u.movement).filter(|&m| m != 0);
            let Some(movement) = movement else {
                return fail(format!("{} must be transported by a ship with capacity.", unit_name(kind)));
            };
            slowest = slowest.min(movement + if gravity_drive { 1 } else { 0 });
            capacity += unit.as_ref().and_then(|u| u.capacity).unwrap_or(0) * count;
        }
        // Gravleash Maneuvers: non-fighter ships keep pace with the fastest one.
        if ready_or_passive_breakthrough(state, id, "letnevbt") {
            for &(kind, _) in ships.iter().filter(|(t, _)| *t != UnitType::Fighter) {
                slowest = slowest.max(unit_of(state, id, kind).and_then(|u| u.movement).unwrap_or(0));
            }
        }
        if tempesta && sum_counts(Some(&ship_move.ships)) == 1 {
            slowest += 1;
            tempesta = false;
        }
        if mendosa && sum_counts(Some(&ship_move.ships)) == 1 {
            slowest = slowest.max(fastest_on_board(state));
            mendosa = false;
        }
        slowest += move_bonus(state, id, ship_move.from)?;
        let rules = move_rules_for(
            state,
            id,
            active,
            &MoveGroup { origin: Some(ship_move.from), ships: Some(ships.iter().map(|(t, _)| *t).collect()) },
        );

        let path = match &ship_move.path {
            Some(path) => {
                ensure(path.first() == Some(&ship_move.from), "The route must start where the ships are.")?;
                if let Some(problem) = route_problem(state, path, slowest, &rules) {
                    return fail(problem);
                }
                path.clone()
            }
            None => match find_route(state, ship_move.from, slowest, &rules) {
                Some(route) => route.path,
                None => {
                    return fail(format!(
                        "Ships in {} cannot reach the active system.",
                        describe_system(state, ship_move.from)?
                    ))
                }
            },
        };
        for key in &path {
            *visited.entry(*key).or_insert(0) += capacity;
        }
        planned.push(Planned { ship_move, path, rules });
    }

    // Ships already in the active system can pick up units there too.
    let here = capacity_in(state, active, id)?;
    *visited.entry(active).or_insert(0) += here;

    for pickup in cargo {
        // Aerie Sentinels need no room.
        let mut mechs = UnitGroup::new();
        mechs.insert(
            UnitType::Mech,
            UnitStack { count: pickup.units.get(&UnitType::Mech).copied().unwrap_or(0), damaged: 0, galvanized: None },
        );
        let riders = free_riders(state, id, Some(&mechs));
        let amount = sum_counts(Some(&pickup.units)) - riders;
        if sum_counts(Some(&pickup.units)) == 0 {
            continue;
        }
        let Some(source) = state.systems.get(&pickup.system) else {
            return fail("Unknown system.");
        };
        if !(pickup.system == active || !source.command_tokens.contains(&id) || dominus) {
            return fail(format!(
                "Units in {} cannot be picked up: you have a command token there.",
                describe_system(state, pickup.system)?
            ));
        }
        let Some(&room) = visited.get(&pickup.system) else {
            return fail(format!(
                "None of your moving ships pass through {}.",
                describe_system(state, pickup.system)?
            ));
        };
        if amount > room {
            return fail(format!(
                "The ships passing through {} cannot carry that much.",
                describe_system(state, pickup.system)?
            ));
        }
        for (kind, _) in entries(Some(&pickup.units)) {
            ensure(
                kind == UnitType::Fighter || is_ground_force(kind),
                format!("{} cannot be transported.", unit_name(kind)),
            )?;
            if let Some(planet) = pickup.planet.as_deref().filter(|p| !p.is_empty()) {
                ensure(is_ground_force(kind), "Fighters are not on planets.")?;
                ensure(
                    state.planets.get(planet).is_some_and(|p| p.system == pickup.system),
                    format!("{planet} is not in that system."),
                )?;
            }
        }
    }

    // Everything is validated against the board as it stood; now move it.
    let mut rift_losses = false;
    for Planned { ship_move, path, rules } in &planned {
        let rifts = rift_rolls(state, path, rules);
        for (kind, count) in entries(Some(&ship_move.ships)) {
            let galvanized = count.min(
                state.systems[&ship_move.from]
                    .space
                    .get(&id)
                    .and_then(|g| g.get(&kind))
                    .and_then(|s| s.galvanized)
                    .unwrap_or(0),
            );
            let damaged = remove_units(
                &mut state.systems.get_mut(&ship_move.from).unwrap().space,
                id,
                kind,
                count,
                false,
            )?;
            let mut survivors = count;
            let mut surviving_damaged = damaged;
            let mut ship = 0;
            while ship < count && rifts > 0 {
                let rolls: Vec<i32> = (0..rifts).map(|_| roll_die(state)).collect();
                if rolls.iter().any(|&r| r <= 3) {
                    survivors -= 1;
                    surviving_damaged = surviving_damaged.min(survivors);
                    rift_losses = true;
                    let rolled: Vec<String> = rolls.iter().map(|r| r.to_string()).collect();
                    log(
                        state,
                        format!(
                            "{name}'s {} was lost in a gravity rift (rolled {}).",
                            unit_name(kind),
                            rolled.join(", ")
                        ),
                        LogExtra::player(id),
                    );
                }
                ship += 1;
            }
            let destination = &mut state.systems.get_mut(&active).unwrap().space;
            add_units(destination, id, kind, survivors, surviving_damaged);
            if galvanized > 0 {
                galvanize(destination.get_mut(&id), kind, galvanized.min(survivors));
            }
        }
    }

    for pickup in cargo {
        for (kind, count) in entries(Some(&pickup.units)) {
            let forces = match pickup.planet.as_deref().filter(|p| !p.is_empty()) {
                Some(planet) => &mut state.planets.get_mut(planet).expect("planet exists").units,
                None => &mut state.systems.get_mut(&pickup.system).expect("system exists").space,
            };
            remove_units(forces, id, kind, count, true)?;
            add_units(&mut state.systems.get_mut(&active).unwrap().space, id, kind, count, 0);
        }
    }

    if planned.iter().any(|p| uses_ion_storm(state, &p.path)) {
        flip_ion_storm(state)?;
    }
    if has_commander(state, id, "ghostcommander") {
        let carriers: i32 = planned
            .iter()
            .filter(|p| (1..p.path.len()).any(|i| !physically_adjacent(state, p.path[i - 1], p.path[i])))
            .map(|p| {
                entries(Some(&p.ship_move.ships))
                    .iter()
                    .filter(|(t, _)| unit_of(state, id, *t).and_then(|u| u.capacity).unwrap_or(0) > 0)
                    .map(|(_, c)| c)
                    .sum::<i32>()
            })
            .sum();
        let room = capacity_in(state, active, id)?
            - total_units(space_of(state, active, id), |t| {
                t == UnitType::Fighter || t == UnitType::Infantry || t == UnitType::Mech
            });
        let fighters = carriers.min(room.max(0)).min(units_available(state, id, UnitType::Fighter));
        if fighters > 0 {
            add_units(&mut state.systems.get_mut(&active).unwrap().space, id, UnitType::Fighter, fighters, 0);
            log(state, format!("Sai Seravus: {name} placed {}.", plural(fighters, "fighter")), LogExtra::player(id));
        }
    }
    if rift_losses {
        remove_excess_cargo(state, active, id)?;
    }
    // Fighters and ground forces left behind with nothing to carry them are
    // returned to reinforcements (LRR 16.3), as are fighters that fly on their
    // own beyond the fleet pool.
    for p in &planned {
        remove_excess_ships(state, p.ship_move.from, id)?;
    }
    if let Some(problem) = fleet_problem(state, active, id)? {
        return fail(problem);
    }

    let moved: i32 = planned.iter().map(|p| sum_counts(Some(&p.ship_move.ships))).sum();
    let text = if moved > 0 {
        format!("{name} moved {} into {}.", plural(moved, "ship"), describe_system(state, active)?)
    } else {
        format!("{name} moved no ships.")
    };
    log(state, text, LogExtra::player(id));

    let destination = &state.systems[&active];
    if destination.system_id == WORMHOLE_NEXUS_ID && total_units(destination.space.get(&id), any_unit) > 0 {
        activate_nexus(state);
    }
    tac_mut(state).step = TacticalStep::Moved;
    if moved > 0 {
        after_moving(state, id, active)?;
    }
    Ok(())
}

fn ready_or_passive_breakthrough(state: &GameState, id: PlayerId, breakthrough: &str) -> bool {
    state.players[&id].breakthrough.as_ref().is_some_and(|b| b.unlocked && b.id == breakthrough)
}

/// The highest move value among ships on the board.
fn fastest_on_board(state: &GameState) -> i32 {
    let mut fastest = 0;
    for system in state.systems.values() {
        for (&owner, group) in &system.space {
            for kind in unit_types(Some(group)) {
                fastest = fastest.max(unit_of(state, owner, kind).and_then(|u| u.movement).unwrap_or(0));
            }
        }
    }
    fastest
}

/// Whether a path moves through the ion storm's wormhole.
fn uses_ion_storm(state: &GameState, path: &[SystemKey]) -> bool {
    let Some(storm) = state.ion_storm.as_ref().map(|s| s.system) else { return false };
    (1..path.len()).any(|i| {
        let key = path[i];
        (key == storm || path[i - 1] == storm) && !physically_adjacent(state, path[i - 1], key)
    })
}

fn ion_storm_wormhole(side: IonStormSide) -> Wormhole {
    match side {
        IonStormSide::Alpha => Wormhole::Alpha,
        IonStormSide::Beta => Wormhole::Beta,
    }
}

pub fn flip_ion_storm(state: &mut GameState) -> Result<()> {
    let Some(storm) = state.ion_storm.clone() else { return Ok(()) };
    let system = system_of_mut(state, storm.system)?;
    let next = match storm.side {
        IonStormSide::Alpha => IonStormSide::Beta,
        IonStormSide::Beta => IonStormSide::Alpha,
    };
    let old = ion_storm_wormhole(storm.side);
    system.added_wormholes.retain(|w| *w != old);
    system.added_wormholes.push(ion_storm_wormhole(next));
    state.ion_storm.as_mut().unwrap().side = next;
    let side = match next {
        IonStormSide::Alpha => "alpha",
        IonStormSide::Beta => "beta",
    };
    log(state, format!("The ion storm flipped to its {side} side."), LogExtra::default());
    Ok(())
}

// --- Hits -------------------------------------------------------------------

/// Asks a player to assign hits, first giving them the chance to cancel some
/// (Maneuvering Jets against space cannon, Shields Holding in space combat).
/// The prompts are `assignHits` ones (`HitsPrompt`).
pub fn queue_hits(state: &mut GameState, prompts: Vec<NewPrompt>) {
    let asked: Vec<NewPrompt> = prompts
        .into_iter()
        .filter(|p| matches!(p.body, PromptBody::AssignHits { hits, .. } if hits > 0))
        .collect();
    if asked.is_empty() {
        return;
    }
    let count = asked.len();
    ask(state, asked);
    let queued: Vec<_> = state.prompts[..count].to_vec();
    for prompt in queued {
        let PromptBody::AssignHits { hits, source, system, from, .. } = prompt.body else { continue };
        open_window(
            state,
            WindowId::BeforeHits,
            WindowContext {
                player: Some(prompt.player),
                system: Some(system),
                reference: Some(prompt.id),
                amount: Some(hits),
                ..Default::default()
            },
            None,
            None,
        );
        let window = match source {
            HitSource::SpaceCannonOffense | HitSource::SpaceCannonDefense => WindowId::BeforeSpaceCannonHits,
            HitSource::SpaceCombat => WindowId::BeforeCombatHits,
            _ => continue,
        };
        open_window(
            state,
            window,
            WindowContext {
                player: from,
                system: Some(system),
                reference: Some(prompt.id),
                amount: Some(hits),
                ..Default::default()
            },
            Some(vec![prompt.player]),
            None,
        );
    }
}

// --- Space cannon -----------------------------------------------------------

/// Units that can fire SPACE CANNON at ships in a system.
pub fn space_cannon_offense_shooters(state: &GameState, id: PlayerId, key: SystemKey) -> Result<Shooters> {
    let mut shooters: Shooters = Vec::new();
    let mut collect = |from: SystemKey, deep_only: bool| -> Result<()> {
        let system = system_of(state, from)?;
        let mut groups = vec![system.space.get(&id)];
        groups.extend(system.planets.iter().map(|p| planet_group(state, p, id)));
        for group in groups {
            for shooter in shooters_in(state, id, group, Ability::SpaceCannon, any_unit) {
                if deep_only && unit_of(state, id, shooter.kind).and_then(|u| u.deep_space_cannon) != Some(true) {
                    continue;
                }
                match shooters.iter_mut().find(|s| s.kind == shooter.kind) {
                    Some(existing) => existing.count += shooter.count,
                    None => shooters.push(shooter),
                }
            }
        }
        Ok(())
    };
    collect(key, false)?;
    for adjacent in adjacent_systems(state, key, None) {
        collect(adjacent, true)?;
    }
    Ok(shooters)
}

fn start_space_cannon_offense(state: &mut GameState) -> Result<()> {
    let tactical = tac_mut(state);
    tactical.step = TacticalStep::SpaceCannonOffense;
    let key = tactical.system;
    let active = tactical.player;
    system_of(state, key)?;

    let mut prompts: Vec<NewPrompt> = Vec::new();
    for id in clockwise_from(state, active) {
        let shooters = space_cannon_offense_shooters(state, id, key)?;
        if shooters.is_empty() {
            continue;
        }
        let system = &state.systems[&key];
        let candidates = if id == active {
            other_ship_owners(system, active)
        } else if has_ships(system.space.get(&active)) {
            vec![active]
        } else {
            vec![]
        };
        let mut targets = Vec::new();
        for target in candidates {
            if !cannon_proof(state, target, key)? {
                targets.push(target);
            }
        }
        if targets.is_empty() {
            continue;
        }
        // With several fleets present the active player fires on the largest.
        targets.sort_by(|a, b| {
            total_units(system.space.get(b), any_unit).cmp(&total_units(system.space.get(a), any_unit))
        });
        prompts.push(NewPrompt::new(id, PromptBody::SpaceCannon { system: key, planet: None, target: targets[0] }));
    }
    ask(state, prompts);
    Ok(())
}

/// `prompt` is the space cannon prompt's `{ system, planet?, target }`;
/// `graviton_laser` is false in the usual call.
#[allow(clippy::too_many_arguments)]
pub fn fire_space_cannon(
    state: &mut GameState,
    id: PlayerId,
    system: SystemKey,
    planet: Option<&str>,
    target: PlayerId,
    fire: bool,
    graviton_laser: bool,
) -> Result<()> {
    if !fire {
        log(state, format!("{} held their space cannons.", player_name(state, id)), LogExtra::player(id));
        return Ok(());
    }
    let defense = planet.is_some();
    let shooters = match planet {
        Some(planet) => shooters_in(state, id, planet_group(state, planet, id), Ability::SpaceCannon, any_unit),
        None => space_cannon_offense_shooters(state, id, system)?,
    };
    if graviton_laser {
        ensure(!defense, "Graviton Laser System helps against ships.")?;
        exhaust_tech(state, id, "gls")?;
    }
    // Antimass Deflectors make the target harder to hit.
    let modifier = if has_tech(state, target, &["amd"]) { -1 } else { 0 };
    let bonus_dice = plasma_scoring(state, id);
    let result = roll_unit_ability(
        state,
        id,
        &shooters,
        Ability::SpaceCannon,
        &RollOptions { modifier: Some(modifier), bonus_dice: Some(bonus_dice), ..Default::default() },
    );
    let hits = result.hits;
    let text = format!(
        "{} fired space cannons at {}: {}.",
        player_name(state, id),
        player_name(state, target),
        plural(hits, "hit")
    );
    log(state, text, LogExtra { player: Some(id), rolls: Some(result.rolls), ..Default::default() });
    queue_hits(
        state,
        vec![hits_prompt(
            target,
            hits,
            if defense { HitSource::SpaceCannonDefense } else { HitSource::SpaceCannonOffense },
            system,
            planet.map(str::to_string),
            id,
            if graviton_laser { Some(hits) } else { None },
        )],
    );
    Ok(())
}

/// Quetzecoatl: other players cannot use SPACE CANNON against the Argent's ships here.
fn cannon_proof(state: &GameState, target: PlayerId, key: SystemKey) -> Result<bool> {
    Ok(holds_unit(
        state,
        target,
        system_of(state, key)?.space.get(&target),
        UnitType::Flagship,
        &["argent_flagship"],
    ))
}

// --- Combat rolls -------------------------------------------------------------

/// The other side of the space combat, or of the ground combat.
fn opponent_in(state: &GameState, space: bool, id: PlayerId) -> PlayerId {
    let tactical = tac(state);
    let (attacker, defender) = if space {
        let c = tactical.space_combat.as_ref().expect("a space combat is in progress");
        (c.attacker, c.defender)
    } else {
        let c = tactical.ground_combat.as_ref().expect("a ground combat is in progress");
        (c.attacker, c.defender)
    };
    if id == attacker {
        defender
    } else {
        attacker
    }
}

/// The combat a roll is for: the space combat, or the ground combat.
fn combat_in(state: &GameState, space: bool) -> &dyn CombatEffects {
    let tactical = tac(state);
    if space {
        tactical.space_combat.as_ref().expect("a space combat is in progress")
    } else {
        tactical.ground_combat.as_ref().expect("a ground combat is in progress")
    }
}

/// Modifier to one player's combat rolls for one unit type in the current combat.
fn combat_modifier(state: &GameState, id: PlayerId, kind: UnitType, combat: &dyn CombatEffects, space: bool) -> i32 {
    let tactical = tac(state);
    let mut modifier = combat.round_modifiers().as_ref().and_then(|m| m.get(&id)).copied().unwrap_or(0)
        + combat.modifiers().as_ref().and_then(|m| m.get(&id)).copied().unwrap_or(0);
    let system = system_of(state, tactical.system).expect("the active system exists");
    if space {
        // Defenders in a nebula are harder to dislodge.
        if id != tactical.player && has_anomaly(system, Anomaly::Nebula) {
            modifier += 1;
        }
        if kind == UnitType::Fighter && combat_flag(Some(combat), "r.prototype", id) {
            modifier += 2;
        }
        // C'Morran N'orr
        if kind != UnitType::Flagship
            && count_of(system.space.get(&id), UnitType::Flagship) > 0
            && unit_of(state, id, UnitType::Flagship).is_some_and(|u| u.id == "sardakk_flagship")
        {
            modifier += 1;
        }
    }
    // Prophecy of Ixth
    if kind == UnitType::Fighter && state.laws.iter().any(|l| l.id == "prophecy" && l.owner == Some(id)) {
        modifier += 1;
    }
    let opponent = opponent_in(state, space, id);
    // Arvicon Rex
    if kind == UnitType::Flagship
        && unit_is(state, id, UnitType::Flagship, &["mahact_flagship"])
        && !state.players[&id].edict_tokens.as_ref().is_some_and(|t| t.contains(&opponent))
    {
        modifier += 2;
    }
    // Iconoclast
    if kind == UnitType::Mech
        && unit_is(state, id, UnitType::Mech, &["naalu_mech"])
        && !state.players[&opponent].relic_fragments.is_empty()
    {
        modifier += 2;
    }
    // Shield Paling: Jol-Nar infantry beside their mech ignore Fragile.
    if let Some(ground) = tactical.ground_combat.as_ref() {
        if !space
            && kind == UnitType::Infantry
            && state.players[&id].faction == FactionId::Jolnar
            && holds_unit(state, id, planet_group(state, &ground.planet, id), UnitType::Mech, &["jolnar_mech"])
        {
            modifier += 1;
        }
    }
    // The Egeiro: +1 for each non-home system with a planet the Bastion control.
    if kind == UnitType::Flagship && unit_is(state, id, UnitType::Flagship, &["bastion_flagship"]) {
        let systems: HashSet<SystemKey> = state
            .planets
            .values()
            .filter(|p| {
                p.controller == Some(id) && state.systems.get(&p.system).map_or(true, |s| s.home_of.is_none())
            })
            .map(|p| p.system)
            .collect();
        modifier += systems.len() as i32;
    }
    // Imperator: +1 for each Support for the Throne in the opponent's play area.
    if state.players[&id].breakthrough.as_ref().is_some_and(|b| b.unlocked && b.id == "winnubt") {
        modifier += state.players[&opponent].promissory_notes_in_play.iter().filter(|n| n.id == "sftt").count() as i32;
    }
    // Rickar Rickani
    if has_commander(state, id, "winnucommander")
        && (system.planets.iter().any(|p| p == MECATOL_REX)
            || system.home_of == Some(id)
            || system.planets.iter().any(|p| is_legendary(state, p)))
    {
        modifier += 2;
    }
    modifier
}

/// Combat dice for one side of a combat this round. `group` is a copy of the
/// units rolling; `combat` is the space combat if `space`, else the ground one.
fn roll_combat_dice(
    state: &mut GameState,
    id: PlayerId,
    group: Option<UnitGroup>,
    filter: &dyn Fn(&GameState, UnitType) -> bool,
    space: bool,
) -> Vec<CombatRoll> {
    let key = tac(state).system;
    let opponent = opponent_in(state, space, id);
    let mut shooters = shooters_in(state, id, group.as_ref(), Ability::Combat, |t| filter(state, t));
    // The Cavalry: one ship fights as the Nomad's flagship.
    let cavalry = if space { cavalry_ship(state, id, combat_in(state, space), group.as_ref()) } else { None };
    let mut extra: Vec<CombatRoll> = Vec::new();
    if let Some((kind, memoria)) = cavalry {
        if let Some(shooter) = shooters.iter_mut().find(|s| s.kind == kind) {
            shooter.count -= 1;
        }
        let modifier = combat_modifier(state, id, kind, combat_in(state, space), space);
        let roll = memoria_roll(
            state,
            id,
            kind,
            memoria.combat.expect("Memoria has a combat value"),
            memoria.combat_dice.unwrap_or(1),
            modifier,
        );
        extra.push(roll);
    }
    // Visz El Vir: Naaz-Rokha mechs in its system roll an extra die.
    let vizs_el_vir = holds_unit(state, id, space_of(state, key, id), UnitType::Flagship, &["naaz_flagship"]);
    let flags: Vec<String> = combat_in(state, space).flags().clone().unwrap_or_default();
    let unit_modifier = |s: &GameState, kind: UnitType| combat_modifier(s, id, kind, combat_in(s, space), space);
    let dice_for = |s: &GameState, kind: UnitType| -> Option<i32> {
        // Salai Sai Corian rolls a die per enemy non-fighter ship.
        if kind == UnitType::Flagship && unit_of(s, id, kind).is_some_and(|u| u.id == "winnu_flagship") {
            return Some(non_fighter_ships(s, key, opponent).expect("the active system exists"));
        }
        if kind == UnitType::Mech && vizs_el_vir {
            return Some(unit_of(s, id, kind).and_then(|u| u.combat_dice).unwrap_or(1) + 1);
        }
        None
    };
    let extra_dice = |_: &GameState, kind: UnitType| -> i32 {
        let flag = format!("r.die@{}:{id}", unit_type_str(kind));
        flags.iter().filter(|f| **f == flag).count() as i32
            + group.as_ref().and_then(|g| g.get(&kind)).and_then(|s| s.galvanized).unwrap_or(0)
    };
    let firing: Vec<Shooter> = shooters.into_iter().filter(|s| s.count > 0).collect();
    let mut rolls = roll_ability(
        state,
        id,
        &firing,
        Ability::Combat,
        &RollOptions {
            unit_modifier: Some(&unit_modifier),
            dice_for: Some(&dice_for),
            extra_dice: Some(&extra_dice),
            ..Default::default()
        },
    )
    .rolls;
    rolls.extend(extra);
    rolls
}

/// The ship The Cavalry turns into the Nomad's flagship, and that flagship.
fn cavalry_ship(
    state: &GameState,
    id: PlayerId,
    combat: &dyn CombatEffects,
    group: Option<&UnitGroup>,
) -> Option<(UnitType, std::borrow::Cow<'static, crate::data::UnitData>)> {
    let suffix = format!(":{id}");
    let flag = combat.flags().as_ref()?.iter().find(|f| f.starts_with("cavalry@") && f.ends_with(&suffix))?;
    let type_text = &flag["cavalry@".len()..flag.rfind(':').expect("flag has a player")];
    let nomad = state.seating.iter().copied().find(|p| state.players[p].faction == FactionId::Nomad);
    let memoria = nomad.and_then(|nomad| unit_of(state, nomad, UnitType::Flagship));
    let memoria = memoria.filter(|m| m.combat.is_some_and(|c| c != 0))?;
    let kind = parse_unit_type(type_text)?;
    if count_of(group, kind) == 0 {
        return None;
    }
    Some((kind, memoria))
}

fn memoria_roll(state: &mut GameState, id: PlayerId, unit: UnitType, target: i32, dice: i32, modifier: i32) -> CombatRoll {
    let dice: Vec<i32> = (0..dice).map(|_| roll_die(state)).collect();
    let mut roll = CombatRoll { player: id, unit, target, dice, hits: 0, modifier: Some(modifier) };
    roll.hits = roll_hits(state, &roll);
    roll
}

// --- Space combat -----------------------------------------------------------

/// Space docks that float in space (the Saar's) are destroyed when another
/// player's ships blockade them.
fn destroy_blockaded_docks(state: &mut GameState, key: SystemKey) -> Result<()> {
    let owners: Vec<PlayerId> = system_of(state, key)?.space.keys().copied().collect();
    for owner in owners {
        let system = &state.systems[&key];
        let docks = count_of(system.space.get(&owner), UnitType::Spacedock);
        if docks == 0 {
            continue;
        }
        let blockaders = other_ship_owners(system, owner);
        if has_ships(system.space.get(&owner)) || blockaders.is_empty() {
            continue;
        }
        let lost = destroy_units(
            state,
            owner,
            &TransferOrigin { system: key, planet: None },
            UnitType::Spacedock,
            docks,
            Some(blockaders[0]),
        )?;
        let text = format!("{} lost {}.", player_name(state, owner), plural(lost, "blockaded space dock"));
        log(state, text, LogExtra::player(owner));
    }
    Ok(())
}

fn start_space_combat(state: &mut GameState) -> Result<()> {
    let tactical = tac_mut(state);
    let key = tactical.system;
    let attacker = tactical.player;
    tactical.step = TacticalStep::SpaceCombat;
    let system = system_of(state, key)?;

    let opponents = other_ship_owners(system, attacker);
    if !has_ships(system.space.get(&attacker)) || opponents.is_empty() {
        // Space cannon fire may have destroyed ships that were carrying units.
        remove_excess_cargo(state, key, attacker)?;
        start_invasion(state)?;
        return Ok(());
    }
    let defender = opponents[0];
    tac_mut(state).space_combat = Some(SpaceCombat {
        attacker,
        defender,
        round: 1,
        stage: CombatStage::Start,
        retreat: None,
        round_modifiers: None,
        modifiers: None,
        flags: None,
        rolls: None,
        destroyed: None,
        damaged_at_start: None,
    });
    for id in [attacker, defender] {
        // Eidolon flips to Z-Grav Eidolon and fights as a ship.
        if holds_unit(state, id, space_of(state, key, id), UnitType::Mech, &["naaz_mech"]) {
            set_combat_flag(space_combat_mut(state), "zgrav", id);
        }
        // Rickar Rickani unlocks on entering a combat at Mecatol Rex.
        if state.systems[&key].planets.iter().any(|p| p == MECATOL_REX)
            && state.players[&id].faction == FactionId::Winnu
        {
            unlock_commander(state, id);
        }
    }
    let text = format!(
        "Space combat: {} attacks {} in {}.",
        player_name(state, attacker),
        player_name(state, defender),
        describe_system(state, key)?
    );
    log(state, text, LogExtra::default());
    Ok(())
}

fn space_combat_over(state: &GameState) -> Result<bool> {
    let tactical = tac(state);
    let combat = space_combat(state);
    let system = system_of(state, tactical.system)?;
    Ok(combat_flag(Some(combat), "draw", combat.attacker)
        || !has_ships(system.space.get(&combat.attacker))
        || !has_ships(system.space.get(&combat.defender)))
}

/// Opens a window for both sides of a combat, each facing the other.
/// `context` is `{}` in the usual call.
fn open_combat_window(
    state: &mut GameState,
    window: WindowId,
    attacker: PlayerId,
    defender: PlayerId,
    context: WindowContext,
) {
    let key = tac(state).system;
    for id in [attacker, defender] {
        let opponent = if id == attacker { defender } else { attacker };
        open_window(
            state,
            window,
            WindowContext { system: Some(key), player: Some(opponent), ..context.clone() },
            Some(vec![id]),
            None,
        );
    }
}

const COMBAT_WINDOWS: [WindowId; 10] = [
    WindowId::CombatStart,
    WindowId::RoundStart,
    WindowId::AfterRolls,
    WindowId::BeforeCombatHits,
    WindowId::AfterSustain,
    WindowId::AfterShipDestroyed,
    WindowId::AfterUnitDestroyed,
    WindowId::RoundEnd,
    WindowId::AfterRetreat,
    WindowId::GroundCombatStart,
];

fn end_space_combat(state: &mut GameState) -> Result<()> {
    let key = tac(state).system;
    let snapshot = space_combat(state).clone();
    let (attacker, defender) = (snapshot.attacker, snapshot.defender);
    system_of(state, key)?;
    let draw = combat_flag(Some(&snapshot), "draw", attacker);
    let survivors: Vec<PlayerId> =
        [attacker, defender].into_iter().filter(|&id| has_ships(space_of(state, key, id))).collect();
    for id in [attacker, defender] {
        remove_excess_cargo(state, key, id)?;
        check_elimination(state, id);
    }
    // Ground forces that fought as ships go back to being cargo.
    close_windows(state, &COMBAT_WINDOWS);
    let winner = if !draw && survivors.len() == 1 { Some(survivors[0]) } else { None };
    let text = match winner {
        Some(winner) => format!("{} won the space combat.", player_name(state, winner)),
        None => "The space combat ended with no winner.".to_string(),
    };
    log(state, text, LogExtra::default());
    let combat = state.tactical.as_mut().and_then(|t| t.space_combat.take()).unwrap_or(snapshot);
    // Demonstrate Your Power
    for id in [attacker, defender] {
        if non_fighter_ships(state, key, id)? >= 3 {
            achieve(state, id, "dyp")?;
        }
    }
    open_window(
        state,
        WindowId::CombatEnd,
        WindowContext {
            system: Some(key),
            player: Some(attacker),
            players: Some(vec![attacker, defender]),
            ..Default::default()
        },
        None,
        None,
    );

    for id in [attacker, defender] {
        // Salvage Operations
        if has_tech(state, id, &["so"]) && !state.players[&id].eliminated {
            gain_trade_goods_from(state, id, 1, "Salvage Operations");
        }
    }
    if let Some(winner) = winner {
        let loser = if winner == combat.attacker { combat.defender } else { combat.attacker };
        after_combat_won(state, winner, loser)?;
        if state.phase == Phase::Finished {
            return Ok(());
        }
        // Unveil Flagship
        if count_of(space_of(state, key, winner), UnitType::Flagship) > 0 {
            achieve(state, winner, "uf")?;
        }
        open_window(
            state,
            WindowId::AfterCombat,
            WindowContext {
                player: Some(loser),
                system: Some(key),
                units: Some(destroyed_counts(&combat)),
                ..Default::default()
            },
            Some(vec![winner]),
            None,
        );
    }

    destroy_blockaded_docks(state, key)?;
    // Further fleets in the system must be fought before the invasion.
    let system = &state.systems[&key];
    if has_ships(system.space.get(&attacker)) && !other_ship_owners(system, attacker).is_empty() {
        start_space_combat(state)?;
        return Ok(());
    }
    start_invasion(state)
}

fn destroyed_counts(combat: &dyn CombatEffects) -> UnitCounts {
    let mut counts = UnitCounts::new();
    for kind in combat.destroyed().into_iter().flatten() {
        *counts.entry(*kind).or_insert(0) += 1;
    }
    counts
}

/// What winning any combat brings: objectives, Edict, the Shard of the Throne.
fn after_combat_won(state: &mut GameState, winner: PlayerId, loser: PlayerId) -> Result<()> {
    if let Some(tactical) = state.tactical.as_ref() {
        let system = system_of(state, tactical.system)?;
        // Brave the Void, Darken the Skies, Betray a Friend
        let brave = !anomalies_of(system).is_empty();
        let darken = system.home_of.is_some_and(|home| home != winner);
        let betray = tactical.player == winner && tactical.notes_from.as_ref().is_some_and(|n| n.contains(&loser));
        if brave {
            achieve(state, winner, "btv")?;
        }
        if darken {
            achieve(state, winner, "dts")?;
        }
        if betray {
            achieve(state, winner, "baf")?;
        }
    }
    // Edict: a token from the loser's reinforcements joins the Mahact fleet pool.
    if owns_ability(state, winner, "edict")
        && !state.players[&winner].edict_tokens.as_ref().is_some_and(|t| t.contains(&loser))
        && tokens_in_reinforcements(state, loser) > 0
    {
        let mahact = state.players.get_mut(&winner).unwrap();
        mahact.edict_tokens.get_or_insert_with(Vec::new).push(loser);
        let text = format!(
            "Edict: {} placed a command token of {} in their fleet pool.",
            state.players[&winner].name,
            player_name(state, loser)
        );
        log(state, text, LogExtra::player(winner));
    }
    let loser_points = victory_points(state, loser);
    if state.seating.iter().all(|&other| other == loser || victory_points(state, other) <= loser_points) {
        achieve(state, winner, "sar")?;
    }
    if let Some(shard) = state.laws.iter_mut().find(|law| law.id == "shard_of_the_throne") {
        if shard.owner == Some(loser) {
            shard.owner = Some(winner);
            state.players.get_mut(&loser).unwrap().bonus_victory_points -= 1;
            state.players.get_mut(&winner).unwrap().bonus_victory_points += 1;
            let text = format!("{} took the Shard of the Throne.", player_name(state, winner));
            log(state, text, LogExtra::player(winner));
            check_victory(state);
        }
    }
    Ok(())
}

fn continue_space_combat(state: &mut GameState) -> Result<()> {
    let tactical = tac(state);
    let key = tactical.system;
    let Some(combat) = tactical.space_combat.as_ref() else {
        start_space_combat(state)?;
        return Ok(());
    };
    let (attacker, defender) = (combat.attacker, combat.defender);
    let stage = combat.stage;
    let retreat = combat.retreat.clone();
    system_of(state, key)?;
    let sides = [attacker, defender];
    let opponent_of = |id: PlayerId| if id == attacker { defender } else { attacker };

    match stage {
        CombatStage::Start => {
            space_combat_mut(state).stage = CombatStage::Afb;
            // Assault Cannon
            let mut prompts: Vec<NewPrompt> = Vec::new();
            for id in sides {
                let opponent = opponent_of(id);
                if has_tech(state, id, &["asc"])
                    && non_fighter_ships(state, key, id)? >= 3
                    && non_fighter_ships(state, key, opponent)? > 0
                {
                    prompts.push(hits_prompt(opponent, 1, HitSource::DestroyNonFighterShips, key, None, id, None));
                }
            }
            queue_hits(state, prompts);
            open_combat_window(state, WindowId::CombatStart, attacker, defender, WindowContext::default());
            // Waylay
            for id in sides {
                if shooters_in(state, id, space_of(state, key, id), Ability::Afb, any_unit).is_empty() {
                    continue;
                }
                open_window(
                    state,
                    WindowId::BeforeAfb,
                    WindowContext { system: Some(key), player: Some(opponent_of(id)), ..Default::default() },
                    Some(vec![id]),
                    None,
                );
            }
            Ok(())
        }
        CombatStage::Afb => {
            space_combat_mut(state).stage = CombatStage::RoundStart;
            if space_combat_over(state)? {
                return end_space_combat(state);
            }
            // Anti-fighter barrage, first round only.
            for id in sides {
                anti_fighter_barrage(state, id, opponent_of(id))?;
            }
            if space_combat_over(state)? {
                end_space_combat(state)?;
            }
            Ok(())
        }
        CombatStage::RoundStart => {
            let mut damaged_at_start = BTreeMap::new();
            let letnev: Vec<bool> = sides
                .iter()
                .map(|&id| unit_of(state, id, UnitType::Flagship).is_some_and(|u| u.id == "letnev_flagship"))
                .collect();
            {
                let combat = space_combat_mut(state);
                combat.stage = CombatStage::Announce;
                combat.round_modifiers = Some(BTreeMap::new());
                combat.flags = Some(combat.flags.take().unwrap_or_default().into_iter().filter(|f| !f.starts_with("r.")).collect());
                combat.damaged_at_start = Some(BTreeMap::new());
            }
            for (i, &id) in sides.iter().enumerate() {
                // Arc Secundus repairs itself.
                if letnev[i] {
                    if let Some(stack) = state
                        .systems
                        .get_mut(&key)
                        .unwrap()
                        .space
                        .get_mut(&id)
                        .and_then(|g| g.get_mut(&UnitType::Flagship))
                    {
                        stack.damaged = 0;
                    }
                }
                let group = space_of(state, key, id);
                let damaged: Vec<UnitType> =
                    unit_types(group).into_iter().filter(|t| group.unwrap()[t].damaged > 0).collect();
                damaged_at_start.insert(id, damaged);
                space_combat_mut(state).damaged_at_start = Some(damaged_at_start.clone());
            }
            open_combat_window(state, WindowId::RoundStart, attacker, defender, WindowContext::default());
            Ok(())
        }
        CombatStage::Announce => {
            if space_combat_over(state)? {
                return end_space_combat(state);
            }
            if !combat_flag(Some(space_combat(state)), "r.announcing", defender) {
                set_combat_flag(space_combat_mut(state), "r.announcing", defender);
                if open_combat_window_for(state, WindowId::AnnounceRetreats, attacker, defender, defender) {
                    return Ok(());
                }
            }
            {
                let combat = space_combat_mut(state);
                combat.stage = CombatStage::Roll;
                combat.retreat = None;
            }
            if combat_flag(Some(space_combat(state)), "r.rout", defender) {
                ask_attacker_to_retreat(state, true);
                return Ok(());
            }
            let options = retreat_options(state, key, defender);
            if !options.is_empty() {
                ask(
                    state,
                    vec![NewPrompt::new(
                        defender,
                        PromptBody::AnnounceRetreat { system: key, options, required: None },
                    )],
                );
            } else {
                ask_attacker_to_retreat(state, false);
            }
            Ok(())
        }
        CombatStage::Roll => {
            let mut rolls: Vec<CombatRoll> = Vec::new();
            for id in sides {
                let combat = space_combat(state);
                let alastor = combat_flag(Some(combat), "alastor", id);
                let zgrav = combat_flag(Some(combat), "zgrav", id);
                let fights = move |_: &GameState, t: UnitType| {
                    if alastor {
                        is_ship(t) || is_ground_force(t)
                    } else if zgrav {
                        is_ship(t) || t == UnitType::Mech
                    } else {
                        is_ship(t)
                    }
                };
                let group = space_of(state, key, id).cloned();
                let mut own = roll_combat_dice(state, id, group, &fights, true);
                // Munitions Reserves
                if combat_flag(Some(space_combat(state)), "r.munitions", id) {
                    reroll_misses(state, &mut own, |_| true, None);
                }
                rolls.extend(own);
            }
            let combat = space_combat_mut(state);
            combat.rolls = Some(rolls);
            combat.stage = CombatStage::Hits;
            open_combat_window(state, WindowId::AfterRolls, attacker, defender, WindowContext::default());
            Ok(())
        }
        CombatStage::Hits => {
            let combat = space_combat_mut(state);
            let round = combat.round;
            let rolls = combat.rolls.take().unwrap_or_default();
            let mut hits: BTreeMap<PlayerId, i32> = BTreeMap::new();
            let mut capital: BTreeMap<PlayerId, i32> = BTreeMap::new();
            for id in sides {
                let own: Vec<&CombatRoll> = rolls.iter().filter(|r| r.player == id).collect();
                hits.insert(id, own.iter().map(|r| roll_hits(state, r)).sum());
                // [0.0.1]: hits from the flagship and dreadnoughts go to non-fighters.
                if count_of(space_of(state, key, id), UnitType::Flagship) > 0
                    && unit_of(state, id, UnitType::Flagship).is_some_and(|u| u.id == "l1z1x_flagship")
                {
                    capital.insert(
                        id,
                        own.iter()
                            .filter(|r| r.unit == UnitType::Flagship || r.unit == UnitType::Dreadnought)
                            .map(|r| roll_hits(state, r))
                            .sum(),
                    );
                }
            }
            let summary: Vec<String> =
                sides.iter().map(|&id| format!("{} {}", player_name(state, id), plural(hits[&id], "hit"))).collect();
            log(
                state,
                format!("Space combat round {round}: {}.", summary.join(", ")),
                LogExtra { rolls: Some(rolls), ..Default::default() },
            );
            space_combat_mut(state).stage = CombatStage::Assign;
            let prompts = sides
                .iter()
                .filter(|&&id| hits[&opponent_of(id)] > 0)
                .map(|&id| {
                    hits_prompt(
                        id,
                        hits[&opponent_of(id)],
                        HitSource::SpaceCombat,
                        key,
                        None,
                        opponent_of(id),
                        capital.get(&opponent_of(id)).copied().filter(|&c| c != 0),
                    )
                })
                .collect();
            queue_hits(state, prompts);
            Ok(())
        }
        CombatStage::Assign => {
            let combat = space_combat_mut(state);
            combat.stage = CombatStage::Retreat;
            let damaged = combat.damaged_at_start.clone();
            for id in sides {
                let before = damaged.as_ref().and_then(|d| d.get(&id)).cloned().unwrap_or_default();
                duranium_armor(state, id, &before)?;
            }
            if !space_combat_over(state)? {
                open_combat_window(state, WindowId::RoundEnd, attacker, defender, WindowContext::default());
            }
            Ok(())
        }
        CombatStage::RoundEnd | CombatStage::Retreat => {
            if let Some(retreat) = retreat {
                if !space_combat_over(state)? {
                    execute_retreat(state, retreat.player, retreat.to, false)?;
                }
            }
            if space_combat_over(state)? {
                return end_space_combat(state);
            }
            let combat = space_combat_mut(state);
            combat.round += 1;
            combat.stage = CombatStage::RoundStart;
            Ok(())
        }
    }
}

/// One side's anti-fighter barrage, with Waylay, Raid Formation and Strike Wing Alpha II.
fn anti_fighter_barrage(state: &mut GameState, id: PlayerId, target: PlayerId) -> Result<()> {
    let key = tac(state).system;
    system_of(state, key)?;
    let shooters = shooters_in(state, id, space_of(state, key, id), Ability::Afb, any_unit);
    let cavalry = cavalry_ship(state, id, space_combat(state), space_of(state, key, id));
    let cavalry_afb = cavalry.as_ref().and_then(|(kind, m)| m.afb.filter(|&a| a != 0).map(|a| (*kind, a, m.afb_dice)));
    let armaments = state.players[&id].relics.iter().any(|r| r == "metalivoidarmaments");
    if shooters.is_empty() && cavalry_afb.is_none() && !armaments {
        return Ok(());
    }
    let mut barrage = roll_unit_ability(state, id, &shooters, Ability::Afb, &RollOptions::default());
    if let Some((kind, afb, afb_dice)) = cavalry_afb {
        let roll = memoria_roll(state, id, kind, afb, afb_dice.unwrap_or(1), 0);
        barrage.rolls.push(roll);
        barrage.hits = barrage.rolls.iter().map(|r| r.hits).sum();
    }
    if state.players[&id].relics.iter().any(|r| r == "metalivoidarmaments") {
        let roll = memoria_roll(state, id, UnitType::Fighter, 6, 3, 0);
        barrage.rolls.push(roll);
        barrage.hits = barrage.rolls.iter().map(|r| r.hits).sum();
    }
    let rolls = barrage.rolls;
    let hits = barrage.hits;
    let at = TransferOrigin { system: key, planet: None };
    if combat_flag(Some(space_combat(state)), "waylay", id) {
        let text = format!(
            "{} anti-fighter barrage: {} against any ships (Waylay).",
            player_name(state, id),
            plural(hits, "hit")
        );
        log(state, text, LogExtra { player: Some(id), rolls: Some(rolls.clone()), ..Default::default() });
        queue_hits(state, vec![hits_prompt(target, hits, HitSource::BarrageAllShips, key, None, id, None)]);
    } else {
        let fighters = count_of(space_of(state, key, target), UnitType::Fighter);
        let lost = hits.min(fighters);
        let text = format!(
            "{} anti-fighter barrage: {}, {} destroyed.",
            player_name(state, id),
            plural(hits, "hit"),
            plural(lost, "fighter")
        );
        log(state, text, LogExtra { player: Some(id), rolls: Some(rolls.clone()), ..Default::default() });
        if lost > 0 {
            destroy_units(state, target, &at, UnitType::Fighter, lost, Some(id))?;
        }
        // Fight with Precision
        if fighters > 0 && lost == fighters {
            achieve(state, id, "fwp")?;
        }
        if hits > lost && owns_ability(state, id, "raid_formation") {
            raid_formation(state, target, hits - lost)?;
        }
    }
    // Strike Wing Alpha II: each 9 or 10 also destroys an infantry in space.
    if unit_is(state, id, UnitType::Destroyer, &["argent_destroyer2"]) {
        let nines: i32 = rolls
            .iter()
            .filter(|r| r.unit == UnitType::Destroyer)
            .map(|r| r.dice.iter().filter(|&&d| d >= 9).count() as i32)
            .sum();
        let infantry = nines.min(count_of(space_of(state, key, target), UnitType::Infantry));
        if infantry > 0 {
            destroy_units(state, target, &at, UnitType::Infantry, infantry, Some(id))?;
        }
    }
    Ok(())
}

/// Raid Formation: barrage hits beyond the opponent's fighters damage their
/// ships that have SUSTAIN DAMAGE. The Argent would choose; the engine takes
/// the most expensive ships first.
fn raid_formation(state: &mut GameState, target: PlayerId, hits: i32) -> Result<()> {
    let key = tac(state).system;
    let cost = |state: &GameState, kind: UnitType| unit_of(state, target, kind).and_then(|u| u.cost).unwrap_or(0);
    let mut types = unit_types(system_of(state, key)?.space.get(&target));
    types.sort_by(|&a, &b| cost(state, b).cmp(&cost(state, a)));
    let mut remaining = hits;
    let mut damaged = 0;
    for kind in types {
        if !is_ship(kind) || !can_sustain(state, target, kind, Some(key))? {
            continue;
        }
        let stack = state.systems.get_mut(&key).unwrap().space.get_mut(&target).unwrap().get_mut(&kind).unwrap();
        while remaining > 0 && stack.damaged < stack.count {
            stack.damaged += 1;
            remaining -= 1;
            damaged += 1;
        }
    }
    if damaged > 0 {
        let text = format!("Raid Formation damaged {} of {}.", plural(damaged, "ship"), player_name(state, target));
        log(state, text, LogExtra::default());
    }
    Ok(())
}

/// Duranium Armor: after hits are assigned, repair 1 unit that was already
/// damaged before this round, the most expensive first.
fn duranium_armor(state: &mut GameState, id: PlayerId, damaged_before: &[UnitType]) -> Result<()> {
    if !has_tech(state, id, &["da"]) {
        return Ok(());
    }
    let tactical = tac(state);
    let planet = tactical.ground_combat.as_ref().map(|g| g.planet.clone());
    let key = tactical.system;
    let group = match &planet {
        Some(planet) => planet_group(state, planet, id),
        None => system_of(state, key)?.space.get(&id),
    };
    let mut repairable: Vec<UnitType> = damaged_before
        .iter()
        .copied()
        .filter(|t| group.and_then(|g| g.get(t)).map_or(0, |s| s.damaged) > 0)
        .collect();
    let cost = |kind: UnitType| unit_of(state, id, kind).and_then(|u| u.cost).unwrap_or(0);
    repairable.sort_by(|&a, &b| cost(b).cmp(&cost(a)));
    let Some(&kind) = repairable.first() else { return Ok(()) };
    let forces = match &planet {
        Some(planet) => &mut state.planets.get_mut(planet.as_str()).unwrap().units,
        None => &mut state.systems.get_mut(&key).unwrap().space,
    };
    forces.get_mut(&id).unwrap().get_mut(&kind).unwrap().damaged -= 1;
    let text = format!("Duranium Armor repaired {}'s {}.", player_name(state, id), unit_name(kind));
    log(state, text, LogExtra::player(id));
    Ok(())
}

/// `required` is false in the usual call.
fn ask_attacker_to_retreat(state: &mut GameState, required: bool) {
    let key = tac(state).system;
    let attacker = space_combat(state).attacker;
    let options = retreat_options(state, key, attacker);
    if options.is_empty() {
        return;
    }
    ask(
        state,
        vec![NewPrompt::new(
            attacker,
            PromptBody::AnnounceRetreat { system: key, options, required: if required { Some(true) } else { None } },
        )],
    );
}

/// Opens a combat window for one side only. Returns whether anyone was asked.
fn open_combat_window_for(
    state: &mut GameState,
    window: WindowId,
    attacker: PlayerId,
    defender: PlayerId,
    id: PlayerId,
) -> bool {
    let key = tac(state).system;
    let opponent = if id == attacker { defender } else { attacker };
    open_window(
        state,
        window,
        WindowContext { system: Some(key), player: Some(opponent), ..Default::default() },
        Some(vec![id]),
        None,
    )
}

/// `required` is false in the usual call.
pub fn announce_retreat(
    state: &mut GameState,
    id: PlayerId,
    options: &[SystemKey],
    to: Option<SystemKey>,
    required: bool,
) -> Result<()> {
    let Some(combat) = state.tactical.as_ref().and_then(|t| t.space_combat.as_ref()) else {
        return fail("There is no space combat.");
    };
    let defender = combat.defender;
    let opponent = if id == combat.attacker { combat.defender } else { combat.attacker };
    ensure(!required || to.is_some(), "Rout: you must announce a retreat.")?;
    let Some(to) = to else {
        // The attacker may only retreat if the defender chose not to.
        if id == defender {
            ask_attacker_to_retreat(state, false);
        }
        return Ok(());
    };
    ensure(options.contains(&to), "Your fleet cannot retreat there.")?;
    space_combat_mut(state).retreat = Some(Retreat { player: id, to });
    log(state, format!("{} announced a retreat.", player_name(state, id)), LogExtra::player(id));
    // Intercept
    let key = tac(state).system;
    open_window(
        state,
        WindowId::AfterRetreat,
        WindowContext { player: Some(id), system: Some(key), ..Default::default() },
        Some(vec![opponent]),
        None,
    );
    Ok(())
}

/// Moves a player's ships, and what they carry, out of the active system.
/// `checked` skips the usual retreat restrictions (Skilled Retreat checks its own);
/// it is false in the usual call.
pub fn execute_retreat(state: &mut GameState, id: PlayerId, to: SystemKey, checked: bool) -> Result<()> {
    let from = tac(state).system;
    system_of(state, from)?;
    system_of(state, to)?;
    if !checked && !retreat_options(state, from, id).contains(&to) {
        return Ok(());
    }

    let mut capacity = 0;
    for kind in unit_types(space_of(state, from, id)) {
        let unit = unit_of(state, id, kind);
        if !moves_as_ship(state, id, kind) || !unit.as_ref().is_some_and(|u| u.movement.is_some_and(|m| m != 0)) {
            continue;
        }
        let stack = space_of(state, from, id).unwrap()[&kind].clone();
        capacity += unit.as_ref().and_then(|u| u.capacity).unwrap_or(0) * stack.count;
        add_units(&mut state.systems.get_mut(&to).unwrap().space, id, kind, stack.count, stack.damaged);
        state.systems.get_mut(&from).unwrap().space.get_mut(&id).unwrap().shift_remove(&kind);
    }
    // Cargo leaves with the fleet as far as there is room for it.
    for kind in [UnitType::Mech, UnitType::Infantry, UnitType::Fighter] {
        let count = count_of(space_of(state, from, id), kind);
        let taken = count.min(capacity);
        if taken > 0 {
            remove_units(&mut state.systems.get_mut(&from).unwrap().space, id, kind, taken, true)?;
            add_units(&mut state.systems.get_mut(&to).unwrap().space, id, kind, taken, 0);
            capacity -= taken;
        }
    }
    state.systems.get_mut(&from).unwrap().space.remove(&id);

    if !state.systems[&to].command_tokens.contains(&id) {
        player_of(state, id)?;
        if tokens_in_reinforcements(state, id) <= 0 {
            let pools = &mut state.players.get_mut(&id).unwrap().pools;
            if pools.tactic > 0 {
                pools.tactic -= 1;
            } else if pools.strategy > 0 {
                pools.strategy -= 1;
            } else if pools.fleet > 0 {
                pools.fleet -= 1;
            }
        }
        state.systems.get_mut(&to).unwrap().command_tokens.push(id);
    }
    let text = format!("{} retreated to {}.", player_name(state, id), describe_system(state, to)?);
    log(state, text, LogExtra::player(id));
    if holds_unit(state, id, space_of(state, to, id), UnitType::Flagship, &["ralnel_flagship"]) {
        let others: Vec<PlayerId> = state.systems[&from].space.keys().copied().collect();
        for other in others {
            let victim = unit_types(space_of(state, from, other)).into_iter().find(|&kind| {
                is_ship(kind) && unit_of(state, other, kind).and_then(|u| u.sustain_damage) != Some(true)
            });
            if let Some(victim) = victim {
                destroy_units(state, other, &TransferOrigin { system: from, planet: None }, victim, 1, Some(id))?;
                break;
            }
        }
    }
    // Joining ships already there, or losing a fleet token to the command
    // token, can leave more ships than the fleet pool supports.
    remove_excess_ships(state, to, id)
}

// --- Invasion ---------------------------------------------------------------

/// Ground forces, Titans PDS and Naalu fighters committed to a planet: the
/// units that fight there.
fn fights_on_planet(state: &GameState, id: PlayerId, group: Option<&UnitGroup>) -> bool {
    has_ground_forces_for(state, id, group) || count_of(group, UnitType::Fighter) > 0
}

fn ground_force_owners(state: &GameState, planet: &str) -> Vec<PlayerId> {
    let units = &state.planets[planet].units;
    units.iter().filter(|(&owner, group)| fights_on_planet(state, owner, Some(group))).map(|(&o, _)| o).collect()
}

fn tactical_flagged(state: &GameState, flag: &str, id: PlayerId) -> bool {
    let flag = format!("{flag}:{id}");
    state.tactical.as_ref().and_then(|t| t.flags.as_ref()).is_some_and(|f| f.contains(&flag))
}

fn is_shielded(state: &GameState, planet: &str, attacker: PlayerId) -> Result<bool> {
    let target = &state.planets[planet];
    let system = system_of(state, target.system)?;
    let ignores_shields = unit_types(system.space.get(&attacker)).into_iter().any(|kind| {
        let unit = unit_of(state, attacker, kind);
        // Arc Secundus strips PLANETARY SHIELD like a war sun.
        unit.is_some_and(|u| u.disables_planetary_shield == Some(true) || u.id == "letnev_flagship")
    });
    if ignores_shields {
        return Ok(false);
    }
    // 2RAM
    if has_commander(state, attacker, "l1z1xcommander") {
        return Ok(false);
    }
    // Disable: PDS lose PLANETARY SHIELD for this invasion.
    let disabled = tactical_flagged(state, "disable", attacker);
    Ok(target.units.iter().filter(|(&owner, _)| owner != attacker).any(|(&owner, group)| {
        unit_types(Some(group)).into_iter().any(|kind| {
            unit_of(state, owner, kind).is_some_and(|u| u.planetary_shield == Some(true))
                && !(disabled && kind == UnitType::Pds)
        })
    }))
}

fn conventions_of_war(state: &GameState) -> bool {
    state.laws.iter().any(|law| law.id == "conventions" && law.outcome.as_deref() != Some("Against"))
}

/// Planets in the active system the active player may bombard.
pub fn bombardment_targets(state: &GameState, id: PlayerId) -> Result<Vec<String>> {
    let Some(tactical) = state.tactical.as_ref() else { return Ok(Vec::new()) };
    let mut targets = Vec::new();
    for planet in &system_of(state, tactical.system)?.planets {
        if ground_force_owners(state, planet).iter().any(|&owner| owner != id)
            && !is_shielded(state, planet, id)?
            && !(conventions_of_war(state) && planet_traits(state, planet).contains(&PlanetTrait::Cultural))
        {
            targets.push(planet.clone());
        }
    }
    Ok(targets)
}

/// Units that can bombard in the active system: ships in space, and Annihilator
/// mechs on its planets, which bombard as if they were ships.
pub fn bombarders(state: &GameState, id: PlayerId, key: SystemKey) -> Result<UnitGroup> {
    let system = system_of(state, key)?;
    let mut group: UnitGroup = system.space.get(&id).cloned().unwrap_or_default();
    if unit_is(state, id, UnitType::Mech, &["l1z1x_mech"]) {
        let mechs = system
            .planets
            .iter()
            .fold(count_of(system.space.get(&id), UnitType::Mech), |sum, p| {
                sum + count_of(planet_group(state, p, id), UnitType::Mech)
            });
        if mechs > 0 {
            group.insert(UnitType::Mech, UnitStack { count: mechs, damaged: 0, galvanized: None });
        }
    }
    Ok(group)
}

fn can_bombard(state: &GameState) -> Result<bool> {
    let tactical = tac(state);
    let id = tactical.player;
    let bombarding = bombarders(state, id, tactical.system)?;
    Ok(!shooters_in(state, id, Some(&bombarding), Ability::Bombardment, any_unit).is_empty()
        && !bombardment_targets(state, id)?.is_empty())
}

fn start_invasion(state: &mut GameState) -> Result<()> {
    let tactical = tac_mut(state);
    tactical.step = TacticalStep::Bombardment;
    let (key, player) = (tactical.system, tactical.player);
    close_windows(state, &COMBAT_WINDOWS);
    if system_of(state, key)?.planets.is_empty() {
        return start_production(state);
    }
    // Bunker for the defenders, Disable for the attacker.
    open_window(
        state,
        WindowId::InvasionStart,
        WindowContext { system: Some(key), player: Some(player), ..Default::default() },
        None,
        None,
    );
    Ok(())
}

pub fn bombard(state: &mut GameState, id: PlayerId, targets: &[BombardTarget]) -> Result<()> {
    let tactical = tactical_of(state, id)?;
    ensure(tactical.step == TacticalStep::Bombardment, "It is not the bombardment step.")?;
    let key = tactical.system;
    let available = bombarders(state, id, key)?;
    let allowed = bombardment_targets(state, id)?;
    let chosen: Vec<&BombardTarget> = targets.iter().filter(|t| t.count > 0).collect();

    let mut used: IndexMap<UnitType, i32> = IndexMap::new();
    for target in &chosen {
        ensure(allowed.contains(&target.planet), format!("{} cannot be bombarded.", target.planet))?;
        ensure(
            unit_of(state, id, target.unit).and_then(|u| u.bombardment).is_some(),
            format!("{} has no BOMBARDMENT.", unit_name(target.unit)),
        )?;
        let total = used.entry(target.unit).or_insert(0);
        *total += target.count;
        ensure(
            *total <= count_of(Some(&available), target.unit),
            format!("You do not have that many {} there.", unit_name(target.unit)),
        )?;
    }

    tac_mut(state).bombarded = !chosen.is_empty();
    let mut bonus = plasma_scoring(state, id);
    let mut prompts: Vec<NewPrompt> = Vec::new();
    let mut planets: Vec<&String> = Vec::new();
    for target in &chosen {
        if !planets.contains(&&target.planet) {
            planets.push(&target.planet);
        }
    }
    for planet in planets {
        let shooters: Vec<Shooter> = chosen
            .iter()
            .filter(|t| t.planet == *planet)
            .map(|t| Shooter { kind: t.unit, count: t.count })
            .collect();
        let defender = ground_force_owners(state, planet)
            .into_iter()
            .find(|&o| o != id)
            .expect("a bombardment target has a defender");
        // Bunker
        let modifier = match state.planets[planet.as_str()].controller {
            Some(controller) if tactical_flagged(state, "bunker", controller) => -4,
            _ => 0,
        };
        let result = roll_unit_ability(
            state,
            id,
            &shooters,
            Ability::Bombardment,
            &RollOptions { bonus_dice: Some(bonus), modifier: Some(modifier), ..Default::default() },
        );
        bonus = 0;
        let hits = result.hits;
        let text = format!("{} bombarded {planet}: {}.", player_name(state, id), plural(hits, "hit"));
        log(state, text, LogExtra { player: Some(id), rolls: Some(result.rolls), ..Default::default() });
        prompts.push(hits_prompt(defender, hits, HitSource::Bombardment, key, Some(planet.clone()), id, None));
    }
    tac_mut(state).step = TacticalStep::Commit;
    queue_hits(state, prompts);
    Ok(())
}

fn can_commit(state: &GameState) -> Result<bool> {
    let tactical = tac(state);
    let system = system_of(state, tactical.system)?;
    let own = system.space.get(&tactical.player);
    Ok(!system.planets.is_empty()
        && (has_ground_forces(own)
            || (naalu_fighters_land(state, tactical.player, tactical.system)?
                && count_of(own, UnitType::Fighter) > 0)))
}

fn start_commit(state: &mut GameState) -> Result<()> {
    tac_mut(state).step = TacticalStep::Commit;
    if !can_commit(state)? {
        start_production(state)?;
    }
    Ok(())
}

pub fn commit_ground_forces(
    state: &mut GameState,
    id: PlayerId,
    landings: &[Landing],
    custodians: Option<&Payment>,
    influence: Option<&Payment>,
) -> Result<()> {
    let tactical = tactical_of(state, id)?;
    ensure(tactical.step == TacticalStep::Commit, "It is not time to commit ground forces.")?;
    let key = tactical.system;
    let system = system_of(state, key)?;
    let name = player_of(state, id)?.name.clone();
    let chosen: Vec<&Landing> = landings.iter().filter(|l| sum_counts(Some(&l.units)) > 0).collect();
    let fighters_land = naalu_fighters_land(state, id, key)?;

    let mut landing: IndexMap<UnitType, i32> = IndexMap::new();
    for Landing { planet, units } in chosen.iter().copied() {
        ensure(system.planets.contains(planet), format!("{planet} is not in that system."))?;
        ensure(!is_demilitarized(&state.planets[planet.as_str()]), format!("{planet} is a demilitarized zone."))?;
        for (kind, count) in entries(Some(units)) {
            ensure(
                is_ground_force(kind) || (kind == UnitType::Fighter && fighters_land),
                format!("{} cannot land on planets.", unit_name(kind)),
            )?;
            let total = landing.entry(kind).or_insert(0);
            *total += count;
            ensure(
                *total <= count_of(system.space.get(&id), kind),
                format!("You do not have that many {} in space.", unit_name(kind)),
            )?;
        }
    }

    // Omniopiares: landing beside a Keleres mech costs 1 influence a planet.
    let guarded = chosen
        .iter()
        .filter(|l| {
            let units = &state.planets[l.planet.as_str()].units;
            units.iter().any(|(&other, group)| {
                other != id && holds_unit(state, other, Some(group), UnitType::Mech, &["keleres_mech"])
            })
        })
        .count() as i32;
    if guarded > 0 {
        pay(state, id, influence, Currency::Influence, guarded, None)?;
    }

    let lands_on_mecatol = chosen.iter().any(|l| l.planet == MECATOL_REX);
    if lands_on_mecatol && state.custodians {
        // Blood Ties: the Winnu owe the custodians nothing.
        let cost = if owns_ability(state, id, "blood_ties") { 0 } else { CUSTODIANS_COST };
        pay(state, id, custodians, Currency::Influence, cost, None)?;
        state.custodians = false;
        state.players.get_mut(&id).unwrap().bonus_victory_points += 1;
        let text = format!(
            "{name} removed the custodians token and gained 1 victory point ({}).",
            victory_points(state, id)
        );
        log(state, text, LogExtra::player(id));
        check_victory(state);
        if state.phase == Phase::Finished {
            return Ok(());
        }
    }

    for Landing { planet, units } in chosen.iter().copied() {
        for (kind, count) in entries(Some(units)) {
            let galvanized = count.min(
                space_of(state, key, id).and_then(|g| g.get(&kind)).and_then(|s| s.galvanized).unwrap_or(0),
            );
            let damaged = remove_units(&mut state.systems.get_mut(&key).unwrap().space, id, kind, count, false)?;
            let target = &mut state.planets.get_mut(planet.as_str()).expect("planet exists").units;
            add_units(target, id, kind, count, damaged);
            if galvanized > 0 {
                galvanize(target.get_mut(&id), kind, galvanized);
            }
        }
        let landed: Vec<String> =
            entries(Some(units)).iter().map(|(kind, count)| format!("{count} {}", unit_name(*kind))).collect();
        log(state, format!("{name} landed {} on {planet}.", landed.join(", ")), LogExtra::player(id));
    }

    let invaded: Vec<String> = chosen.iter().map(|l| l.planet.clone()).collect();
    tac_mut(state).invaded = invaded.clone();
    if invaded.is_empty() {
        return start_production(state);
    }
    // Parley for the planets' owners, Ragh's Call for the invader.
    tac_mut(state).step = TacticalStep::Committed;
    for planet in invaded {
        open_window(
            state,
            WindowId::AfterCommit,
            WindowContext { system: Some(key), planet: Some(planet), player: Some(id), ..Default::default() },
            None,
            None,
        );
    }
    Ok(())
}

fn start_space_cannon_defense(state: &mut GameState) {
    let tactical = tac_mut(state);
    let id = tactical.player;
    let key = tactical.system;
    tactical.step = TacticalStep::SpaceCannonDefense;
    // L4 Disruptors keep space cannons quiet during the invasion.
    if has_tech(state, id, &["l4"]) {
        return;
    }
    let disabled = tactical_flagged(state, "disable", id);
    let mut prompts: Vec<NewPrompt> = Vec::new();
    for planet in &tac(state).invaded {
        let units = &state.planets[planet.as_str()].units;
        if !fights_on_planet(state, id, units.get(&id)) {
            continue;
        }
        for (&owner, group) in units {
            if owner == id {
                continue;
            }
            let shooters: Vec<Shooter> = shooters_in(state, owner, Some(group), Ability::SpaceCannon, any_unit)
                .into_iter()
                .filter(|s| !(disabled && s.kind == UnitType::Pds))
                .collect();
            if shooters.is_empty() {
                continue;
            }
            prompts.push(NewPrompt::new(
                owner,
                PromptBody::SpaceCannon { system: key, planet: Some(planet.clone()), target: id },
            ));
        }
    }
    ask(state, prompts);
}

fn next_ground_combat(state: &mut GameState) -> Result<()> {
    let tactical = tac_mut(state);
    let id = tactical.player;
    tactical.step = TacticalStep::GroundCombat;

    for planet in tactical.invaded.clone() {
        if tac(state).resolved.contains(&planet) {
            continue;
        }
        tac_mut(state).resolved.push(planet.clone());
        let owners = ground_force_owners(state, &planet);
        let defender = owners.iter().copied().find(|&owner| owner != id);
        if let (true, Some(defender)) = (owners.contains(&id), defender) {
            let text = format!(
                "Ground combat on {planet}: {} against {}.",
                player_name(state, id),
                player_name(state, defender)
            );
            tac_mut(state).ground_combat = Some(GroundCombat {
                planet,
                attacker: id,
                defender,
                round: 1,
                stage: CombatStage::Start,
                round_modifiers: None,
                modifiers: None,
                flags: None,
                rolls: None,
                destroyed: None,
                damaged_at_start: None,
            });
            log(state, text, LogExtra::default());
            return Ok(());
        }
    }
    establish_control(state)
}

fn continue_ground_combat(state: &mut GameState) -> Result<()> {
    let tactical = tac(state);
    let key = tactical.system;
    let Some(combat) = tactical.ground_combat.as_ref() else {
        return next_ground_combat(state);
    };
    let planet = combat.planet.clone();
    let (attacker, defender) = (combat.attacker, combat.defender);
    let stage = combat.stage;
    let sides = [attacker, defender];
    let opponent_of = |id: PlayerId| if id == attacker { defender } else { attacker };
    let over = |state: &GameState| sides.iter().any(|&id| !fights_on_planet(state, id, planet_group(state, &planet, id)));
    let context = WindowContext { planet: Some(planet.clone()), ..Default::default() };

    match stage {
        CombatStage::Start => {
            ground_combat_mut(state).stage = CombatStage::RoundStart;
            open_combat_window(state, WindowId::GroundCombatStart, attacker, defender, context);
            return Ok(());
        }
        CombatStage::RoundStart => {
            if !over(state) {
                let mut damaged_at_start = BTreeMap::new();
                for id in sides {
                    let group = planet_group(state, &planet, id);
                    let damaged: Vec<UnitType> =
                        unit_types(group).into_iter().filter(|t| group.unwrap()[t].damaged > 0).collect();
                    damaged_at_start.insert(id, damaged);
                }
                let combat = ground_combat_mut(state);
                combat.stage = CombatStage::Roll;
                combat.round_modifiers = Some(BTreeMap::new());
                combat.flags =
                    Some(combat.flags.take().unwrap_or_default().into_iter().filter(|f| !f.starts_with("r.")).collect());
                combat.damaged_at_start = Some(damaged_at_start);
                open_combat_window(state, WindowId::RoundStart, attacker, defender, context);
                return Ok(());
            }
        }
        CombatStage::Roll => {
            let mut rolls: Vec<CombatRoll> = Vec::new();
            for id in sides {
                // Magen Defense Grid stops the opponent rolling this round.
                if combat_flag(tac(state).ground_combat.as_ref(), "r.magen", opponent_of(id)) {
                    continue;
                }
                let fighters = naalu_fighters_land(state, id, key)?;
                let fights =
                    move |s: &GameState, t: UnitType| is_ground_force_for(s, id, t) || (fighters && t == UnitType::Fighter);
                let group = planet_group(state, &planet, id).cloned();
                rolls.extend(roll_combat_dice(state, id, group, &fights, false));
            }
            let combat = ground_combat_mut(state);
            combat.rolls = Some(rolls);
            combat.stage = CombatStage::Hits;
            open_combat_window(state, WindowId::AfterRolls, attacker, defender, context);
            return Ok(());
        }
        CombatStage::Hits => {
            let combat = ground_combat_mut(state);
            let round = combat.round;
            let rolls = combat.rolls.take().unwrap_or_default();
            let mut hits: BTreeMap<PlayerId, i32> = BTreeMap::new();
            for id in sides {
                hits.insert(id, rolls.iter().filter(|r| r.player == id).map(|r| roll_hits(state, r)).sum());
            }
            // Valkyrie Particle Weave
            for id in sides {
                if has_tech(state, id, &["vpw"]) && hits[&opponent_of(id)] > 0 {
                    *hits.get_mut(&id).unwrap() += 1;
                }
            }
            let summary: Vec<String> =
                sides.iter().map(|&id| format!("{} {}", player_name(state, id), plural(hits[&id], "hit"))).collect();
            log(
                state,
                format!("Ground combat round {round} on {planet}: {}.", summary.join(", ")),
                LogExtra { rolls: Some(rolls), ..Default::default() },
            );
            ground_combat_mut(state).stage = CombatStage::Assign;
            let prompts = sides
                .iter()
                .filter(|&&id| hits[&opponent_of(id)] > 0)
                .map(|&id| {
                    hits_prompt(
                        id,
                        hits[&opponent_of(id)],
                        HitSource::GroundCombat,
                        key,
                        Some(planet.clone()),
                        opponent_of(id),
                        None,
                    )
                })
                .collect();
            queue_hits(state, prompts);
            return Ok(());
        }
        CombatStage::Assign => {
            let combat = ground_combat_mut(state);
            combat.stage = CombatStage::RoundEnd;
            let damaged = combat.damaged_at_start.clone();
            for id in sides {
                let before = damaged.as_ref().and_then(|d| d.get(&id)).cloned().unwrap_or_default();
                duranium_armor(state, id, &before)?;
            }
            harrow(state, attacker, defender, &planet)?;
            return Ok(());
        }
        _ => {
            if !over(state) {
                let combat = ground_combat_mut(state);
                combat.round += 1;
                combat.stage = CombatStage::RoundStart;
                return Ok(());
            }
        }
    }

    // The combat is over.
    let winner = sides.iter().copied().find(|&id| fights_on_planet(state, id, planet_group(state, &planet, id)));
    let text = match winner {
        Some(winner) => format!("{} won the ground combat on {planet}.", player_name(state, winner)),
        None => format!("The ground combat on {planet} ended with no survivors."),
    };
    log(state, text, LogExtra::default());
    tac_mut(state).ground_combat = None;
    close_windows(state, &COMBAT_WINDOWS);
    open_window(
        state,
        WindowId::CombatEnd,
        WindowContext {
            system: Some(key),
            planet: Some(planet.clone()),
            player: Some(attacker),
            players: Some(vec![attacker, defender]),
            ..Default::default()
        },
        None,
        None,
    );
    if let Some(winner) = winner {
        after_combat_won(state, winner, opponent_of(winner))?;
        if state.phase == Phase::Finished {
            return Ok(());
        }
        // Dacxive Animators
        if has_tech(state, winner, &["dxa"]) {
            add_units(&mut state.planets.get_mut(planet.as_str()).unwrap().units, winner, UnitType::Infantry, 1, 0);
            log(state, format!("Dacxive Animators placed 1 infantry on {planet}."), LogExtra::player(winner));
        }
    }
    next_ground_combat(state)
}

/// Harrow: at the end of each round of ground combat, the L1Z1X ships in the
/// system bombard their opponent's ground forces on the planet.
fn harrow(state: &mut GameState, attacker: PlayerId, defender: PlayerId, planet: &str) -> Result<()> {
    let key = tac(state).system;
    for id in [attacker, defender] {
        if !owns_ability(state, id, "harrow") {
            continue;
        }
        let opponent = if id == attacker { defender } else { attacker };
        if !has_ground_forces(planet_group(state, planet, opponent)) {
            continue;
        }
        if is_shielded(state, planet, id)? {
            continue;
        }
        if conventions_of_war(state) && planet_traits(state, planet).contains(&PlanetTrait::Cultural) {
            continue;
        }
        let shooters = shooters_in(state, id, system_of(state, key)?.space.get(&id), Ability::Bombardment, any_unit);
        if shooters.is_empty() {
            continue;
        }
        let result = roll_unit_ability(state, id, &shooters, Ability::Bombardment, &RollOptions::default());
        let hits = result.hits;
        let text = format!("Harrow: {} bombarded {planet}: {}.", player_name(state, id), plural(hits, "hit"));
        log(state, text, LogExtra { player: Some(id), rolls: Some(result.rolls), ..Default::default() });
        queue_hits(
            state,
            vec![hits_prompt(opponent, hits, HitSource::Bombardment, key, Some(planet.to_string()), id, None)],
        );
    }
    Ok(())
}

fn establish_control(state: &mut GameState) -> Result<()> {
    let tactical = tac(state);
    let id = tactical.player;
    let key = tactical.system;
    system_of(state, key)?;
    for name in tactical.invaded.clone() {
        // Naalu fighters return to space after the combat.
        let fighters = count_of(planet_group(state, &name, id), UnitType::Fighter);
        if fighters > 0 {
            remove_units(&mut state.planets.get_mut(name.as_str()).unwrap().units, id, UnitType::Fighter, fighters, true)?;
            add_units(&mut state.systems.get_mut(&key).unwrap().space, id, UnitType::Fighter, fighters, 0);
        }
        let planet = &state.planets[name.as_str()];
        let owners: Vec<PlayerId> = planet
            .units
            .iter()
            .filter(|(&owner, group)| has_ground_forces_for(state, owner, Some(group)))
            .map(|(&owner, _)| owner)
            .collect();
        if owners.contains(&id) && owners.iter().all(|&owner| owner == id) && planet.controller != Some(id) {
            gain_control(state, id, &name, GainControlOptions::default())?;
            // Taking a planet can win the game (the Shard of the Throne).
            if state.phase == Phase::Finished {
                return Ok(());
            }
            if let Some(tactical) = state.tactical.as_mut() {
                tactical.gained.get_or_insert_with(Vec::new).push(name.clone());
            }
        }
        let owners: Vec<PlayerId> = state.planets[name.as_str()].units.keys().copied().collect();
        for owner in owners {
            check_elimination(state, owner);
        }
    }
    start_production(state)
}

// --- Production -------------------------------------------------------------

fn start_production(state: &mut GameState) -> Result<()> {
    let tactical = tac_mut(state);
    tactical.step = TacticalStep::Production;
    let (key, player) = (tactical.system, tactical.player);
    if production_capacity(state, key, player, CapacityOptions::default())? == 0 {
        return finish_tactical(state);
    }
    open_window(
        state,
        WindowId::ProductionStart,
        WindowContext { system: Some(key), player: Some(player), ..Default::default() },
        None,
        None,
    );
    Ok(())
}

pub fn produce_units(state: &mut GameState, id: PlayerId, units: &[ProductionOrder], payment: &Payment) -> Result<()> {
    let tactical = tactical_of(state, id)?;
    ensure(tactical.step == TacticalStep::Production, "It is not the production step.")?;
    let key = tactical.system;
    if units.iter().any(|u| u.count > 0) {
        let options = production_options(state, id);
        produce(
            state,
            id,
            key,
            units,
            payment,
            ProduceOptions { discount: Some(options.discount), free: options.free, ..Default::default() },
        )?;
    }
    finish_tactical(state)
}

fn finish_tactical(state: &mut GameState) -> Result<()> {
    let tactical = tac(state).clone();
    let id = tactical.player;
    let key = tactical.system;
    let name = player_of(state, id)?.name.clone();
    system_of(state, key)?;
    state.tactical = None;
    state.actions_this_turn += 1;
    // Reclamation
    let mecatol_flag = format!("mecatol:{id}");
    if tactical.flags.as_ref().is_some_and(|f| f.contains(&mecatol_flag))
        && owns_ability(state, id, "reclamation")
        && state.planets.get(MECATOL_REX).is_some_and(|p| p.controller == Some(id))
    {
        for kind in [UnitType::Pds, UnitType::Spacedock] {
            if units_available(state, id, kind) > 0 {
                add_units(&mut state.planets.get_mut(MECATOL_REX).unwrap().units, id, kind, 1, 0);
            }
        }
        log(state, format!("Reclamation: {name} built on Mecatol Rex."), LogExtra::player(id));
    }
    open_window(
        state,
        WindowId::AfterTacticalAction,
        WindowContext { player: Some(id), system: Some(key), ..Default::default() },
        None,
        None,
    );
    after_action(state, id);
    // Dark Energy Tap
    let system = &state.systems[&key];
    if system.frontier && has_tech(state, id, &["det"]) && has_ships(system.space.get(&id)) {
        explore_frontier(state, id, key)?;
    }
    Ok(())
}

// --- Driver -----------------------------------------------------------------

/// Moves the tactical action on once nothing is waiting on a player.
/// Returns true if it changed anything.
pub fn continue_tactical(state: &mut GameState) -> Result<bool> {
    let Some(tactical) = state.tactical.as_ref() else { return Ok(false) };
    if state.phase == Phase::Finished {
        return Ok(false);
    }
    let key = tactical.system;
    match tactical.step {
        TacticalStep::Moved => {
            destroy_blockaded_docks(state, key)?;
            start_space_cannon_offense(state)?;
            Ok(true)
        }
        TacticalStep::SpaceCannonOffense => {
            start_space_combat(state)?;
            Ok(true)
        }
        TacticalStep::SpaceCombat => {
            continue_space_combat(state)?;
            Ok(true)
        }
        TacticalStep::Commit => {
            // Reached after bombardment hits are assigned; wait for the landing
            // unless there is nothing to land.
            if !can_commit(state)? {
                start_production(state)?;
                return Ok(true);
            }
            Ok(false)
        }
        TacticalStep::Bombardment => {
            // Bombard, or move on once there is nothing to bombard.
            if !can_bombard(state)? {
                start_commit(state)?;
                return Ok(true);
            }
            Ok(false)
        }
        TacticalStep::Committed => {
            start_space_cannon_defense(state);
            Ok(true)
        }
        TacticalStep::SpaceCannonDefense => {
            next_ground_combat(state)?;
            Ok(true)
        }
        TacticalStep::GroundCombat => {
            continue_ground_combat(state)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}
