//! Port of app/game/bots/plans.ts: candidate moves for the scorer bot.
use std::collections::HashSet;

use indexmap::{IndexMap, IndexSet};

use crate::actions::{
    CargoPickup, GameAction, Landing, ObjectivePayment, PaidResearch, ProductionOrder, Research, ShipMove,
    StrategicPayload, StructurePlacement, StructureType, TokenPayment, WarfareProduction,
};
use crate::bots::planner::sign;
use crate::bots::value::js_min;
use crate::data::{is_ground_force, is_ship, objectives_by_id, ObjectivePhase};
use crate::engine::board::{
    adjacent_systems, controlled_planets, find_route, is_home_system, move_rules_for, non_fighter_ships,
    other_ship_owners, planet_influence, planet_resources, systems_with_ships, MoveGroup, MECATOL_REX,
};
use crate::engine::economy::{payment_value, production_capacity, production_cost, CapacityOptions, Currency};
use crate::engine::helpers::{
    count_of, tokens_on_board, total_tokens, unit_of, unit_types, units_available, COMMAND_TOKEN_LIMIT,
};
use crate::engine::objectives::{objective_progress, objective_status, scorable_objectives, Cost, Met};
use crate::engine::odds::{space_combat_odds, OddsOptions, OddsSide};
use crate::engine::payment::find_payment;
use crate::engine::strategic::{fleet_pool_limit, strategy_kind};
use crate::engine::technology::{missing_prerequisites, researchable_technologies};
use crate::state::{
    CommandPools, GameState, Payment, PlayerId, SystemKey, SystemState, UnitCounts, UnitGroup, UnitStack,
    UnitType,
};
use crate::util::js::locale_compare;

/// Stands for JavaScript's `Infinity` in cargo counts.
const INF: i32 = i32::MAX;
const CUSTODIANS_COST: i32 = 6;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TokenTargets {
    pub fleet: f64,
    pub strategy: f64,
}
pub const DEFAULT_TOKEN_TARGETS: TokenTargets = TokenTargets { fleet: 4.0, strategy: 1.0 };

fn no_payment() -> Payment {
    Payment { planets: vec![], trade_goods: 0 }
}

fn ground_forces(group: Option<&UnitGroup>) -> i32 {
    count_of(group, UnitType::Infantry) + count_of(group, UnitType::Mech)
}

fn worth_of(state: &GameState, planet: &str) -> i32 {
    planet_resources(state, planet) + planet_influence(state, planet)
}

// --- Payments ---------------------------------------------------------------

fn after_spending(state: &GameState, id: PlayerId, payment: &Payment) -> GameState {
    let mut next = state.clone();
    for name in &payment.planets {
        next.planets.get_mut(name).expect("planet").exhausted = true;
    }
    next.players.get_mut(&id).unwrap().trade_goods -= payment.trade_goods;
    next
}

fn nonzero(v: Option<i32>) -> Option<i32> {
    v.filter(|&v| v != 0)
}

pub fn objective_payment(state: &GameState, id: PlayerId, cost: &Cost) -> Option<ObjectivePayment> {
    let player = &state.players[&id];
    let mut payment = ObjectivePayment::default();
    let mut owned: Option<GameState> = None;
    if let Some(tg) = nonzero(cost.trade_goods) {
        if player.trade_goods < tg {
            return None;
        }
        payment.trade_goods = Some(tg);
        owned = Some(after_spending(state, id, &Payment { planets: vec![], trade_goods: tg }));
    }
    for currency in [Currency::Resources, Currency::Influence] {
        let amount = if currency == Currency::Resources { cost.resources } else { cost.influence };
        let Some(amount) = nonzero(amount) else { continue };
        let current = owned.as_ref().unwrap_or(state);
        let paid = find_payment(current, id, amount, currency)?;
        let next = after_spending(current, id, &paid);
        if currency == Currency::Resources {
            payment.resources = Some(paid);
        } else {
            payment.influence = Some(paid);
        }
        owned = Some(next);
    }
    if let Some(tokens) = nonzero(cost.tokens) {
        let strategy = tokens.min(player.pools.strategy);
        let tactic = tokens - strategy;
        if tactic > player.pools.tactic {
            return None;
        }
        payment.tokens = Some(TokenPayment { tactic, strategy });
    }
    if let Some(n) = nonzero(cost.action_cards) {
        if (player.action_cards.len() as i32) < n {
            return None;
        }
        payment.action_cards = Some(player.action_cards[..n as usize].to_vec());
    }
    if let Some(n) = nonzero(cost.relic_fragments) {
        if (player.relic_fragments.len() as i32) < n {
            return None;
        }
        payment.relic_fragments = Some(player.relic_fragments[..n as usize].to_vec());
    }
    Some(payment)
}

#[derive(Debug, Clone)]
pub struct ScoringOption {
    pub objective: String,
    pub points: i32,
    pub payment: Option<ObjectivePayment>,
}

pub fn scoring_options(state: &GameState, id: PlayerId, phase: ObjectivePhase) -> Vec<ScoringOption> {
    let mut options = Vec::new();
    for objective in scorable_objectives(state, id, phase) {
        let status = objective_status(state, id, &objective);
        if status.met != Met::Bool(true) {
            continue;
        }
        let points = objectives_by_id().get(objective.as_str()).map_or(1, |d| d.points);
        let Some(cost) = &status.cost else {
            options.push(ScoringOption { objective, points, payment: None });
            continue;
        };
        if let Some(payment) = objective_payment(state, id, cost) {
            options.push(ScoringOption { objective, points, payment: Some(payment) });
        }
    }
    options.sort_by(|a, b| b.points.cmp(&a.points));
    options
}

pub fn scoring_actions(state: &GameState, id: PlayerId) -> Vec<GameAction> {
    let secrets = &state.players[&id].secret_objectives;
    let options = scoring_options(state, id, ObjectivePhase::Status);
    let mut publics: Vec<Option<&ScoringOption>> =
        options.iter().filter(|o| !secrets.contains(&o.objective)).map(Some).collect();
    publics.push(None);
    let mut secret_options: Vec<Option<&ScoringOption>> =
        options.iter().filter(|o| secrets.contains(&o.objective)).map(Some).collect();
    secret_options.push(None);
    let mut pairs: Vec<(Option<&ScoringOption>, Option<&ScoringOption>)> =
        publics.iter().flat_map(|&p| secret_options.iter().map(move |&s| (p, s))).collect();
    let pts = |o: Option<&ScoringOption>| o.map_or(0, |o| o.points);
    pairs.sort_by(|a, b| (pts(b.0) + pts(b.1)).cmp(&(pts(a.0) + pts(a.1))));
    pairs
        .into_iter()
        .map(|(public, secret)| GameAction::ScoreObjectives {
            public_objective: public.map(|o| o.objective.clone()),
            secret_objective: secret.map(|o| o.objective.clone()),
            payment: if public.is_some() {
                public.and_then(|o| o.payment.clone())
            } else {
                secret.and_then(|o| o.payment.clone())
            },
            secret_payment: if public.is_some() { secret.and_then(|o| o.payment.clone()) } else { None },
        })
        .collect()
}

// --- Command tokens ---------------------------------------------------------

pub fn pools_after_gaining(state: &GameState, id: PlayerId, gained: i32, targets: TokenTargets) -> CommandPools {
    let player = &state.players[&id];
    let room = COMMAND_TOKEN_LIMIT - total_tokens(player) - tokens_on_board(state, id);
    let received = 0.max(gained.min(room));
    let mut pools = player.pools.clone();
    let fleet_target = js_min(targets.fleet, fleet_pool_limit(state) as f64);
    for _ in 0..received {
        if (pools.strategy as f64) < targets.strategy {
            pools.strategy += 1;
        } else if (pools.fleet as f64) < fleet_target {
            pools.fleet += 1;
        } else {
            pools.tactic += 1;
        }
    }
    let limit = fleet_pool_limit(state);
    if pools.fleet > limit {
        pools.tactic += pools.fleet - limit;
        pools.fleet = limit;
    }
    pools
}

// --- Objectives aimed for ---------------------------------------------------

pub const DEFAULT_AIM: f64 = 1.0;
const TECH_OBJECTIVE_BONUS: f64 = 4.0;
const SYSTEM_OBJECTIVE_BONUS: f64 = 6.0;

fn measured_objectives(state: &GameState, id: PlayerId) -> Vec<String> {
    scorable_objectives(state, id, ObjectivePhase::Status)
        .into_iter()
        .filter(|o| objective_progress(state, id, o).is_some())
        .collect()
}

fn fraction(state: &GameState, id: PlayerId, objective: &str) -> f64 {
    let progress = objective_progress(state, id, objective).unwrap();
    js_min(1.0, progress.have as f64 / progress.need as f64)
}

/// `progressGain(before, after, ...)`, with `after` built and undone by the caller.
fn progress_gain(before: &GameState, after: &GameState, id: PlayerId, objectives: &[String]) -> f64 {
    let mut gain = 0.0;
    for objective in objectives {
        let points = objectives_by_id().get(objective.as_str()).map_or(1, |d| d.points) as f64;
        gain += points * (fraction(after, id, objective) - fraction(before, id, objective));
    }
    gain
}

/// Applies `withShipIn` to a scratch copy, returning what to restore.
fn add_ship_in(scratch: &mut GameState, id: PlayerId, key: SystemKey) -> Option<UnitGroup> {
    let system = scratch.systems.get_mut(&key).unwrap();
    let original = system.space.get(&id).cloned();
    let mut group = original.clone().unwrap_or_default();
    let stack = group.get(&UnitType::Destroyer).cloned().unwrap_or(UnitStack { count: 0, damaged: 0, galvanized: None });
    group.insert(UnitType::Destroyer, UnitStack { count: stack.count + 1, ..stack });
    system.space.insert(id, group);
    original
}

fn restore_space(scratch: &mut GameState, id: PlayerId, key: SystemKey, original: Option<UnitGroup>) {
    let system = scratch.systems.get_mut(&key).unwrap();
    match original {
        Some(g) => {
            system.space.insert(id, g);
        }
        None => {
            system.space.remove(&id);
        }
    }
}

// --- Technology -------------------------------------------------------------

pub fn technology_choices(state: &GameState, id: PlayerId, aim: f64) -> Vec<String> {
    let aimed = if aim != 0.0 { measured_objectives(state, id) } else { vec![] };
    let mut scratch: Option<GameState> = None;
    let mut scored: Vec<(String, f64)> = researchable_technologies(state, id)
        .into_iter()
        .filter(|tech| missing_prerequisites(state, id, &tech.id).is_empty())
        .map(|tech| {
            let gain = if aimed.is_empty() {
                0.0
            } else {
                let s = scratch.get_or_insert_with(|| state.clone());
                s.players.get_mut(&id).unwrap().technologies.push(tech.id.clone());
                let g = progress_gain(state, s, id, &aimed);
                s.players.get_mut(&id).unwrap().technologies.pop();
                g
            };
            let score = (tech.prerequisites.len() as f64 - if tech.unit_upgrade { 0.5 } else { 0.0 })
                + aim * TECH_OBJECTIVE_BONUS * gain;
            (tech.id.clone(), score)
        })
        .collect();
    scored.sort_by(|a, b| sign(b.1 - a.1).then_with(|| locale_compare(&a.0, &b.0)));
    scored.into_iter().map(|(id, _)| id).collect()
}

// --- Tactical actions -------------------------------------------------------

#[derive(Debug, Clone)]
pub struct LandingTarget {
    pub planet: String,
    pub required: i32,
    pub custodians: Option<Payment>,
}

pub fn landing_targets(state: &GameState, id: PlayerId, key: SystemKey) -> Vec<LandingTarget> {
    let mut targets = Vec::new();
    for name in &state.systems[&key].planets {
        let planet = &state.planets[name];
        if planet.controller == Some(id) {
            continue;
        }
        let mut custodians = None;
        if name == MECATOL_REX && state.custodians {
            custodians = find_payment(state, id, CUSTODIANS_COST, Currency::Influence);
            if custodians.is_none() {
                continue;
            }
        }
        let others = state.seating.iter().filter(|&&o| o != id);
        let defenders: i32 = others.clone().fold(0, |sum, o| sum + ground_forces(planet.units.get(o)));
        let structures = others.clone().any(|o| count_of(planet.units.get(o), UnitType::Pds) > 0);
        let required = 1 + defenders * 2 + if structures { 1 } else { 0 };
        targets.push(LandingTarget { planet: name.clone(), required, custodians });
    }
    let rank = |t: &LandingTarget| (if t.custodians.is_some() { 20 } else { 0 }) + worth_of(state, &t.planet);
    targets.sort_by(|a, b| rank(b).cmp(&rank(a)));
    targets
}

/// `tacticalTargets`' default `attackLimit`.
pub const ATTACK_TARGETS: i32 = 3;
pub const MIN_ATTACK_ODDS: f64 = 0.6;
const COMFORTABLE_ODDS: f64 = 0.9;
const ESCORT_ORDER: [UnitType; 4] = [UnitType::Destroyer, UnitType::Cruiser, UnitType::Carrier, UnitType::Dreadnought];

pub fn tactical_targets(
    state: &GameState,
    id: PlayerId,
    limit: i32,
    attack_limit: i32,
    min_odds: f64,
    aim: f64,
) -> Vec<SystemKey> {
    let mut candidates: IndexSet<SystemKey> = IndexSet::new();
    for planet in state.planets.values() {
        if count_of(planet.units.get(&id), UnitType::Spacedock) > 0 {
            candidates.insert(planet.system);
        }
    }
    for system in systems_with_ships(state, id) {
        candidates.insert(system.key);
        for near in adjacent_systems(state, system.key, None) {
            candidates.insert(near);
            for far in adjacent_systems(state, near, None) {
                candidates.insert(far);
            }
        }
    }
    let mut peaceful: Vec<(SystemKey, f64)> = Vec::new();
    let mut attacks: Vec<(SystemKey, f64)> = Vec::new();
    let aimed = if aim != 0.0 { measured_objectives(state, id) } else { vec![] };
    let mut scratch: Option<GameState> = None;
    for key in candidates {
        let Some(system) = state.systems.get(&key) else { continue };
        if !system.on_board || system.command_tokens.contains(&id) {
            continue;
        }
        let gain = if aimed.is_empty() {
            0.0
        } else {
            let s = scratch.get_or_insert_with(|| state.clone());
            let original = add_ship_in(s, id, key);
            let g = progress_gain(state, s, id, &aimed);
            restore_space(s, id, key, original);
            g
        };
        let mut score = 0.1 + aim * SYSTEM_OBJECTIVE_BONUS * f64::max(0.0, gain);
        for target in landing_targets(state, id, key) {
            score += (1 + worth_of(state, &target.planet) + if target.custodians.is_some() { 20 } else { 0 }) as f64;
        }
        if other_ship_owners(system, id).is_empty() {
            if production_capacity(state, key, id, CapacityOptions::default()).expect("system") > 0 {
                score += 1000.0;
            }
            peaceful.push((key, score));
            continue;
        }
        if attack_limit == 0 {
            continue;
        }
        let Some(plan) = attack_plan(state, id, key, min_odds) else { continue };
        let enemy = other_ship_owners(system, id)[0];
        attacks.push((key, score + plan.odds * fleet_worth(state, enemy, system.space.get(&enemy))));
    }
    let best = |mut list: Vec<(SystemKey, f64)>, count: i32| -> Vec<SystemKey> {
        list.sort_by(|a, b| sign(b.1 - a.1).then_with(|| a.0.cmp(&b.0)));
        list.into_iter().take(count.max(0) as usize).map(|s| s.0).collect()
    };
    let mut result = best(peaceful, limit);
    result.extend(best(attacks, attack_limit));
    result
}

fn threatened_by(state: &GameState, id: PlayerId, key: SystemKey) -> bool {
    std::iter::once(key)
        .chain(adjacent_systems(state, key, None))
        .any(|near| !other_ship_owners(&state.systems[&near], id).is_empty())
}

fn fleet_worth(state: &GameState, owner: PlayerId, group: Option<&UnitGroup>) -> f64 {
    unit_types(group).into_iter().fold(0.0, |sum, kind| {
        let unit = unit_of(state, owner, kind);
        let cost = unit.as_ref().and_then(|u| u.cost).unwrap_or(0) as f64;
        let ppc = unit.as_ref().map_or(0, |u| u.produced_per_cost);
        sum + (cost / (if ppc == 0 { 1 } else { ppc }) as f64) * count_of(group, kind) as f64
    })
}

struct Origin<'a> {
    origin: &'a SystemState,
    movers: Vec<UnitType>,
}

fn origins_for<'a>(state: &'a GameState, id: PlayerId, target: SystemKey) -> Vec<Origin<'a>> {
    let mut list: Vec<(Origin<'a>, usize)> = systems_with_ships(state, id)
        .into_iter()
        .filter(|o| o.key != target && !o.command_tokens.contains(&id))
        .map(|origin| {
            let rules = move_rules_for(state, id, target, &MoveGroup { origin: Some(origin.key), ships: None });
            let mut movers = Vec::new();
            let mut distance = usize::MAX;
            for kind in unit_types(origin.space.get(&id)) {
                if !(is_ship(kind) && kind != UnitType::Fighter) {
                    continue;
                }
                let movement = unit_of(state, id, kind).and_then(|u| u.movement).unwrap_or(0);
                if movement == 0 {
                    continue;
                }
                if let Some(route) = find_route(state, origin.key, movement, &rules) {
                    movers.push(kind);
                    distance = distance.min(route.path.len());
                }
            }
            (Origin { origin, movers }, distance)
        })
        .filter(|(o, _)| !o.movers.is_empty())
        .collect();
    list.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.origin.key.cmp(&b.0.origin.key)));
    list.into_iter().map(|(o, _)| o).collect()
}

fn load_cargo(state: &GameState, id: PlayerId, origin: &SystemState, room: i32, needed: i32) -> (Vec<CargoPickup>, i32) {
    let mut cargo = Vec::new();
    let mut loaded = 0;
    let mut take = |units: Option<&UnitGroup>, limit: i32, planet: Option<&String>, loaded: &mut i32| {
        let amount = limit.min(room - *loaded).min(needed - *loaded);
        if amount <= 0 {
            return;
        }
        let infantry = amount.min(count_of(units, UnitType::Infantry));
        let mut lifted = UnitCounts::new();
        if infantry != 0 {
            lifted.insert(UnitType::Infantry, infantry);
        }
        if amount - infantry != 0 {
            lifted.insert(UnitType::Mech, amount - infantry);
        }
        cargo.push(CargoPickup { system: origin.key, planet: planet.cloned(), units: lifted });
        *loaded += amount;
    };
    let space = origin.space.get(&id);
    take(space, ground_forces(space), None, &mut loaded);
    let threatened = threatened_by(state, id, origin.key);
    for name in &origin.planets {
        let units = state.planets[name].units.get(&id);
        let keep = if threatened && count_of(units, UnitType::Spacedock) + count_of(units, UnitType::Pds) > 0 { 1 } else { 0 };
        take(units, 0.max(ground_forces(units) - keep), Some(name), &mut loaded);
    }
    (cargo, loaded)
}

fn ships_only(group: Option<&UnitGroup>) -> UnitCounts {
    unit_types(group).into_iter().filter(|&t| is_ship(t)).map(|t| (t, count_of(group, t))).collect()
}

fn damaged_of(group: Option<&UnitGroup>) -> UnitCounts {
    unit_types(group)
        .into_iter()
        .filter_map(|t| {
            let d = group.and_then(|g| g.get(&t)).map_or(0, |s| s.damaged);
            (d > 0).then_some((t, d))
        })
        .collect()
}

fn strength(state: &GameState, id: PlayerId, kind: UnitType) -> i32 {
    let Some(unit) = unit_of(state, id, kind) else { return 0 };
    let Some(combat) = unit.combat.filter(|&c| c != 0) else { return 0 };
    (11 - combat) * unit.combat_dice.unwrap_or(1) + if unit.sustain_damage == Some(true) { 4 } else { 0 }
}

pub struct AttackPlan {
    pub moves: Vec<ShipMove>,
    pub cargo: Vec<CargoPickup>,
    pub odds: f64,
    pub capacity: IndexMap<SystemKey, i32>,
}

pub fn attack_plan(state: &GameState, id: PlayerId, target: SystemKey, min_odds: f64) -> Option<AttackPlan> {
    let destination = &state.systems[&target];
    let enemies = other_ship_owners(destination, id);
    if enemies.len() != 1 {
        return None;
    }
    let enemy = &state.players[&enemies[0]];
    let player = &state.players[&id];
    let enemy_space = destination.space.get(&enemy.id);
    let mut support = UnitCounts::new();
    support.insert(
        UnitType::Pds,
        destination.planets.iter().fold(0, |sum, name| sum + count_of(state.planets[name].units.get(&enemy.id), UnitType::Pds)),
    );
    let defender = OddsSide {
        faction: enemy.faction,
        technologies: Some(enemy.technologies.clone()),
        units: ships_only(enemy_space),
        damaged: Some(damaged_of(enemy_space)),
        support: Some(support),
    };

    let mut pool: Vec<(&SystemState, UnitType, i32)> = Vec::new();
    for o in origins_for(state, id, target) {
        for &kind in &o.movers {
            for _ in 0..count_of(o.origin.space.get(&id), kind) {
                pool.push((o.origin, kind, strength(state, id, kind)));
            }
        }
    }
    pool.retain(|u| u.2 > 0);
    pool.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.key.cmp(&b.0.key)));

    let mut chosen: IndexMap<SystemKey, (&SystemState, UnitCounts)> = IndexMap::new();
    let mut fleet_room = player.pools.fleet;
    let mut odds = 0.0;
    let mut plan: Option<AttackPlan> = None;
    let options = OddsOptions { expansions: Some(state.options.expansions.clone()), nebula: None };
    for (origin, kind, _) in pool {
        if fleet_room <= 0 {
            break;
        }
        fleet_room -= 1;
        let entry = chosen.entry(origin.key).or_insert_with(|| (origin, UnitCounts::new()));
        *entry.1.entry(kind).or_insert(0) += 1;

        let mut moves = Vec::new();
        let mut cargo = Vec::new();
        let mut capacity = IndexMap::new();
        let mut attacker = UnitCounts::new();
        for (origin, ships) in chosen.values() {
            let room = ships
                .iter()
                .fold(0, |sum, (&t, &count)| sum + unit_of(state, id, t).and_then(|u| u.capacity).unwrap_or(0) * count);
            let fighters = room.min(count_of(origin.space.get(&id), UnitType::Fighter));
            moves.push(ShipMove { from: origin.key, ships: ships.clone(), path: None, gravity_drive: None });
            if fighters > 0 {
                let mut units = UnitCounts::new();
                units.insert(UnitType::Fighter, fighters);
                cargo.push(CargoPickup { system: origin.key, planet: None, units });
            }
            capacity.insert(origin.key, room - fighters);
            let mut all = ships.clone();
            all.insert(UnitType::Fighter, fighters);
            for (t, count) in all {
                *attacker.entry(t).or_insert(0) += count;
            }
        }
        odds = space_combat_odds(
            &OddsSide {
                faction: player.faction,
                technologies: Some(player.technologies.clone()),
                units: attacker,
                damaged: None,
                support: None,
            },
            &defender,
            &options,
        )
        .attacker_wins;
        plan = Some(AttackPlan { moves, cargo, odds, capacity });
        if odds >= COMFORTABLE_ODDS {
            break;
        }
    }
    plan.filter(|_| odds >= min_odds)
}

pub fn movement_for(state: &GameState, id: PlayerId, min_odds: f64) -> GameAction {
    let none = GameAction::MoveShips { moves: vec![], cargo: vec![] };
    let target = state.tactical.as_ref().unwrap().system;
    let destination = &state.systems[&target];
    let player = &state.players[&id];
    let wanted = landing_targets(state, id, target).iter().fold(0, |sum, t| sum + t.required);
    let mut needed = 0.max(wanted - ground_forces(destination.space.get(&id)));
    let mut moves = Vec::new();
    let mut cargo = Vec::new();

    if !other_ship_owners(destination, id).is_empty() {
        let Some(plan) = attack_plan(state, id, target, min_odds) else { return none };
        cargo.extend(plan.cargo.iter().cloned());
        for m in &plan.moves {
            let origin = &state.systems[&m.from];
            let (load, loaded) =
                load_cargo(state, id, origin, plan.capacity.get(&m.from).copied().unwrap_or(0), needed);
            cargo.extend(load);
            needed -= loaded;
        }
        return GameAction::MoveShips { moves: plan.moves, cargo };
    }

    let mut fleet_room = player.pools.fleet - non_fighter_ships(state, target, id).expect("system");
    let origins = origins_for(state, id, target);
    if wanted == 0 {
        if let Some(nearest) = origins.first() {
            if fleet_room > 0 {
                let kind =
                    ESCORT_ORDER.iter().copied().find(|t| nearest.movers.contains(t)).unwrap_or(nearest.movers[0]);
                let mut ships = UnitCounts::new();
                ships.insert(kind, 1);
                moves.push(ShipMove { from: nearest.origin.key, ships, path: None, gravity_drive: None });
            }
        }
        return GameAction::MoveShips { moves, cargo };
    }

    for Origin { origin, movers } in &origins {
        if needed <= 0 || fleet_room <= 0 {
            break;
        }
        let available = load_cargo(state, id, origin, INF, INF).1;
        if available == 0 {
            continue;
        }
        let in_space = ground_forces(origin.space.get(&id));
        let mut carriers: Vec<(UnitType, i32)> = movers
            .iter()
            .map(|&t| (t, unit_of(state, id, t).and_then(|u| u.capacity).unwrap_or(0)))
            .filter(|c| c.1 > 0)
            .collect();
        carriers.sort_by(|a, b| b.1.cmp(&a.1));
        let mut ships = UnitCounts::new();
        let mut capacity = 0;
        let goal = needed.min(available).max(in_space);
        for (kind, each) in carriers {
            let mut count = count_of(origin.space.get(&id), kind);
            while count > 0 && capacity < goal && fleet_room > 0 {
                *ships.entry(kind).or_insert(0) += 1;
                capacity += each;
                count -= 1;
                fleet_room -= 1;
            }
        }
        if capacity == 0 {
            continue;
        }
        moves.push(ShipMove { from: origin.key, ships, path: None, gravity_drive: None });
        let (load, loaded) = load_cargo(state, id, origin, capacity, needed.max(in_space));
        cargo.extend(load);
        needed -= loaded;
    }
    GameAction::MoveShips { moves, cargo }
}

/// Every ship that can reach the activated system from the nearest
/// `max_origins` systems moves there (within the fleet pool), carrying all
/// the ground forces it can, then fighters: the all-in alternatives to
/// `movement_for` for the scorer's turn search.
pub fn movement_all(state: &GameState, id: PlayerId, max_origins: usize) -> GameAction {
    let target = state.tactical.as_ref().unwrap().system;
    let player = &state.players[&id];
    let mut fleet_room = player.pools.fleet - non_fighter_ships(state, target, id).expect("system");
    let mut moves = Vec::new();
    let mut cargo = Vec::new();
    for Origin { origin, movers } in origins_for(state, id, target).iter().take(max_origins) {
        if fleet_room <= 0 {
            break;
        }
        let mut ships = UnitCounts::new();
        let mut capacity = 0;
        for &kind in movers {
            let each = unit_of(state, id, kind).and_then(|u| u.capacity).unwrap_or(0);
            let mut count = count_of(origin.space.get(&id), kind);
            while count > 0 && fleet_room > 0 {
                *ships.entry(kind).or_insert(0) += 1;
                capacity += each;
                count -= 1;
                fleet_room -= 1;
            }
        }
        if ships.is_empty() {
            continue;
        }
        moves.push(ShipMove { from: origin.key, ships, path: None, gravity_drive: None });
        let (load, loaded) = load_cargo(state, id, origin, capacity, INF);
        cargo.extend(load);
        let fighters = (capacity - loaded).min(count_of(origin.space.get(&id), UnitType::Fighter));
        if fighters > 0 {
            let mut units = UnitCounts::new();
            units.insert(UnitType::Fighter, fighters);
            cargo.push(CargoPickup { system: origin.key, planet: None, units });
        }
    }
    GameAction::MoveShips { moves, cargo }
}

pub fn landing_for(state: &GameState, id: PlayerId) -> GameAction {
    let key = state.tactical.as_ref().unwrap().system;
    let space = state.systems[&key].space.get(&id);
    let mut infantry = count_of(space, UnitType::Infantry);
    let mut mechs = count_of(space, UnitType::Mech);
    let mut landings = Vec::new();
    let mut custodians = None;
    for target in landing_targets(state, id, key) {
        if infantry + mechs < target.required {
            continue;
        }
        let from_infantry = infantry.min(target.required);
        let from_mechs = target.required - from_infantry;
        infantry -= from_infantry;
        mechs -= from_mechs;
        let mut units = UnitCounts::new();
        if from_infantry != 0 {
            units.insert(UnitType::Infantry, from_infantry);
        }
        if from_mechs != 0 {
            units.insert(UnitType::Mech, from_mechs);
        }
        landings.push(Landing { planet: target.planet.clone(), units });
        if target.custodians.is_some() {
            custodians = target.custodians;
        }
    }
    GameAction::CommitGroundForces { landings, custodians, influence: None }
}

// --- Production -------------------------------------------------------------

const PRODUCTION_PLANS: [&[UnitType]; 5] = [
    &[UnitType::Carrier, UnitType::Infantry],
    &[UnitType::Infantry],
    &[UnitType::Dreadnought, UnitType::Infantry],
    &[UnitType::Carrier, UnitType::Dreadnought, UnitType::Cruiser, UnitType::Destroyer, UnitType::Infantry],
    &[UnitType::Cruiser, UnitType::Destroyer],
];

#[derive(Debug, Clone)]
pub struct ProductionBundle {
    pub units: Vec<ProductionOrder>,
    pub payment: Payment,
}

pub fn production_bundles(state: &GameState, id: PlayerId, key: SystemKey, docks_only: bool) -> Vec<ProductionBundle> {
    let mut bundles = vec![ProductionBundle { units: vec![], payment: no_payment() }];
    let capacity =
        production_capacity(state, key, id, CapacityOptions { docks_only, ..Default::default() }).expect("system");
    if capacity == 0 {
        return bundles;
    }
    let player = &state.players[&id];
    let budget = controlled_planets(state, id)
        .into_iter()
        .filter(|p| !p.exhausted)
        .fold(0, |sum, p| sum + planet_resources(state, &p.name))
        + player.trade_goods;
    let ship_room = player.pools.fleet - non_fighter_ships(state, key, id).expect("system");
    let landing = state.systems[&key].planets.iter().find(|n| state.planets[*n].controller == Some(id)).cloned();

    let mut seen: HashSet<String> = HashSet::new();
    for plan in PRODUCTION_PLANS {
        for share in [0.5, 1.0] {
            let mut counts: IndexMap<UnitType, i32> = IndexMap::new();
            let mut built = 0;
            let mut ships = 0;
            let mut progress = true;
            while progress {
                progress = false;
                for &kind in plan {
                    let Some(unit) = unit_of(state, id, kind) else { continue };
                    if unit.cost.unwrap_or(0) == 0 {
                        continue;
                    }
                    let step = if is_ground_force(kind) || kind == UnitType::Fighter { unit.produced_per_cost } else { 1 };
                    let count = counts.get(&kind).copied().unwrap_or(0) + step;
                    if built + step > capacity {
                        continue;
                    }
                    if is_ground_force(kind) && landing.is_none() {
                        continue;
                    }
                    if is_ship(kind) && ships + 1 > ship_room {
                        continue;
                    }
                    if count > units_available(state, id, kind) {
                        continue;
                    }
                    let mut next = counts.clone();
                    next.insert(kind, count);
                    let orders = to_orders(&next, &landing);
                    let Ok(cost) = production_cost(state, id, &orders) else { continue };
                    if cost as f64 > budget as f64 * share {
                        continue;
                    }
                    counts.insert(kind, count);
                    built += step;
                    if is_ship(kind) {
                        ships += 1;
                    }
                    progress = true;
                }
            }
            if counts.is_empty() {
                continue;
            }
            let units = to_orders(&counts, &landing);
            let signature = serde_json::to_string(&units).unwrap();
            if !seen.insert(signature) {
                continue;
            }
            let cost = production_cost(state, id, &units).expect("production cost");
            if let Some(payment) = find_payment(state, id, cost, Currency::Resources) {
                bundles.push(ProductionBundle { units, payment });
            }
        }
    }
    bundles
}

fn to_orders(counts: &IndexMap<UnitType, i32>, landing: &Option<String>) -> Vec<ProductionOrder> {
    counts
        .iter()
        .map(|(&kind, &count)| ProductionOrder {
            unit: kind,
            count,
            planet: if is_ground_force(kind) { landing.clone() } else { None },
        })
        .collect()
}

pub fn production_actions(state: &GameState, id: PlayerId) -> Vec<GameAction> {
    production_bundles(state, id, state.tactical.as_ref().unwrap().system, false)
        .into_iter()
        .map(|b| GameAction::Produce { units: b.units, payment: b.payment })
        .collect()
}

// --- Strategy cards ---------------------------------------------------------

/// `CardValues`: per strategy kind, in `CARD_VALUES` key order.
#[derive(Debug, Clone, PartialEq)]
pub struct CardValues(pub IndexMap<String, f64>);

pub const CARD_KINDS: [&str; 8] =
    ["leadership", "technology", "imperial", "trade", "construction", "politics", "warfare", "diplomacy"];

impl CardValues {
    pub fn get(&self, kind: &str) -> f64 {
        self.0.get(kind).copied().unwrap_or(f64::NAN)
    }
}

pub fn card_values() -> CardValues {
    CardValues(
        CARD_KINDS.iter().zip([6.0, 5.5, 5.0, 5.0, 4.0, 4.0, 3.0, 2.5]).map(|(k, v)| (k.to_string(), v)).collect(),
    )
}

pub fn card_preference(state: &GameState, id: PlayerId, card: &str, values: &CardValues) -> f64 {
    let kind = strategy_kind(card);
    let mut value = values.get(&kind) + state.strategy_card_bonus.get(card).copied().unwrap_or(0) as f64;
    if kind == "imperial" {
        let secrets = &state.players[&id].secret_objectives;
        let publics =
            scoring_options(state, id, ObjectivePhase::Status).into_iter().filter(|o| !secrets.contains(&o.objective)).count();
        if publics > 0 {
            value += 4.0;
        }
        if state.planets.get(MECATOL_REX).is_some_and(|p| p.controller == Some(id)) {
            value += 4.0;
        }
    }
    if kind == "technology" && technology_choices(state, id, DEFAULT_AIM).is_empty() {
        value -= 3.0;
    }
    value
}

fn exhausted_planets_to_ready(state: &GameState, id: PlayerId) -> Vec<String> {
    let mut planets: Vec<&String> =
        controlled_planets(state, id).into_iter().filter(|p| p.exhausted).map(|p| &p.name).collect();
    planets.sort_by(|a, b| worth_of(state, b).cmp(&worth_of(state, a)));
    planets.into_iter().take(2).cloned().collect()
}

fn structure_sites(state: &GameState, id: PlayerId, kind: StructureType) -> Vec<StructurePlacement> {
    let unit = match kind {
        StructureType::Pds => UnitType::Pds,
        StructureType::Spacedock => UnitType::Spacedock,
    };
    if units_available(state, id, unit) <= 0 {
        return vec![];
    }
    let mut planets: Vec<&String> = controlled_planets(state, id)
        .into_iter()
        .filter(|p| count_of(p.units.get(&id), unit) == 0)
        .filter(|p| kind == StructureType::Pds || !is_home_system(&state.systems[&p.system]))
        .map(|p| &p.name)
        .collect();
    planets.sort_by(|a, b| {
        planet_resources(state, b).cmp(&planet_resources(state, a)).then_with(|| locale_compare(a, b))
    });
    planets.into_iter().take(2).map(|p| StructurePlacement { structure: kind, planet: p.clone(), as_mech: None }).collect()
}

fn leadership_spends(state: &GameState, id: PlayerId) -> Vec<(Payment, i32)> {
    let mut spends = Vec::new();
    for amount in [3, 6] {
        let Some(influence) = find_payment(state, id, amount, Currency::Influence) else { continue };
        let tokens = (payment_value(state, Some(&influence), Currency::Influence, true, None) as f64 / 3.0).floor() as i32;
        spends.push((influence, tokens));
    }
    spends
}

const TECHNOLOGY_CANDIDATES: usize = 4;

fn research(technology: &str) -> Research {
    Research {
        technology: technology.to_string(),
        skips: None,
        use_aida: None,
        inheritance: None,
        prophets_tears: None,
        riftmeld: None,
    }
}

fn technology_payload(research: Option<Research>, second: Option<PaidResearch>, payment: Option<Payment>) -> StrategicPayload {
    StrategicPayload::Technology { research, second, payment }
}

fn research_with_second(state: &GameState, id: PlayerId, aim: f64) -> Vec<StrategicPayload> {
    let choices: Vec<String> = technology_choices(state, id, aim).into_iter().take(TECHNOLOGY_CANDIDATES).collect();
    if choices.is_empty() {
        return vec![technology_payload(None, None, None)];
    }
    let mut options: Vec<StrategicPayload> =
        choices.iter().map(|t| technology_payload(Some(research(t)), None, None)).collect();
    if choices.len() >= 2 {
        if let Some(payment) = find_payment(state, id, 6, Currency::Resources) {
            options.push(technology_payload(
                Some(research(&choices[0])),
                Some(PaidResearch { research: research(&choices[1]), payment }),
                None,
            ));
        }
    }
    options
}

pub fn strategic_actions(state: &GameState, id: PlayerId, tokens: TokenTargets, aim: f64) -> Vec<GameAction> {
    let player = &state.players[&id];
    let mut payloads: Vec<StrategicPayload> = Vec::new();
    for held in player.strategy_cards.iter().filter(|c| !c.exhausted) {
        let kind = strategy_kind(&held.id);
        match kind.as_str() {
            "leadership" => {
                payloads.push(StrategicPayload::Leadership {
                    influence: None,
                    pools: pools_after_gaining(state, id, 3, tokens),
                });
                for (influence, n) in leadership_spends(state, id) {
                    payloads.push(StrategicPayload::Leadership {
                        influence: Some(influence),
                        pools: pools_after_gaining(state, id, 3 + n, tokens),
                    });
                }
            }
            "diplomacy" => payloads.push(StrategicPayload::Diplomacy {
                system: Some(player.home),
                ready: exhausted_planets_to_ready(state, id),
            }),
            "politics" => {
                let speaker =
                    if state.speaker != id { id } else { *state.seating.iter().find(|&&o| o != id).unwrap() };
                payloads.push(StrategicPayload::Politics { speaker: Some(speaker) });
            }
            "construction" => {
                let dock = structure_sites(state, id, StructureType::Spacedock).into_iter().next();
                let pds = structure_sites(state, id, StructureType::Pds);
                let c = |structures: Vec<StructurePlacement>| StrategicPayload::Construction {
                    structures,
                    system: None,
                    production: None,
                };
                if let (Some(d), Some(p)) = (&dock, pds.first()) {
                    payloads.push(c(vec![d.clone(), p.clone()]));
                }
                if let Some(d) = &dock {
                    payloads.push(c(vec![d.clone()]));
                }
                if pds.len() >= 2 {
                    payloads.push(c(vec![pds[0].clone(), pds[1].clone()]));
                }
                if let Some(p) = pds.first() {
                    payloads.push(c(vec![p.clone()]));
                }
                payloads.push(c(vec![]));
            }
            "trade" => payloads.push(StrategicPayload::Trade { allow: None }),
            "warfare" => {
                let mut systems: Vec<&SystemState> =
                    state.systems.values().filter(|s| s.command_tokens.contains(&id)).collect();
                let ships = |s: &SystemState| non_fighter_ships(state, s.key, id).expect("system");
                systems.sort_by(|a, b| ships(b).cmp(&ships(a)));
                for system in systems.into_iter().take(3) {
                    payloads.push(StrategicPayload::Warfare { remove_from: Some(system.key), pools: None, production: None });
                }
                payloads.push(StrategicPayload::Warfare { remove_from: None, pools: None, production: None });
            }
            "technology" => payloads.extend(research_with_second(state, id, aim)),
            "imperial" => {
                let publics: Vec<ScoringOption> = scoring_options(state, id, ObjectivePhase::Status)
                    .into_iter()
                    .filter(|o| !player.secret_objectives.contains(&o.objective))
                    .collect();
                for option in publics {
                    payloads.push(StrategicPayload::Imperial { objective: Some(option.objective), payment: option.payment });
                }
                payloads.push(StrategicPayload::Imperial { objective: None, payment: None });
            }
            _ => {}
        }
    }
    payloads.into_iter().map(|payload| GameAction::StrategicAction { payload }).collect()
}

/// `secondaryActions`; `prompt` is the secondary prompt's id and body.
pub fn secondary_actions(
    state: &GameState,
    id: PlayerId,
    prompt_id: i32,
    card: &str,
    tokens: TokenTargets,
    aim: f64,
) -> Vec<GameAction> {
    let kind = strategy_kind(card);
    let mut payloads: Vec<StrategicPayload> = Vec::new();
    match kind.as_str() {
        "leadership" => {
            for (influence, n) in leadership_spends(state, id) {
                if n == 0 {
                    continue;
                }
                payloads.push(StrategicPayload::Leadership {
                    influence: Some(influence),
                    pools: pools_after_gaining(state, id, n, tokens),
                });
            }
        }
        "diplomacy" => {
            payloads.push(StrategicPayload::Diplomacy { system: None, ready: exhausted_planets_to_ready(state, id) })
        }
        "politics" => payloads.push(StrategicPayload::Politics { speaker: None }),
        "trade" => payloads.push(StrategicPayload::Trade { allow: None }),
        "imperial" => payloads.push(StrategicPayload::Imperial { objective: None, payment: None }),
        "construction" => {
            let sites: Vec<StructurePlacement> = structure_sites(state, id, StructureType::Spacedock)
                .into_iter()
                .take(1)
                .chain(structure_sites(state, id, StructureType::Pds).into_iter().take(1))
                .collect();
            for site in sites {
                payloads.push(StrategicPayload::Construction { structures: vec![site], system: None, production: None });
            }
        }
        "warfare" => {
            for bundle in production_bundles(state, id, state.players[&id].home, true) {
                if !bundle.units.is_empty() {
                    payloads.push(StrategicPayload::Warfare {
                        remove_from: None,
                        pools: None,
                        production: Some(WarfareProduction { units: bundle.units, payment: bundle.payment }),
                    });
                }
            }
        }
        "technology" => {
            if let Some(payment) = find_payment(state, id, 4, Currency::Resources) {
                for t in technology_choices(state, id, aim).into_iter().take(TECHNOLOGY_CANDIDATES) {
                    payloads.push(technology_payload(Some(research(&t)), None, Some(payment.clone())));
                }
            }
        }
        _ => {}
    }
    let mut actions = vec![GameAction::ResolveSecondary { prompt_id, payload: None, jae_mir_kan: None }];
    actions.extend(
        payloads.into_iter().map(|p| GameAction::ResolveSecondary { prompt_id, payload: Some(p), jae_mir_kan: None }),
    );
    actions
}

