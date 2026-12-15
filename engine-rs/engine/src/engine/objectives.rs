//! Port of app/game/engine/objectives.ts.
use std::collections::HashSet;

use indexmap::IndexSet;
use serde::Serialize;

use crate::actions::{ObjectivePayment, TokenPayment};
use crate::data::{is_ship, is_structure, objectives_by_id, technologies_by_id, ObjectiveKind, ObjectivePhase, PlanetTrait};
use crate::engine::board::{
    adjacent_systems, anomalies_of, controlled_planets, is_home_system, is_legendary, is_on_edge, neighbors_of,
    non_fighter_ships, planet_influence, planet_resources, planet_tech_specialties, planet_traits, systems_with_ships,
    systems_with_units, wormholes_of, MECATOL_REX, WORMHOLE_NEXUS_ID,
};
use crate::engine::control::{check_victory, unlock_leaders, victory_points};
use crate::engine::economy::{pay, production_capacity, CapacityOptions, Currency};
use crate::engine::helpers::{count_of, ensure, fail, log, player_of, total_units, units_on_board, LogExtra};
use crate::engine::technology::owned_colors;
use crate::engine::Result;
use crate::state::{FactionId, GameState, Phase, PlayerId, SystemKey, SystemState, UnitType, Wormhole};

/// `Cost`: what a cost-based objective asks to be spent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cost {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resources: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub influence: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trade_goods: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_cards: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relic_fragments: Option<i32>,
}

const NO_COST: Cost = Cost {
    resources: None,
    influence: None,
    trade_goods: None,
    tokens: None,
    action_cards: None,
    relic_fragments: None,
};

pub type Check = fn(&GameState, PlayerId) -> bool;

/// `Requirement`.
#[derive(Clone, Copy)]
pub enum Requirement {
    Check(Check),
    Cost(Cost),
    /// Depends on events the engine does not track; the player vouches for it.
    Manual,
}

fn planets_with_trait(state: &GameState, id: PlayerId, t: PlanetTrait) -> i32 {
    controlled_planets(state, id).into_iter().filter(|p| planet_traits(state, &p.name).contains(&t)).count() as i32
}

fn most_of_one_trait(state: &GameState, id: PlayerId) -> i32 {
    [PlanetTrait::Cultural, PlanetTrait::Hazardous, PlanetTrait::Industrial]
        .into_iter()
        .map(|t| planets_with_trait(state, id, t))
        .max()
        .expect("three traits")
}

fn non_home_planets(state: &GameState, id: PlayerId) -> i32 {
    controlled_planets(state, id).into_iter().filter(|p| !is_home_system(&state.systems[&p.system])).count() as i32
}

fn tech_specialty_planets(state: &GameState, id: PlayerId) -> i32 {
    controlled_planets(state, id).into_iter().filter(|p| !planet_tech_specialties(state, &p.name).is_empty()).count()
        as i32
}

fn attached_planets(state: &GameState, id: PlayerId) -> i32 {
    controlled_planets(state, id).into_iter().filter(|p| !p.attachments.is_empty()).count() as i32
}

fn unit_upgrades(state: &GameState, id: PlayerId) -> i32 {
    state.players[&id]
        .technologies
        .iter()
        .filter(|tech| technologies_by_id().get(*tech).is_some_and(|t| t.unit_upgrade))
        .count() as i32
}

fn colors_with_at_least(state: &GameState, id: PlayerId, count: i32) -> i32 {
    owned_colors(state, id).values().filter(|&&owned| owned >= count).count() as i32
}

fn structures(state: &GameState, id: PlayerId) -> i32 {
    units_on_board(state, id, UnitType::Pds) + units_on_board(state, id, UnitType::Spacedock)
}

fn planets_with_structures_away(state: &GameState, id: PlayerId) -> i32 {
    state
        .planets
        .values()
        .filter(|p| state.systems[&p.system].home_of != Some(id) && total_units(p.units.get(&id), is_structure) > 0)
        .count() as i32
}

fn systems_where(state: &GameState, id: PlayerId, test: impl Fn(&SystemState) -> bool) -> i32 {
    systems_with_units(state, id).into_iter().filter(|s| test(s)).count() as i32
}

/// Systems next to Mecatol Rex where the player has ships.
fn beside_mecatol(state: &GameState, id: PlayerId) -> i32 {
    let Some(mecatol) = mecatol_system(state) else { return 0 };
    let adjacent = adjacent_systems(state, mecatol, None);
    systems_with_ships(state, id).into_iter().filter(|sys| adjacent.contains(&sys.key)).count() as i32
}

/// Systems with the player's units that hold an anomaly, Mecatol Rex or a legendary planet.
fn notable_systems(state: &GameState, id: PlayerId) -> i32 {
    systems_where(state, id, |sys| is_notable(state, sys))
}

/// Systems on the board's edge, other than its home, with the player's units.
fn edge_systems(state: &GameState, id: PlayerId) -> i32 {
    systems_where(state, id, |sys| sys.home_of != Some(id) && is_on_edge(state, sys.key))
}

/// Neighbours who control fewer planets than the player.
fn smaller_neighbors(state: &GameState, id: PlayerId) -> i32 {
    let mine = controlled_planets(state, id).len();
    neighbors_of(state, id).into_iter().filter(|&other| controlled_planets(state, other).len() < mine).count() as i32
}

fn is_notable(state: &GameState, system: &SystemState) -> bool {
    !anomalies_of(system).is_empty() || system.planets.iter().any(|p| p == MECATOL_REX || is_legendary(state, p))
}

fn largest_fleet(state: &GameState, id: PlayerId) -> i32 {
    state
        .systems
        .keys()
        .map(|&key| non_fighter_ships(state, key, id).expect("system exists"))
        .fold(0, i32::max)
}

fn mecatol_system(state: &GameState) -> Option<SystemKey> {
    state.planets.get(MECATOL_REX).map(|p| p.system)
}

fn capital_ships_in(id: PlayerId, system: &SystemState) -> i32 {
    count_of(system.space.get(&id), UnitType::Flagship) + count_of(system.space.get(&id), UnitType::Warsun)
}

/// Action-phase secrets ask for events this turn, which combat records.
fn achieved(state: &GameState, id: PlayerId, objective: &str) -> bool {
    state.players[&id].achievements.as_ref().is_some_and(|a| a.iter().any(|x| x == objective))
}

fn faction_technologies(state: &GameState, id: PlayerId) -> i32 {
    state.players[&id]
        .technologies
        .iter()
        .filter(|tech| {
            technologies_by_id()
                .get(*tech)
                .is_some_and(|t| t.faction.is_some() && !t.name.starts_with("Valefar Assimilator"))
        })
        .count() as i32
}

fn most_of_one_color(state: &GameState, id: PlayerId) -> i32 {
    owned_colors(state, id).values().copied().fold(0, i32::max)
}

fn wormhole_types_reached(state: &GameState, id: PlayerId) -> i32 {
    let fleets = systems_with_ships(state, id);
    [Wormhole::Alpha, Wormhole::Beta]
        .into_iter()
        .filter(|w| fleets.iter().any(|sys| wormholes_of(sys).contains(w)))
        .count() as i32
}

fn beside_anomaly(state: &GameState, system: &SystemState) -> bool {
    adjacent_systems(state, system.key, None).into_iter().any(|key| !anomalies_of(&state.systems[&key]).is_empty())
}

fn has_others_dock(state: &GameState, id: PlayerId, system: &SystemState) -> bool {
    state.seating.iter().any(|&other| {
        other != id
            && (count_of(system.space.get(&other), UnitType::Spacedock) > 0
                || system.planets.iter().any(|p| count_of(state.planets[p].units.get(&other), UnitType::Spacedock) > 0))
    })
}

fn beside_others_home(state: &GameState, id: PlayerId, system: &SystemState) -> bool {
    adjacent_systems(state, system.key, None).into_iter().any(|key| {
        let home = state.systems[&key].home_of;
        home.is_some_and(|h| h != id)
    })
}

/// Mecatol Rex held, plus up to three ships in its system: four when met.
fn seat_of_empire(state: &GameState, id: PlayerId) -> i32 {
    let Some(mecatol) = state.planets.get(MECATOL_REX) else { return 0 };
    i32::from(mecatol.controller == Some(id))
        + 3.min(total_units(state.systems[&mecatol.system].space.get(&id), is_ship))
}

/// How many systems' moves a player's nearest ships are from one passing the test, up to the cap.
fn steps_to(state: &GameState, id: PlayerId, test: impl Fn(&SystemState) -> bool, cap: i32) -> i32 {
    let mut frontier: Vec<SystemKey> = systems_with_ships(state, id).into_iter().map(|sys| sys.key).collect();
    let mut seen: HashSet<SystemKey> = frontier.iter().copied().collect();
    for steps in 0..cap {
        if frontier.iter().any(|key| test(&state.systems[key])) {
            return steps;
        }
        frontier = frontier
            .iter()
            .flat_map(|&key| adjacent_systems(state, key, None))
            .filter(|&key| seen.insert(key))
            .collect();
    }
    cap
}

/// Progress for "ships in a system passing the test": nearer is further along.
const NEAR_STEPS: i32 = 3;
fn nearness(state: &GameState, id: PlayerId, test: impl Fn(&SystemState) -> bool) -> (i32, i32) {
    (NEAR_STEPS - steps_to(state, id, test, NEAR_STEPS), NEAR_STEPS)
}

const fn cost(c: Cost) -> Option<Requirement> {
    Some(Requirement::Cost(c))
}

/// `REQUIREMENTS[objective]`.
pub fn requirement(objective: &str) -> Option<Requirement> {
    let check = |f: Check| Some(Requirement::Check(f));
    match objective {
        // Stage I
        "corner" => check(|s, id| most_of_one_trait(s, id) >= 4),
        "develop" => check(|s, id| unit_upgrades(s, id) >= 2),
        "diversify" => check(|s, id| colors_with_at_least(s, id, 2) >= 2),
        "monument" => cost(Cost { resources: Some(8), ..NO_COST }),
        "expand_borders" => check(|s, id| non_home_planets(s, id) >= 6),
        "research_outposts" => check(|s, id| tech_specialty_planets(s, id) >= 3),
        "intimidate" => check(|s, id| beside_mecatol(s, id) >= 2),
        "lead" => cost(Cost { tokens: Some(3), ..NO_COST }),
        "trade_routes" => cost(Cost { trade_goods: Some(5), ..NO_COST }),
        "sway_council" => cost(Cost { influence: Some(8), ..NO_COST }),
        "amass_wealth" => cost(Cost { influence: Some(3), resources: Some(3), trade_goods: Some(3), ..NO_COST }),
        "build_defenses" => check(|s, id| structures(s, id) >= 4),
        "lost_outposts" => check(|s, id| attached_planets(s, id) >= 2),
        "engineer_marvel" => {
            check(|s, id| units_on_board(s, id, UnitType::Flagship) + units_on_board(s, id, UnitType::Warsun) > 0)
        }
        "deep_space" => check(|s, id| systems_where(s, id, |sys| sys.planets.is_empty()) >= 3),
        "infrastructure" => check(|s, id| planets_with_structures_away(s, id) >= 3),
        "make_history" => check(|s, id| notable_systems(s, id) >= 2),
        "outer_rim" => check(|s, id| edge_systems(s, id) >= 3),
        "push_boundaries" => check(|s, id| smaller_neighbors(s, id) >= 2),
        "raise_fleet" => check(|s, id| largest_fleet(s, id) >= 5),

        // Stage II
        "centralize_trade" => cost(Cost { trade_goods: Some(10), ..NO_COST }),
        "conquer" => check(|s, id| {
            controlled_planets(s, id).into_iter().any(|p| {
                let home = s.systems[&p.system].home_of;
                home.is_some_and(|h| h != id)
            })
        }),
        "brain_trust" => check(|s, id| tech_specialty_planets(s, id) >= 5),
        "golden_age" => cost(Cost { resources: Some(16), ..NO_COST }),
        "galvanize" => cost(Cost { tokens: Some(6), ..NO_COST }),
        "manipulate_law" => cost(Cost { influence: Some(16), ..NO_COST }),
        "master_science" => check(|s, id| colors_with_at_least(s, id, 2) >= 4),
        "revolutionize" => check(|s, id| unit_upgrades(s, id) >= 3),
        "subdue" => check(|s, id| non_home_planets(s, id) >= 11),
        "unify_colonies" => check(|s, id| most_of_one_trait(s, id) >= 6),
        "supremacy" => check(|s, id| {
            s.systems.values().any(|sys| {
                capital_ships_in(id, sys) > 0
                    && (Some(sys.key) == mecatol_system(s) || sys.home_of.is_some_and(|h| h != id))
            })
        }),
        "become_legend" => check(|s, id| notable_systems(s, id) >= 4),
        "command_armada" => check(|s, id| largest_fleet(s, id) >= 8),
        "massive_cities" => check(|s, id| structures(s, id) >= 7),
        "control_borderlands" => check(|s, id| edge_systems(s, id) >= 5),
        "vast_reserves" => cost(Cost { influence: Some(6), resources: Some(6), trade_goods: Some(6), ..NO_COST }),
        "vast_territories" => check(|s, id| systems_where(s, id, |sys| sys.planets.is_empty()) >= 5),
        "protect_border" => check(|s, id| planets_with_structures_away(s, id) >= 5),
        "ancient_monuments" => check(|s, id| attached_planets(s, id) >= 3),
        "distant_lands" => check(|s, id| {
            let mut homes: IndexSet<PlayerId> = IndexSet::new();
            for planet in controlled_planets(s, id) {
                let mut nearby = vec![planet.system];
                nearby.extend(adjacent_systems(s, planet.system, None));
                let owner = nearby
                    .iter()
                    .map(|key| s.systems[key].home_of)
                    .find(|o| o.is_some_and(|o| o != id && !homes.contains(&o)))
                    .flatten();
                if let Some(owner) = owner {
                    homes.insert(owner);
                }
            }
            homes.len() >= 2
        }),

        // Secret objectives
        "ans" => check(|s, id| faction_technologies(s, id) >= 2),
        "btgk" => check(|s, id| wormhole_types_reached(s, id) >= 2),
        "ctr" => check(|s, id| systems_with_ships(s, id).len() >= 6),
        "csl" => check(|s, id| systems_with_ships(s, id).into_iter().any(|sys| has_others_dock(s, id, sys))),
        "dtgs" => check(|s, id| achieved(s, id, "dtgs")),
        "eap" => check(|s, id| units_on_board(s, id, UnitType::Pds) >= 4),
        "faa" => check(|s, id| planets_with_trait(s, id, PlanetTrait::Cultural) >= 4),
        "fsn" => cost(Cost { action_cards: Some(5), ..NO_COST }),
        "fwm" => check(|s, id| units_on_board(s, id, UnitType::Spacedock) >= 3),
        "gamf" => check(|s, id| units_on_board(s, id, UnitType::Dreadnought) >= 5),
        "lsc" => check(|s, id| systems_with_ships(s, id).into_iter().filter(|sys| beside_anomaly(s, sys)).count() >= 3),
        "mew" => check(|s, id| achieved(s, id, "mew")),
        "mlp" => check(|s, id| most_of_one_color(s, id) >= 4),
        "mrm" => check(|s, id| planets_with_trait(s, id, PlanetTrait::Hazardous) >= 4),
        "mp" => check(|s, id| planets_with_trait(s, id, PlanetTrait::Industrial) >= 4),
        "ose" => check(|s, id| seat_of_empire(s, id) >= 4),
        "sar" => check(|s, id| achieved(s, id, "sar")),
        "te" => check(|s, id| systems_with_ships(s, id).into_iter().any(|sys| beside_others_home(s, id, sys))),
        "ttfd" => check(|s, id| achieved(s, id, "ttfd")),
        "uf" => check(|s, id| achieved(s, id, "uf")),
        "bam" => check(|s, id| achieved(s, id, "bam")),
        "baf" => check(|s, id| achieved(s, id, "baf")),
        "btv" => check(|s, id| achieved(s, id, "btv")),
        "dts" => check(|s, id| achieved(s, id, "dts")),
        "dfat" => check(|s, id| systems_with_units(s, id).into_iter().any(|sys| sys.system_id == WORMHOLE_NEXUS_ID)),
        "dyp" => check(|s, id| achieved(s, id, "dyp")),
        "dhw" => cost(Cost { relic_fragments: Some(2), ..NO_COST }),
        "dp" => check(|s, _| s.laws.len() >= 3),
        "dtd" => Some(Requirement::Manual),
        "eh" => check(|s, id| {
            controlled_planets(s, id).into_iter().map(|p| planet_influence(s, &p.name)).sum::<i32>() >= 12
        }),
        "fwp" => check(|s, id| achieved(s, id, "fwp")),
        "fc" => check(|s, id| {
            let others: Vec<PlayerId> =
                s.seating.iter().copied().filter(|&other| other != id && !s.players[&other].eliminated).collect();
            let neighbors = neighbors_of(s, id);
            others.iter().all(|other| neighbors.contains(other))
        }),
        "hrm" => check(|s, id| {
            controlled_planets(s, id).into_iter().map(|p| planet_resources(s, &p.name)).sum::<i32>() >= 12
        }),
        "mtm" => check(|s, id| s.planets.values().filter(|p| count_of(p.units.get(&id), UnitType::Mech) > 0).count() >= 4),
        "otf" => check(|s, id| {
            s.planets.values().any(|p| {
                let g = p.units.get(&id);
                count_of(g, UnitType::Spacedock) == 0 && count_of(g, UnitType::Infantry) + count_of(g, UnitType::Mech) >= 9
            })
        }),
        "pem" => check(|s, id| {
            s.systems
                .keys()
                .any(|&key| production_capacity(s, key, id, CapacityOptions::default()).expect("system exists") >= 8)
        }),
        "pe" => check(|s, id| achieved(s, id, "pe")),
        "sai" => check(|s, id| controlled_planets(s, id).into_iter().any(|p| is_legendary(s, &p.name))),
        "syc" => check(|s, id| {
            controlled_planets(s, id).into_iter().any(|p| {
                s.systems[&p.system].planets.iter().any(|other| {
                    let controller = s.planets[other].controller;
                    controller.is_some_and(|c| c != id)
                })
            })
        }),
        "sb" => check(|s, id| s.players[&id].promissory_notes_in_play.iter().any(|note| note.owner != id)),
        _ => None,
    }
}

/// `ObjectiveStatus["met"]`: "manual" when the engine cannot verify the requirement itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Met {
    Bool(bool),
    Manual,
}

impl Serialize for Met {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Met::Bool(b) => s.serialize_bool(*b),
            Met::Manual => s.serialize_str("manual"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ObjectiveStatus {
    pub met: Met,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
}

/// `{ have, need }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ObjectiveProgress {
    pub have: i32,
    pub need: i32,
}

pub type Progress = fn(&GameState, PlayerId) -> (i32, i32);

/// `PROGRESS[objective]`: count-based objectives as (what the player has,
/// what is needed), for showing progress. Only objectives checked by a single
/// count are here.
pub fn progress_of(objective: &str) -> Option<Progress> {
    let p = |f: Progress| Some(f);
    match objective {
        "corner" => p(|s, id| (most_of_one_trait(s, id), 4)),
        "develop" => p(|s, id| (unit_upgrades(s, id), 2)),
        "diversify" => p(|s, id| (colors_with_at_least(s, id, 2), 2)),
        "expand_borders" => p(|s, id| (non_home_planets(s, id), 6)),
        "research_outposts" => p(|s, id| (tech_specialty_planets(s, id), 3)),
        "build_defenses" => p(|s, id| (structures(s, id), 4)),
        "lost_outposts" => p(|s, id| (attached_planets(s, id), 2)),
        "deep_space" => p(|s, id| (systems_where(s, id, |sys| sys.planets.is_empty()), 3)),
        "infrastructure" => p(|s, id| (planets_with_structures_away(s, id), 3)),
        "raise_fleet" => p(|s, id| (largest_fleet(s, id), 5)),
        "brain_trust" => p(|s, id| (tech_specialty_planets(s, id), 5)),
        "master_science" => p(|s, id| (colors_with_at_least(s, id, 2), 4)),
        "revolutionize" => p(|s, id| (unit_upgrades(s, id), 3)),
        "subdue" => p(|s, id| (non_home_planets(s, id), 11)),
        "unify_colonies" => p(|s, id| (most_of_one_trait(s, id), 6)),
        "command_armada" => p(|s, id| (largest_fleet(s, id), 8)),
        "massive_cities" => p(|s, id| (structures(s, id), 7)),
        "vast_territories" => p(|s, id| (systems_where(s, id, |sys| sys.planets.is_empty()), 5)),
        "protect_border" => p(|s, id| (planets_with_structures_away(s, id), 5)),
        "ancient_monuments" => p(|s, id| (attached_planets(s, id), 3)),
        "intimidate" => p(|s, id| (beside_mecatol(s, id), 2)),
        "make_history" => p(|s, id| (notable_systems(s, id), 2)),
        "become_legend" => p(|s, id| (notable_systems(s, id), 4)),
        "outer_rim" => p(|s, id| (edge_systems(s, id), 3)),
        "control_borderlands" => p(|s, id| (edge_systems(s, id), 5)),
        "push_boundaries" => p(|s, id| (smaller_neighbors(s, id), 2)),
        "ctr" => p(|s, id| (systems_with_ships(s, id).len() as i32, 6)),
        "eap" => p(|s, id| (units_on_board(s, id, UnitType::Pds), 4)),
        "faa" => p(|s, id| (planets_with_trait(s, id, PlanetTrait::Cultural), 4)),
        "fwm" => p(|s, id| (units_on_board(s, id, UnitType::Spacedock), 3)),
        "gamf" => p(|s, id| (units_on_board(s, id, UnitType::Dreadnought), 5)),
        "mrm" => p(|s, id| (planets_with_trait(s, id, PlanetTrait::Hazardous), 4)),
        "mp" => p(|s, id| (planets_with_trait(s, id, PlanetTrait::Industrial), 4)),
        "ans" => p(|s, id| (faction_technologies(s, id), 2)),
        "btgk" => p(|s, id| (wormhole_types_reached(s, id), 2)),
        "csl" => p(|s, id| nearness(s, id, |sys| has_others_dock(s, id, sys))),
        "lsc" => p(|s, id| (systems_with_ships(s, id).into_iter().filter(|sys| beside_anomaly(s, sys)).count() as i32, 3)),
        "mlp" => p(|s, id| (most_of_one_color(s, id), 4)),
        "ose" => p(|s, id| (seat_of_empire(s, id), 4)),
        "te" => p(|s, id| nearness(s, id, |sys| beside_others_home(s, id, sys))),
        _ => None,
    }
}

/// How far a player is towards a count-based objective, if it is one.
pub fn objective_progress(state: &GameState, id: PlayerId, objective: &str) -> Option<ObjectiveProgress> {
    let progress = progress_of(objective)?;
    let (have, need) = progress(state, id);
    Some(ObjectiveProgress { have, need })
}

pub fn objective_status(state: &GameState, id: PlayerId, objective: &str) -> ObjectiveStatus {
    match requirement(objective) {
        None | Some(Requirement::Manual) => ObjectiveStatus { met: Met::Manual, cost: None },
        Some(Requirement::Cost(cost)) => ObjectiveStatus { met: Met::Bool(can_afford(state, id, &cost)), cost: Some(cost) },
        Some(Requirement::Check(check)) => ObjectiveStatus { met: Met::Bool(check(state, id)), cost: None },
    }
}

fn can_afford(state: &GameState, id: PlayerId, cost: &Cost) -> bool {
    let player = &state.players[&id];
    let ready: Vec<_> = controlled_planets(state, id).into_iter().filter(|p| !p.exhausted).collect();
    // A planet pays resources or influence, never both, so check the two
    // totals against every planet being put to its better use.
    let resources: i32 = ready.iter().map(|p| planet_resources(state, &p.name)).sum();
    let influence: i32 = ready.iter().map(|p| planet_influence(state, &p.name)).sum();
    let trade_goods = player.trade_goods - cost.trade_goods.unwrap_or(0);
    if trade_goods < 0 {
        return false;
    }
    if cost.tokens.unwrap_or(0) > player.pools.tactic + player.pools.strategy {
        return false;
    }
    if cost.action_cards.unwrap_or(0) > player.action_cards.len() as i32 {
        return false;
    }
    if cost.relic_fragments.unwrap_or(0) > player.relic_fragments.len() as i32 {
        return false;
    }
    let need_resources = cost.resources.unwrap_or(0);
    let need_influence = cost.influence.unwrap_or(0);
    if need_resources > 0 && need_influence > 0 {
        let best: i32 = ready
            .iter()
            .map(|p| planet_resources(state, &p.name).max(planet_influence(state, &p.name)))
            .sum();
        return best + trade_goods >= need_resources + need_influence;
    }
    resources + trade_goods >= need_resources && influence + trade_goods >= need_influence
}

fn distinct<T: std::hash::Hash + Eq>(items: &[T]) -> bool {
    items.iter().collect::<HashSet<_>>().len() == items.len()
}

fn pay_cost(state: &mut GameState, id: PlayerId, cost: &Cost, payment: Option<&ObjectivePayment>) -> Result<()> {
    let empty = ObjectivePayment::default();
    let payment = payment.unwrap_or(&empty);
    player_of(state, id)?;
    if let Some(resources) = cost.resources.filter(|&r| r != 0) {
        pay(state, id, payment.resources.as_ref(), Currency::Resources, resources, None)?;
    }
    if let Some(influence) = cost.influence.filter(|&i| i != 0) {
        pay(state, id, payment.influence.as_ref(), Currency::Influence, influence, None)?;
    }
    if let Some(trade_goods) = cost.trade_goods.filter(|&t| t != 0) {
        ensure(payment.trade_goods.unwrap_or(0) == trade_goods, format!("Spend {trade_goods} trade goods."))?;
        let player = state.players.get_mut(&id).expect("player exists");
        ensure(player.trade_goods >= trade_goods, "You do not have enough trade goods.")?;
        player.trade_goods -= trade_goods;
    }
    if let Some(count) = cost.tokens.filter(|&t| t != 0) {
        let tokens = payment.tokens.clone().unwrap_or(TokenPayment { tactic: 0, strategy: 0 });
        ensure(
            tokens.tactic >= 0 && tokens.strategy >= 0 && tokens.tactic + tokens.strategy == count,
            format!("Spend {count} tokens from your tactic and strategy pools."),
        )?;
        let player = state.players.get_mut(&id).expect("player exists");
        ensure(
            tokens.tactic <= player.pools.tactic && tokens.strategy <= player.pools.strategy,
            "You do not have those command tokens.",
        )?;
        player.pools.tactic -= tokens.tactic;
        player.pools.strategy -= tokens.strategy;
    }
    if let Some(count) = cost.action_cards.filter(|&c| c != 0) {
        let cards = payment.action_cards.clone().unwrap_or_default();
        ensure(cards.len() as i32 == count && distinct(&cards), format!("Discard {count} action cards."))?;
        for card in cards {
            let player = state.players.get_mut(&id).expect("player exists");
            let index = player.action_cards.iter().position(|c| *c == card);
            let Some(index) = index else { return fail("You do not hold that action card.") };
            player.action_cards.remove(index);
            state.decks.action_cards.discard.push(card);
        }
    }
    if let Some(count) = cost.relic_fragments.filter(|&c| c != 0) {
        let fragments = payment.relic_fragments.clone().unwrap_or_default();
        ensure(fragments.len() as i32 == count && distinct(&fragments), format!("Purge {count} relic fragments."))?;
        for fragment in fragments {
            let player = state.players.get_mut(&id).expect("player exists");
            let index = player.relic_fragments.iter().position(|c| *c == fragment);
            let Some(index) = index else { return fail("You do not hold that relic fragment.") };
            player.relic_fragments.remove(index);
        }
    }
    Ok(())
}

pub fn score_objective(
    state: &mut GameState,
    id: PlayerId,
    objective: &str,
    payment: Option<&ObjectivePayment>,
) -> Result<()> {
    player_of(state, id)?;
    let Some(data) = objectives_by_id().get(objective).copied() else { return fail("Unknown objective.") };

    let is_secret = data.kind == ObjectiveKind::Secret;
    let revealed = state.public_objectives.iter().position(|o| o.id == objective && o.revealed);
    let player = &state.players[&id];
    if is_secret && revealed.is_none() {
        ensure(
            player.secret_objectives.iter().any(|o| o == objective),
            "That is not one of your secret objectives.",
        )?;
    } else {
        let Some(index) = revealed else { return fail("That objective has not been revealed.") };
        ensure(!state.public_objectives[index].scored_by.contains(&id), "You already scored that objective.")?;
        ensure(!player.no_public_objectives.unwrap_or(false) || is_secret, "You cannot score public objectives.")?;
        let home = &state.systems[&player.home];
        ensure(
            player.faction == FactionId::Saar || home.planets.iter().all(|p| state.planets[p].controller == Some(id)),
            "You cannot score public objectives without every planet in your home system.",
        )?;
    }

    match requirement(objective) {
        Some(Requirement::Check(check)) => ensure(check(state, id), format!("You do not meet \"{}\".", data.name))?,
        Some(Requirement::Cost(cost)) => pay_cost(state, id, &cost, payment)?,
        _ => {}
    }

    if let Some(index) = revealed {
        state.public_objectives[index].scored_by.push(id);
    } else {
        let player = state.players.get_mut(&id).expect("player exists");
        // `splice(indexOf(objective), 1)`: always found, as checked above.
        let index = player.secret_objectives.iter().position(|o| o == objective).expect("secret held");
        player.secret_objectives.remove(index);
        player.scored_secrets.push(objective.to_string());
    }
    let text = format!(
        "{} scored {}\"{}\" ({} VP).",
        state.players[&id].name,
        if is_secret { "secret objective " } else { "" },
        data.name,
        victory_points(state, id)
    );
    log(state, text, LogExtra::player(id));
    unlock_leaders(state);
    check_victory(state);
    Ok(())
}

/// Scores the action-phase secret objectives players have just achieved, for
/// those who hold them. Returns true if anything was scored.
pub fn score_achievements(state: &mut GameState) -> Result<bool> {
    if state.phase != Phase::Action {
        return Ok(false);
    }
    for id in state.seating.clone() {
        let player = &state.players[&id];
        if player.eliminated {
            continue;
        }
        let scorable = player
            .secret_objectives
            .iter()
            .find(|objective| {
                objectives_by_id().get(*objective).is_some_and(|o| o.phase == ObjectivePhase::Action)
                    && player.achievements.as_ref().is_some_and(|a| a.contains(objective))
            })
            .cloned();
        let Some(scorable) = scorable else { continue };
        score_objective(state, id, &scorable, None)?;
        return Ok(true);
    }
    Ok(false)
}

/// Objectives a player may try to score in the given phase.
pub fn scorable_objectives(state: &GameState, id: PlayerId, phase: ObjectivePhase) -> Vec<String> {
    let player = &state.players[&id];
    let publics = state.public_objectives.iter().filter(|o| o.revealed && !o.scored_by.contains(&id)).map(|o| &o.id);
    publics
        .chain(player.secret_objectives.iter())
        .filter(|objective| objectives_by_id().get(*objective).is_some_and(|o| o.phase == phase))
        .cloned()
        .collect()
}

fn phase_name(phase: ObjectivePhase) -> &'static str {
    match phase {
        ObjectivePhase::Status => "status",
        ObjectivePhase::Action => "action",
        ObjectivePhase::Agenda => "agenda",
    }
}

pub fn require_objective_phase(objective: &str, phase: ObjectivePhase) -> Result<()> {
    let Some(data) = objectives_by_id().get(objective) else { return fail("Unknown objective.") };
    ensure(
        data.phase == phase,
        format!("\"{}\" is scored during the {} phase.", data.name, phase_name(data.phase)),
    )
}
