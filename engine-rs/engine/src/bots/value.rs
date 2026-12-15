//! Port of app/game/bots/value.ts: how good a position is for one player,
//! as a single number. Float operations follow the TypeScript order exactly.
use std::collections::HashMap;

use indexmap::IndexMap;

use crate::data::{objectives_by_id, strategy_cards_by_id, ObjectivePhase};
use crate::engine::board::{
    adjacent_systems, anomalies_of, controlled_planets, is_legendary, is_on_edge, neighbors_of, planet_influence,
    planet_resources, planet_tech_specialties, systems_with_ships, systems_with_units, MECATOL_REX,
};
use crate::engine::control::victory_points;
use crate::engine::helpers::{count_of, unit_of, unit_types};
use crate::engine::objectives::{objective_progress, objective_status, Cost, Met};
use crate::engine::strategic::strategy_kind;
use crate::state::{FactionId, Forces, GameState, PlayerId, SystemKey, UnitType};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Weights {
    pub vp: f64,
    pub objective_met: f64,
    pub objective_progress: f64,
    pub progress_power: f64,
    pub planet_value: f64,
    pub planet: f64,
    pub specialty: f64,
    pub ready: f64,
    pub trade_good: f64,
    pub commodity: f64,
    pub units: f64,
    pub tactic_token: f64,
    pub fleet_token: f64,
    pub strategy_token: f64,
    pub technology: f64,
    pub action_card: f64,
    pub secret: f64,
    pub enemy_units: f64,
    pub home_threat: f64,
    pub extra_progress: f64,
}

/// The weights' TypeScript keys, in `HAND_WEIGHTS` key order.
pub const WEIGHT_KEYS: [&str; 20] = [
    "vp",
    "objectiveMet",
    "objectiveProgress",
    "planetValue",
    "planet",
    "specialty",
    "ready",
    "tradeGood",
    "commodity",
    "units",
    "tacticToken",
    "fleetToken",
    "strategyToken",
    "technology",
    "actionCard",
    "secret",
    "enemyUnits",
    "homeThreat",
    "extraProgress",
    "progressPower",
];

impl Weights {
    /// `weights[key]`, by the TypeScript name.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut f64> {
        Some(match key {
            "vp" => &mut self.vp,
            "objectiveMet" => &mut self.objective_met,
            "objectiveProgress" => &mut self.objective_progress,
            "progressPower" => &mut self.progress_power,
            "planetValue" => &mut self.planet_value,
            "planet" => &mut self.planet,
            "specialty" => &mut self.specialty,
            "ready" => &mut self.ready,
            "tradeGood" => &mut self.trade_good,
            "commodity" => &mut self.commodity,
            "units" => &mut self.units,
            "tacticToken" => &mut self.tactic_token,
            "fleetToken" => &mut self.fleet_token,
            "strategyToken" => &mut self.strategy_token,
            "technology" => &mut self.technology,
            "actionCard" => &mut self.action_card,
            "secret" => &mut self.secret,
            "enemyUnits" => &mut self.enemy_units,
            "homeThreat" => &mut self.home_threat,
            "extraProgress" => &mut self.extra_progress,
            _ => return None,
        })
    }

    pub fn get(&self, key: &str) -> Option<f64> {
        let mut copy = *self;
        copy.get_mut(key).map(|v| *v)
    }
}

pub const HAND_WEIGHTS: Weights = Weights {
    vp: 10.0,
    objective_met: 6.0,
    objective_progress: 3.0,
    planet_value: 1.0,
    planet: 0.5,
    specialty: 0.5,
    ready: 0.15,
    trade_good: 0.9,
    commodity: 0.2,
    units: 1.0,
    tactic_token: 1.0,
    fleet_token: 1.2,
    strategy_token: 1.2,
    technology: 2.5,
    action_card: 0.8,
    secret: 1.5,
    enemy_units: 0.4,
    home_threat: 0.3,
    extra_progress: 1.0,
    progress_power: 2.0,
};

pub const DEFAULT_WEIGHTS: Weights = Weights {
    vp: 19.0,
    objective_met: 7.57,
    objective_progress: 2.77,
    planet_value: 1.06,
    planet: 0.309,
    specialty: 0.587,
    ready: 0.154,
    trade_good: 1.02,
    commodity: 0.267,
    units: 0.705,
    tactic_token: 0.936,
    fleet_token: 1.79,
    strategy_token: 2.71,
    technology: 3.19,
    action_card: 0.402,
    secret: 1.83,
    enemy_units: 1.32,
    home_threat: 0.321,
    extra_progress: 1.07,
    progress_power: 1.42,
};

/// JavaScript's `x ** y`. V8 computes it with fdlibm's pow; see `js_pow`.
pub fn js_pow(x: f64, y: f64) -> f64 {
    crate::bots::fdlibm::pow(x, y)
}

/// What one unit of a type is worth in resources, for this player.
pub fn unit_worth(state: &GameState, id: PlayerId, kind: UnitType) -> f64 {
    match kind {
        UnitType::Pds => return 2.0,
        UnitType::Spacedock => return 4.0,
        _ => {}
    }
    let Some(unit) = unit_of(state, id, kind) else { return 0.0 };
    match unit.cost {
        None | Some(0) => 0.0,
        Some(cost) => cost as f64 / (if unit.produced_per_cost == 0 { 1 } else { unit.produced_per_cost }) as f64,
    }
}

/// Resources' worth of units the player has on the board.
pub fn army_worth(state: &GameState, id: PlayerId) -> f64 {
    army_worths(state).get(&id).copied().unwrap_or(0.0)
}

/// Resources' worth of every player's units on the board, in one pass.
pub fn army_worths(state: &GameState) -> HashMap<PlayerId, f64> {
    let mut worths: HashMap<PlayerId, f64> = HashMap::new();
    let mut prices: HashMap<(PlayerId, UnitType), f64> = HashMap::new();
    let mut add = |forces: &Forces| {
        for (&owner, group) in forces {
            for kind in unit_types(Some(group)) {
                let price = *prices.entry((owner, kind)).or_insert_with(|| unit_worth(state, owner, kind));
                let w = worths.entry(owner).or_insert(0.0);
                *w += price * count_of(Some(group), kind) as f64;
            }
        }
    };
    for system in state.systems.values() {
        add(&system.space);
    }
    for planet in state.planets.values() {
        add(&planet.units);
    }
    worths
}

/// Systems away from home that enemy ships are counted from.
const MAX_THREAT_RANGE: i32 = 2;

pub fn home_threat(state: &GameState, id: PlayerId) -> f64 {
    let home = state.players[&id].home;
    let mut distance: IndexMap<SystemKey, i32> = IndexMap::new();
    distance.insert(home, 0);
    let mut frontier = vec![home];
    for step in 1..=MAX_THREAT_RANGE {
        let mut next = Vec::new();
        for &key in &frontier {
            for near in adjacent_systems(state, key, None) {
                if distance.contains_key(&near) {
                    continue;
                }
                distance.insert(near, step);
                next.push(near);
            }
        }
        frontier = next;
    }
    let mut attackers = 0.0;
    for (&key, &steps) in &distance {
        if steps == 0 {
            continue;
        }
        let Some(system) = state.systems.get(&key) else { continue };
        for (&enemy, group) in &system.space {
            if enemy == id {
                continue;
            }
            for kind in unit_types(Some(group)) {
                if kind == UnitType::Fighter {
                    continue;
                }
                let unit = unit_of(state, enemy, kind);
                let movement = unit.as_ref().and_then(|u| u.movement).unwrap_or(0);
                if movement == 0 || movement < steps {
                    continue;
                }
                attackers += unit_worth(state, enemy, kind) * count_of(Some(group), kind) as f64;
            }
        }
    }
    if attackers == 0.0 {
        return 0.0;
    }
    let system = &state.systems[&home];
    let mut defenders = 0.0;
    let space = system.space.get(&id);
    for kind in unit_types(space) {
        defenders += unit_worth(state, id, kind) * count_of(space, kind) as f64;
    }
    for name in &system.planets {
        let units = state.planets[name].units.get(&id);
        for kind in unit_types(units) {
            defenders += unit_worth(state, id, kind) * count_of(units, kind) as f64;
        }
    }
    f64::max(0.0, attackers - defenders)
}

/// `Math.min(1, ...parts)`, or 0 without parts.
fn min_parts(parts: &[f64]) -> f64 {
    if parts.is_empty() {
        return 0.0;
    }
    parts.iter().fold(1.0, |m, &p| js_min(m, p))
}

/// `Math.min(a, b)` (NaN-propagating).
pub fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a < b {
        a
    } else {
        b
    }
}

/// `Math.max(a, b)` (NaN-propagating).
pub fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a > b {
        a
    } else {
        b
    }
}

/// Truthiness of an optional cost part.
fn part(value: Option<i32>) -> Option<i32> {
    value.filter(|&v| v != 0)
}

fn cost_progress(state: &GameState, id: PlayerId, cost: &Cost) -> f64 {
    let player = &state.players[&id];
    let planets = controlled_planets(state, id);
    let resources: i32 = planets.iter().fold(0, |sum, p| sum + planet_resources(state, &p.name));
    let influence: i32 = planets.iter().fold(0, |sum, p| sum + planet_influence(state, &p.name));
    let mut parts = Vec::new();
    if let Some(r) = part(cost.resources) {
        parts.push((resources + player.trade_goods) as f64 / r as f64);
    }
    if let Some(i) = part(cost.influence) {
        parts.push((influence + player.trade_goods) as f64 / i as f64);
    }
    if let Some(t) = part(cost.trade_goods) {
        parts.push(player.trade_goods as f64 / t as f64);
    }
    if let Some(t) = part(cost.tokens) {
        parts.push((player.pools.tactic + player.pools.strategy) as f64 / t as f64);
    }
    if let Some(a) = part(cost.action_cards) {
        parts.push(player.action_cards.len() as f64 / a as f64);
    }
    if let Some(f) = part(cost.relic_fragments) {
        parts.push(player.relic_fragments.len() as f64 / f as f64);
    }
    min_parts(&parts)
}

fn unit_systems(state: &GameState, id: PlayerId, test: impl Fn(SystemKey) -> bool) -> usize {
    systems_with_units(state, id).into_iter().filter(|s| test(s.key)).count()
}

fn is_notable(state: &GameState, key: SystemKey) -> bool {
    let system = &state.systems[&key];
    !anomalies_of(system).is_empty() || system.planets.iter().any(|p| p == MECATOL_REX || is_legendary(state, p))
}

fn outer_rim(state: &GameState, id: PlayerId, key: SystemKey) -> bool {
    state.systems[&key].home_of != Some(id) && is_on_edge(state, key)
}

/// `POSITIONAL_PROGRESS[objective]`.
fn positional_progress(objective: &str) -> Option<fn(&GameState, PlayerId) -> f64> {
    Some(match objective {
        "intimidate" => |state, id| {
            let Some(mecatol) = state.planets.get(MECATOL_REX).map(|p| p.system) else { return 0.0 };
            let adjacent = adjacent_systems(state, mecatol, None);
            systems_with_ships(state, id).into_iter().filter(|s| adjacent.contains(&s.key)).count() as f64 / 2.0
        },
        "make_history" => |state, id| unit_systems(state, id, |k| is_notable(state, k)) as f64 / 2.0,
        "become_legend" => |state, id| unit_systems(state, id, |k| is_notable(state, k)) as f64 / 4.0,
        "outer_rim" => |state, id| unit_systems(state, id, |k| outer_rim(state, id, k)) as f64 / 3.0,
        "control_borderlands" => |state, id| unit_systems(state, id, |k| outer_rim(state, id, k)) as f64 / 5.0,
        "push_boundaries" => |state, id| {
            let mine = controlled_planets(state, id).len();
            neighbors_of(state, id).into_iter().filter(|&o| controlled_planets(state, o).len() < mine).count() as f64
                / 2.0
        },
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Outlook {
    pub objective: String,
    pub points: i32,
    pub met: bool,
    pub fraction: f64,
}

pub fn objective_outlook(state: &GameState, id: PlayerId, extra_progress: f64, only: Option<&[String]>) -> Vec<Outlook> {
    let player = &state.players[&id];
    let can_score_publics = player.faction == FactionId::Saar
        || state.systems[&player.home].planets.iter().all(|name| state.planets[name].controller == Some(id));
    let candidates: Vec<&String> = state
        .public_objectives
        .iter()
        .filter(|o| o.revealed && !o.scored_by.contains(&id) && can_score_publics)
        .map(|o| &o.id)
        .chain(player.secret_objectives.iter())
        .filter(|o| {
            objectives_by_id().get(o.as_str()).is_some_and(|d| d.phase == ObjectivePhase::Status)
                && only.map_or(true, |only| only.contains(o))
        })
        .collect();
    candidates
        .into_iter()
        .map(|objective| {
            let points = objectives_by_id().get(objective.as_str()).map_or(1, |d| d.points);
            let status = objective_status(state, id, objective);
            let met = status.met == Met::Bool(true);
            let positional = positional_progress(objective);
            let fraction = if met {
                1.0
            } else if let Some(progress) =
                if positional.is_some() { None } else { objective_progress(state, id, objective) }
            {
                js_min(1.0, progress.have as f64 / progress.need as f64)
            } else {
                extra_progress
                    * match &status.cost {
                        Some(cost) => cost_progress(state, id, cost),
                        None => js_min(1.0, positional.map_or(0.0, |f| f(state, id))),
                    }
            };
            Outlook { objective: objective.clone(), points, met, fraction }
        })
        .collect()
}

pub fn ready_points(state: &GameState, id: PlayerId, outlooks: &[Outlook]) -> i32 {
    let secrets = &state.players[&id].secret_objectives;
    let mut public_points = 0;
    let mut secret_points = 0;
    for outlook in outlooks {
        if !outlook.met {
            continue;
        }
        if secrets.contains(&outlook.objective) {
            secret_points = secret_points.max(outlook.points);
        } else {
            public_points = public_points.max(outlook.points);
        }
    }
    public_points + secret_points
}

pub fn evaluate(state: &GameState, id: PlayerId, weights: &Weights) -> f64 {
    evaluate_with(state, id, weights, true)
}

/// `evaluate`, optionally as if the game had no winner (`{ ...state, winner: undefined }`).
pub fn evaluate_with(state: &GameState, id: PlayerId, weights: &Weights, count_winner: bool) -> f64 {
    let player = &state.players[&id];
    if player.eliminated {
        return -1000.0;
    }
    let mut value = weights.vp * victory_points(state, id) as f64;
    if count_winner {
        if let Some(winner) = state.winner {
            value += if winner == id { 1000.0 } else { -100.0 };
        }
    }
    for outlook in objective_outlook(state, id, weights.extra_progress, None) {
        value += if outlook.met {
            weights.objective_met * outlook.points as f64
        } else {
            weights.objective_progress * outlook.points as f64 * js_pow(outlook.fraction, weights.progress_power)
        };
    }
    for planet in controlled_planets(state, id) {
        let worth = (planet_resources(state, &planet.name) + planet_influence(state, &planet.name)) as f64;
        value += weights.planet + weights.planet_value * worth;
        value += weights.specialty * planet_tech_specialties(state, &planet.name).len() as f64;
        if !planet.exhausted {
            value += weights.ready * worth;
        }
    }
    value += weights.trade_good * player.trade_goods as f64;
    value += weights.commodity * player.commodities as f64;
    let armies = army_worths(state);
    value += weights.units * armies.get(&id).copied().unwrap_or(0.0);
    value += weights.tactic_token * player.pools.tactic as f64;
    value += weights.fleet_token * player.pools.fleet as f64;
    value += weights.strategy_token * player.pools.strategy as f64;
    value += weights.technology * player.technologies.len() as f64;
    value += weights.action_card * player.action_cards.len() as f64;
    value += weights.secret * player.secret_objectives.len() as f64;
    if weights.home_threat != 0.0 {
        value -= weights.home_threat * home_threat(state, id);
    }
    if weights.enemy_units != 0.0 {
        for &other in &state.seating {
            if other != id {
                value -= weights.enemy_units * armies.get(&other).copied().unwrap_or(0.0);
            }
        }
    }
    value
}

pub fn closing_card_bonus(state: &GameState, id: PlayerId, card: &str) -> f64 {
    let need = state.options.victory_points - victory_points(state, id);
    let outlooks = objective_outlook(state, id, 1.0, None);
    if strategy_kind(card) == "imperial" {
        let secrets = &state.players[&id].secret_objectives;
        let public_points =
            outlooks.iter().filter(|o| o.met && !secrets.contains(&o.objective)).map(|o| o.points).fold(0, i32::max);
        let mecatol = if state.planets.get(MECATOL_REX).is_some_and(|p| p.controller == Some(id)) { 1 } else { 0 };
        if public_points > 0 && public_points + mecatol >= need {
            return 1.0;
        }
    }
    if ready_points(state, id, &outlooks) < need {
        return 0.0;
    }
    let initiative = strategy_cards_by_id().get(card).map_or(8, |c| c.initiative);
    (9 - initiative) as f64 / 8.0
}
