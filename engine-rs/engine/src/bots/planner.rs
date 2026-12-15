//! Port of app/game/bots/planner.ts: the round planner.
use std::cmp::Ordering;

use indexmap::IndexMap;

use crate::bots::value::{js_min, objective_outlook};
use crate::data::objectives_by_id;
use crate::engine::board::{controlled_planets, planet_influence, planet_resources};
use crate::engine::objectives::{objective_status, Cost};
use crate::state::{GameState, PlayerId};
use crate::util::js::locale_compare;

#[derive(Debug, Clone, PartialEq)]
pub struct RoundPlan {
    pub round: i32,
    pub targets: Vec<String>,
}

/// The ordering a JavaScript comparator returning `d` gives.
pub fn sign(d: f64) -> Ordering {
    if d < 0.0 {
        Ordering::Less
    } else if d > 0.0 {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

fn nonzero(v: Option<i32>) -> Option<i32> {
    v.filter(|&v| v != 0)
}

pub fn ready_cost_progress(state: &GameState, id: PlayerId, cost: &Cost) -> f64 {
    let player = &state.players[&id];
    let ready: Vec<&String> =
        controlled_planets(state, id).into_iter().filter(|p| !p.exhausted).map(|p| &p.name).collect();
    let sum = |worth: &dyn Fn(&str) -> i32| ready.iter().fold(0, |total, p| total + worth(p));
    let mut parts: Vec<f64> = Vec::new();
    let spare_goods = 0.max(player.trade_goods - cost.trade_goods.unwrap_or(0));
    if let Some(t) = nonzero(cost.trade_goods) {
        parts.push(player.trade_goods as f64 / t as f64);
    }
    let need_resources = cost.resources.unwrap_or(0);
    let need_influence = cost.influence.unwrap_or(0);
    let resources = |n: &str| planet_resources(state, n);
    let influence = |n: &str| planet_influence(state, n);
    if need_resources != 0 && need_influence != 0 {
        let best = sum(&|n| planet_resources(state, n).max(planet_influence(state, n)));
        parts.push((best + spare_goods) as f64 / (need_resources + need_influence) as f64);
        parts.push((sum(&resources) + spare_goods) as f64 / need_resources as f64);
        parts.push((sum(&influence) + spare_goods) as f64 / need_influence as f64);
    } else if need_resources != 0 {
        parts.push((sum(&resources) + spare_goods) as f64 / need_resources as f64);
    } else if need_influence != 0 {
        parts.push((sum(&influence) + spare_goods) as f64 / need_influence as f64);
    }
    if let Some(t) = nonzero(cost.tokens) {
        parts.push((player.pools.tactic + player.pools.strategy) as f64 / t as f64);
    }
    if let Some(a) = nonzero(cost.action_cards) {
        parts.push(player.action_cards.len() as f64 / a as f64);
    }
    if let Some(f) = nonzero(cost.relic_fragments) {
        parts.push(player.relic_fragments.len() as f64 / f as f64);
    }
    if parts.is_empty() {
        0.0
    } else {
        parts.iter().fold(1.0, |m, &p| js_min(m, p))
    }
}

#[derive(Debug, Clone)]
struct Reach {
    objective: String,
    points: i32,
    secret: bool,
    reach: f64,
}

fn reachable(state: &GameState, id: PlayerId, only: Option<&[String]>) -> Vec<Reach> {
    let secrets = &state.players[&id].secret_objectives;
    objective_outlook(state, id, 1.0, only)
        .into_iter()
        .map(|outlook| {
            let reach = if outlook.met {
                1.0
            } else {
                let status = objective_status(state, id, &outlook.objective);
                match &status.cost {
                    Some(cost) => ready_cost_progress(state, id, cost),
                    None => outlook.fraction,
                }
            };
            Reach { secret: secrets.contains(&outlook.objective), objective: outlook.objective, points: outlook.points, reach }
        })
        .collect()
}

pub fn plan_round(state: &GameState, id: PlayerId) -> RoundPlan {
    let mut options = reachable(state, id, None);
    options.sort_by(|a, b| {
        sign(b.reach - a.reach)
            .then_with(|| b.points.cmp(&a.points))
            .then_with(|| locale_compare(&a.objective, &b.objective))
    });
    let targets = [
        options.iter().find(|o| !o.secret && o.reach > 0.0),
        options.iter().find(|o| o.secret && o.reach > 0.0),
    ]
    .into_iter()
    .flatten()
    .map(|o| o.objective.clone())
    .collect();
    RoundPlan { round: state.round, targets }
}

fn scored(state: &GameState, id: PlayerId, objective: &str) -> bool {
    state.players[&id].scored_secrets.iter().any(|s| s == objective)
        || state.public_objectives.iter().any(|o| o.id == objective && o.scored_by.contains(&id))
}

fn by_objective(list: Vec<Reach>) -> IndexMap<String, Reach> {
    list.into_iter().map(|o| (o.objective.clone(), o)).collect()
}

pub fn plan_progress(state: &GameState, id: PlayerId, plan: &RoundPlan, costs: bool) -> f64 {
    let mut total = 0.0;
    let outlooks = by_objective(reachable(state, id, Some(&plan.targets)));
    for objective in &plan.targets {
        if !costs && is_cost(objective) {
            continue;
        }
        let points = objectives_by_id().get(objective.as_str()).map_or(1, |d| d.points) as f64;
        if scored(state, id, objective) {
            total += points;
        } else {
            total += points * outlooks.get(objective).map_or(0.0, |o| o.reach);
        }
    }
    total
}

pub fn plan_stands(state: &GameState, id: PlayerId, plan: &RoundPlan) -> bool {
    if plan.round != state.round {
        return false;
    }
    let open = by_objective(reachable(state, id, Some(&plan.targets)));
    plan.targets.iter().all(|o| open.contains_key(o) || scored(state, id, o))
}

const COST_OBJECTIVES: [&str; 10] = [
    "monument",
    "lead",
    "trade_routes",
    "sway_council",
    "amass_wealth",
    "centralize_trade",
    "golden_age",
    "galvanize",
    "manipulate_law",
    "vast_reserves",
];

pub fn is_cost(objective: &str) -> bool {
    COST_OBJECTIVES.contains(&objective)
}

/// `HELPED_BY[kind]`.
fn helped_by(kind: &str) -> Option<fn(&str) -> bool> {
    Some(match kind {
        "technology" => |o| ["develop", "diversify", "revolutionize", "master_science"].contains(&o),
        "construction" => |o| ["build_defenses", "infrastructure", "massive_cities", "protect_border"].contains(&o),
        "leadership" => |o| ["lead", "galvanize"].contains(&o),
        "trade" | "diplomacy" => is_cost,
        _ => return None,
    })
}

pub fn plan_card_bonus(state: &GameState, id: PlayerId, plan: &RoundPlan, kind: &str) -> f64 {
    let Some(helps) = helped_by(kind) else { return 0.0 };
    let outlooks = by_objective(reachable(state, id, Some(&plan.targets)));
    let mut bonus = 0.0;
    for objective in &plan.targets {
        let Some(outlook) = outlooks.get(objective) else { continue };
        if !helps(objective) {
            continue;
        }
        bonus += outlook.points as f64 * (1.0 - outlook.reach);
    }
    bonus
}
