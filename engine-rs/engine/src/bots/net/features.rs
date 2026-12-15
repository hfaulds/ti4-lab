//! Port of app/game/bots/net/features.ts: a position, seen by one player,
//! as the value network's fixed list of numbers (a `Float32Array`).
use crate::bots::plans::CARD_KINDS;
use crate::bots::value::{army_worths, evaluate_with, home_threat, objective_outlook, unit_worth, js_pow, HAND_WEIGHTS};
use crate::data::{is_ship, technologies_by_id, TechColor};
use crate::engine::board::{
    controlled_planets, is_legendary, neighbors_of, planet_influence, planet_resources, planet_tech_specialties,
    systems_with_ships, systems_with_units, MECATOL_REX,
};
use crate::engine::control::victory_points;
use crate::engine::helpers::{count_of, unit_types};
use crate::engine::strategic::strategy_kind;
use crate::state::{GameState, Phase, PlayerId, UnitType};

const TECH_COLORS: [TechColor; 4] = [TechColor::Propulsion, TechColor::Biotic, TechColor::Cybernetic, TechColor::Warfare];
const PHASES: [Phase; 4] = [Phase::Strategy, Phase::Action, Phase::Status, Phase::Agenda];

pub const FEATURE_NAMES: [&str; 65] = [
    "round",
    "vp",
    "vpMaxOther",
    "vpMeanOther",
    "vpLead",
    "vpToGo",
    "publicMetPoints",
    "secretMetPoints",
    "publicProgress",
    "secretProgress",
    "publicsOpen",
    "canScorePublics",
    "secretsHeld",
    "secretsScored",
    "planets",
    "resources",
    "influence",
    "readyResources",
    "readyInfluence",
    "specialties",
    "legendary",
    "mecatol",
    "planetsMaxOther",
    "planetsMeanOther",
    "tradeGoods",
    "commodities",
    "commodityLimit",
    "tacticTokens",
    "fleetTokens",
    "strategyTokens",
    "technologies",
    "tech_propulsion",
    "tech_biotic",
    "tech_cybernetic",
    "tech_warfare",
    "technologiesMaxOther",
    "actionCards",
    "promissoryNotes",
    "army",
    "ships",
    "groundForces",
    "spaceDocks",
    "pds",
    "armyOthers",
    "armyMaxOther",
    "armyNeighbours",
    "neighbours",
    "homeThreat",
    "systemsWithUnits",
    "systemsWithShips",
    "card_leadership",
    "card_technology",
    "card_imperial",
    "card_trade",
    "card_construction",
    "card_politics",
    "card_warfare",
    "card_diplomacy",
    "cardsReady",
    "passed",
    "phase_strategy",
    "phase_action",
    "phase_status",
    "phase_agenda",
    "evaluate",
];

pub const FEATURE_COUNT: usize = FEATURE_NAMES.len();

fn sum(values: &[f64]) -> f64 {
    values.iter().fold(0.0, |a, &b| a + b)
}
fn max(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().fold(f64::NEG_INFINITY, |m, &v| crate::bots::value::js_max(m, v))
    }
}
fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        sum(values) / values.len() as f64
    }
}

pub fn features(state: &GameState, id: PlayerId) -> Vec<f32> {
    let player = &state.players[&id];
    let others: Vec<PlayerId> =
        state.seating.iter().copied().filter(|&o| o != id && !state.players[&o].eliminated).collect();
    let mut out: Vec<f32> = Vec::with_capacity(FEATURE_COUNT);
    let mut put = |v: f64| out.push(v as f32);

    let vp = victory_points(state, id) as f64;
    let other_vps: Vec<f64> = others.iter().map(|&o| victory_points(state, o) as f64).collect();
    put(state.round as f64);
    put(vp);
    put(max(&other_vps));
    put(mean(&other_vps));
    put(vp - max(&other_vps));
    put(state.options.victory_points as f64 - vp);

    let outlook = objective_outlook(state, id, 1.0, None);
    let is_secret = |o: &str| player.secret_objectives.iter().any(|s| s == o);
    let (secrets, publics): (Vec<_>, Vec<_>) = outlook.iter().partition(|o| is_secret(&o.objective));
    let met_points = |list: &[&crate::bots::value::Outlook]| {
        sum(&list.iter().filter(|o| o.met).map(|o| o.points as f64).collect::<Vec<_>>())
    };
    let progress = |list: &[&crate::bots::value::Outlook]| {
        sum(&list.iter().filter(|o| !o.met).map(|o| o.points as f64 * js_pow(o.fraction, 2.0)).collect::<Vec<_>>())
    };
    put(met_points(&publics));
    put(met_points(&secrets));
    put(progress(&publics));
    put(progress(&secrets));
    put(state.public_objectives.iter().filter(|o| o.revealed && !o.scored_by.contains(&id)).count() as f64);
    put(if state.systems[&player.home].planets.iter().all(|n| state.planets[n].controller == Some(id)) { 1.0 } else { 0.0 });
    put(player.secret_objectives.len() as f64);
    put(player.scored_secrets.len() as f64);

    let planets = controlled_planets(state, id);
    let ready: Vec<_> = planets.iter().filter(|p| !p.exhausted).collect();
    put(planets.len() as f64);
    put(sum(&planets.iter().map(|p| planet_resources(state, &p.name) as f64).collect::<Vec<_>>()));
    put(sum(&planets.iter().map(|p| planet_influence(state, &p.name) as f64).collect::<Vec<_>>()));
    put(sum(&ready.iter().map(|p| planet_resources(state, &p.name) as f64).collect::<Vec<_>>()));
    put(sum(&ready.iter().map(|p| planet_influence(state, &p.name) as f64).collect::<Vec<_>>()));
    put(sum(&planets.iter().map(|p| planet_tech_specialties(state, &p.name).len() as f64).collect::<Vec<_>>()));
    put(planets.iter().filter(|p| is_legendary(state, &p.name)).count() as f64);
    put(if state.planets.get(MECATOL_REX).is_some_and(|p| p.controller == Some(id)) { 1.0 } else { 0.0 });
    let other_planets: Vec<f64> = others.iter().map(|&o| controlled_planets(state, o).len() as f64).collect();
    put(max(&other_planets));
    put(mean(&other_planets));

    put(player.trade_goods as f64);
    put(player.commodities as f64);
    put(player.commodity_limit as f64);
    put(player.pools.tactic as f64);
    put(player.pools.fleet as f64);
    put(player.pools.strategy as f64);
    put(player.technologies.len() as f64);
    for color in TECH_COLORS {
        put(player
            .technologies
            .iter()
            .filter(|t| technologies_by_id().get(t.as_str()).is_some_and(|d| d.color == Some(color)))
            .count() as f64);
    }
    put(max(&others.iter().map(|o| state.players[o].technologies.len() as f64).collect::<Vec<_>>()));
    put(player.action_cards.len() as f64);
    put(player.promissory_notes.len() as f64);

    let armies = army_worths(state);
    let mut ships = 0.0;
    let mut ground_forces = 0;
    for system in state.systems.values() {
        let group = system.space.get(&id);
        for kind in unit_types(group) {
            if is_ship(kind) {
                ships += unit_worth(state, id, kind) * count_of(group, kind) as f64;
            }
        }
    }
    let mut docks = 0;
    let mut pds = 0;
    for planet in state.planets.values() {
        let group = planet.units.get(&id);
        ground_forces += count_of(group, UnitType::Infantry) + count_of(group, UnitType::Mech);
        docks += count_of(group, UnitType::Spacedock);
        pds += count_of(group, UnitType::Pds);
    }
    let other_armies: Vec<f64> = others.iter().map(|o| armies.get(o).copied().unwrap_or(0.0)).collect();
    let neighbours = neighbors_of(state, id);
    put(armies.get(&id).copied().unwrap_or(0.0));
    put(ships);
    put(ground_forces as f64);
    put(docks as f64);
    put(pds as f64);
    put(sum(&other_armies));
    put(max(&other_armies));
    put(sum(&neighbours.iter().map(|o| armies.get(o).copied().unwrap_or(0.0)).collect::<Vec<_>>()));
    put(neighbours.len() as f64);
    put(home_threat(state, id));
    put(systems_with_units(state, id).len() as f64);
    put(systems_with_ships(state, id).len() as f64);

    let held: Vec<String> = player.strategy_cards.iter().map(|c| strategy_kind(&c.id)).collect();
    for kind in CARD_KINDS {
        put(if held.iter().any(|h| h == kind) { 1.0 } else { 0.0 });
    }
    put(player.strategy_cards.iter().filter(|c| !c.exhausted).count() as f64);
    put(if player.passed { 1.0 } else { 0.0 });
    for phase in PHASES {
        put(if state.phase == phase { 1.0 } else { 0.0 });
    }
    put(evaluate_with(state, id, &HAND_WEIGHTS, false) / HAND_WEIGHTS.vp);

    assert_eq!(out.len(), FEATURE_COUNT, "Wrote {} of {FEATURE_COUNT} features", out.len());
    out
}
