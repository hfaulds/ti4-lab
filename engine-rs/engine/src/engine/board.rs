//! Port of app/game/engine/board.ts: systems and planets, adjacency, fleets
//! and movement.
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

use indexmap::IndexSet;

use crate::data::{
    attachments_by_id, is_ship, system_data, Anomaly, AttachmentData, OptimalSpend, Planet, PlanetTrait, System,
    SystemType, TechSpecialty, TotalSpend, INFINITY,
};
use crate::engine::helpers::{
    any_unit, count_of, has_ships, has_tech, players_with, total_units, unit_of, unit_types,
};
use crate::engine::{GameError, Result};
use crate::state::{
    FactionId, GameState, PlanetState, PlayerId, SystemKey, SystemState, TiMap, Tile, UnitGroup, UnitType, Wormhole,
};
use crate::util::hex_distance::{build_hex_graph, get_positions_within_distance, tile_position, BuildHexGraphOptions};

pub const MECATOL_REX: &str = "Mecatol Rex";
pub const CREUSS_GATE_ID: &str = "17";
pub const WORMHOLE_NEXUS_ID: &str = "82";
pub const MALLICE: &str = "Mallice";
pub const OFF_BOARD: i32 = 1000;

/// Systems the draft tool has no tile for but the game needs.
fn extra_systems() -> &'static HashMap<&'static str, System> {
    static EXTRA: OnceLock<HashMap<&'static str, System>> = OnceLock::new();
    EXTRA.get_or_init(|| {
        HashMap::from([(
            CREUSS_GATE_ID,
            System {
                id: CREUSS_GATE_ID.to_string(),
                faction: None,
                planets: vec![],
                kind: SystemType::Green,
                anomalies: vec![],
                wormholes: vec![Wormhole::Delta],
                hyperlanes: None,
                total_spend: TotalSpend { resources: 0, influence: 0 },
                optimal_spend: OptimalSpend { resources: 0, influence: 0, flex: 0 },
                rotation: None,
            },
        )])
    })
}

pub fn system_info(system_id: &str) -> Option<&'static System> {
    system_data().get(system_id).or_else(|| extra_systems().get(system_id))
}

pub fn info_of(system: &SystemState) -> Option<&'static System> {
    system_info(&system.system_id)
}

pub fn system_of(state: &GameState, key: SystemKey) -> Result<&SystemState> {
    state.systems.get(&key).ok_or_else(|| GameError::new("That system is not on the board."))
}

pub fn system_of_mut(state: &mut GameState, key: SystemKey) -> Result<&mut SystemState> {
    state.systems.get_mut(&key).ok_or_else(|| GameError::new("That system is not on the board."))
}

pub fn planet_of<'a>(state: &'a GameState, name: &str) -> Result<&'a PlanetState> {
    state.planets.get(name).ok_or_else(|| GameError::new(format!("Unknown planet {name}.")))
}

pub fn planet_of_mut<'a>(state: &'a mut GameState, name: &str) -> Result<&'a mut PlanetState> {
    state.planets.get_mut(name).ok_or_else(|| GameError::new(format!("Unknown planet {name}.")))
}

pub const MIRAGE: &str = "Mirage";

/// Planets that arrive during play rather than printed on a tile.
fn extra_planets() -> &'static HashMap<&'static str, Planet> {
    static EXTRA: OnceLock<HashMap<&'static str, Planet>> = OnceLock::new();
    EXTRA.get_or_init(|| {
        HashMap::from([(
            MIRAGE,
            Planet {
                name: MIRAGE.to_string(),
                traits: Some(vec![PlanetTrait::Cultural]),
                tech: None,
                resources: 1,
                influence: 2,
                legendary: Some(true),
                legendary_title: Some("Mirage Flight Academy".to_string()),
                legendary_description: Some(
                    "You may exhaust this card at the end of your turn to place up to 2 fighters from your reinforcements in any system that contains 1 or more of your ships."
                        .to_string(),
                ),
                trade_station: None,
            },
        )])
    })
}

pub fn planet_info(state: &GameState, name: &str) -> Option<&'static Planet> {
    let planet = state.planets.get(name)?;
    info_of(&state.systems[&planet.system])
        .and_then(|info| info.planets.iter().find(|p| p.name == name))
        .or_else(|| extra_planets().get(name))
}

fn attachments_of(planet: &PlanetState) -> Vec<&'static AttachmentData> {
    planet.attachments.iter().filter_map(|id| attachments_by_id().get(id).copied()).collect()
}

/// Laws attached to planets that change their values: (resources, influence).
fn law_attachment(id: &str) -> Option<(i32, i32)> {
    match id {
        "core_mining" => Some((2, 0)),
        "senate_sanctuary" => Some((0, 2)),
        "terraforming_initiative" => Some((1, 1)),
        _ => None,
    }
}

fn law_bonus(planet: &PlanetState, resources: bool) -> i32 {
    planet
        .attachments
        .iter()
        .map(|a| law_attachment(a).map_or(0, |(r, i)| if resources { r } else { i }))
        .sum()
}

/// 4X41C "Helios": +1 resource on its planet, or +2 once upgraded.
fn helios_bonus(state: &GameState, name: &str) -> i32 {
    let Some(planet) = state.planets.get(name) else { return 0 };
    for (&owner, group) in &planet.units {
        if count_of(Some(group), UnitType::Spacedock) == 0 {
            continue;
        }
        let dock = unit_of(state, owner, UnitType::Spacedock);
        match dock.as_ref().map(|d| d.id.as_str()) {
            Some("bastion_spacedock2") => return 2,
            Some("bastion_spacedock") => return 1,
            _ => {}
        }
    }
    0
}

fn planet_state<'a>(state: &'a GameState, name: &str) -> &'a PlanetState {
    state
        .planets
        .get(name)
        .unwrap_or_else(|| panic!("Cannot read properties of undefined (reading 'attachments')"))
}

pub fn planet_resources(state: &GameState, name: &str) -> i32 {
    let base = planet_info(state, name).map_or(0, |p| p.resources) + helios_bonus(state, name);
    let planet = planet_state(state, name);
    attachments_of(planet).iter().fold(base + law_bonus(planet, true), |sum, a| sum + a.resources)
}

pub fn planet_influence(state: &GameState, name: &str) -> i32 {
    let base = planet_info(state, name).map_or(0, |p| p.influence);
    let planet = planet_state(state, name);
    attachments_of(planet).iter().fold(base + law_bonus(planet, false), |sum, a| sum + a.influence)
}

pub fn planet_tech_specialties(state: &GameState, name: &str) -> Vec<TechSpecialty> {
    let mut result: Vec<TechSpecialty> = planet_info(state, name).and_then(|p| p.tech.clone()).unwrap_or_default();
    for a in attachments_of(planet_state(state, name)) {
        result.extend(a.tech_specialty.iter().copied());
    }
    result
}

/// Attachments that give a planet every trait (Terraform).
const ALL_TRAITS: [&str; 1] = ["titanspn"];

pub fn planet_traits(state: &GameState, name: &str) -> Vec<PlanetTrait> {
    let every = state
        .planets
        .get(name)
        .is_some_and(|p| p.attachments.iter().any(|a| ALL_TRAITS.contains(&a.as_str())));
    if every {
        return vec![PlanetTrait::Cultural, PlanetTrait::Hazardous, PlanetTrait::Industrial];
    }
    planet_info(state, name).and_then(|p| p.traits.clone()).unwrap_or_default()
}

pub fn is_legendary(state: &GameState, name: &str) -> bool {
    planet_info(state, name).is_some_and(|p| p.legendary == Some(true))
        || attachments_of(planet_state(state, name)).iter().any(|a| a.legendary == Some(true))
}

pub fn is_home_system(system: &SystemState) -> bool {
    system.home_of.is_some()
}

/// The Demilitarized Zone law or exploration card is attached.
pub fn is_demilitarized(planet: &PlanetState) -> bool {
    planet.attachments.iter().any(|a| a == "demilitarized_zone" || a == "dmz")
}

pub fn controlled_planets(state: &GameState, player: PlayerId) -> Vec<&PlanetState> {
    state.planets.values().filter(|p| p.controller == Some(player)).collect()
}

pub fn anomalies_of(system: &SystemState) -> Vec<Anomaly> {
    info_of(system).map_or_else(Vec::new, |i| i.anomalies.clone())
}

pub fn has_anomaly(system: &SystemState, anomaly: Anomaly) -> bool {
    info_of(system).is_some_and(|i| i.anomalies.contains(&anomaly))
}

/// Owners of a Vuil'raith dimensional tear (space dock) in a system.
pub fn tear_owners(state: &GameState, system: &SystemState) -> Vec<PlayerId> {
    state
        .seating
        .iter()
        .copied()
        .filter(|id| {
            state.players[id].faction == FactionId::Vulraith
                && (count_of(system.space.get(id), UnitType::Spacedock) > 0
                    || system.planets.iter().any(|p| {
                        count_of(state.planets.get(p).and_then(|p| p.units.get(id)), UnitType::Spacedock) > 0
                    }))
        })
        .collect()
}

/// A gravity rift, printed or made by a dimensional tear.
pub fn is_gravity_rift(state: &GameState, system: &SystemState) -> bool {
    has_anomaly(system, Anomaly::GravityRift) || !tear_owners(state, system).is_empty()
}

fn dedupe(items: impl IntoIterator<Item = Wormhole>) -> Vec<Wormhole> {
    let set: IndexSet<Wormhole> = items.into_iter().collect();
    set.into_iter().collect()
}

pub fn wormholes_of(system: &SystemState) -> Vec<Wormhole> {
    let printed = info_of(system)
        .map(|i| i.wormholes.as_slice())
        .unwrap_or(&[])
        .iter()
        .copied()
        .filter(|w| !system.inactive_wormholes.contains(w));
    dedupe(printed.chain(system.added_wormholes.iter().copied()))
}

// --- Adjacency ------------------------------------------------------------

type Neighbors = Rc<HashMap<i32, Vec<i32>>>;

thread_local! {
    static PHYSICAL_CACHE: RefCell<HashMap<String, Neighbors>> = RefCell::new(HashMap::new());
}

/// Tiles that touch, or are joined by hyperlanes.
fn physical_neighbors(map: &TiMap) -> Neighbors {
    let cache_key = map
        .iter()
        .map(|t| match t {
            Tile::System { system_id, rotation, .. } => format!("{system_id}@{}", rotation.unwrap_or(0)),
            _ => "-".to_string(),
        })
        .collect::<Vec<_>>()
        .join(",");
    if let Some(cached) = PHYSICAL_CACHE.with(|c| c.borrow().get(&cache_key).cloned()) {
        return cached;
    }

    let graph = build_hex_graph(map, BuildHexGraphOptions::default());
    let is_system = |idx: usize| match map.get(idx) {
        Some(Tile::System { system_id, .. }) => system_info(system_id).is_none_or(|s| s.kind != SystemType::Hyperlane),
        _ => false,
    };
    let mut neighbors = HashMap::new();
    for idx in 0..map.len() {
        if !is_system(idx) {
            continue;
        }
        let reachable = get_positions_within_distance(&graph, idx, 1);
        neighbors.insert(
            idx as i32,
            reachable.keys().copied().filter(|&other| other != idx && is_system(other)).map(|o| o as i32).collect(),
        );
    }
    let neighbors = Rc::new(neighbors);
    PHYSICAL_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() > 50 {
            cache.clear();
        }
        cache.insert(cache_key, neighbors.clone());
    });
    neighbors
}

/// Systems whose tiles touch or are joined by a hyperlane.
pub fn physically_adjacent(state: &GameState, a: SystemKey, b: SystemKey) -> bool {
    state.systems.get(&a).is_some_and(|s| s.on_board)
        && physical_neighbors(&state.map).get(&a).is_some_and(|n| n.contains(&b))
}

fn law_in_force(state: &GameState, law: &str) -> bool {
    state.laws.iter().any(|l| l.id == law && l.outcome.as_deref() != Some("Against"))
}

fn tactical_flag(state: &GameState, flag: &str) -> bool {
    state.tactical.as_ref().and_then(|t| t.flags.as_ref()).is_some_and(|f| f.iter().any(|x| x == flag))
}

/// Wormholes in a system, including the delta wormhole the Creuss flagship
/// carries and the alpha and beta wormholes Lazax Gate Folding lends Mecatol
/// Rex during the Winnu's tactical actions.
pub fn wormholes_in(state: &GameState, system: &SystemState, mover: Option<PlayerId>) -> Vec<Wormhole> {
    let wormholes = wormholes_of(system);
    let mut extra: Vec<Wormhole> = Vec::new();
    for (&owner, group) in &system.space {
        if count_of(Some(group), UnitType::Flagship) > 0
            && unit_of(state, owner, UnitType::Flagship).is_some_and(|u| u.id == "ghost_flagship")
        {
            extra.push(Wormhole::Delta);
        }
    }
    if let Some(mover) = mover {
        if state.tactical.as_ref().is_some_and(|t| t.player == mover)
            && system.planets.iter().any(|p| p == MECATOL_REX)
            && state.planets.get(MECATOL_REX).and_then(|p| p.controller) != Some(mover)
            && has_tech(state, mover, &["lgf"])
        {
            extra.push(Wormhole::Alpha);
            extra.push(Wormhole::Beta);
        }
    }
    if extra.is_empty() {
        wormholes
    } else {
        dedupe(wormholes.into_iter().chain(extra))
    }
}

const ALPHA_BETA: [Wormhole; 2] = [Wormhole::Alpha, Wormhole::Beta];

fn faction_of(state: &GameState, id: PlayerId) -> Option<FactionId> {
    state.players.get(&id).map(|p| p.faction)
}

/// Systems adjacent to `key`. With `mover`, also the adjacency that only a
/// moving player enjoys: Quantum Entanglement, Lost Star Chart, Spatial
/// Conduit Cylinder, and the Enforced Travel Ban law cutting alpha and beta
/// wormholes during movement.
pub fn adjacent_systems(state: &GameState, key: SystemKey, mover: Option<PlayerId>) -> Vec<SystemKey> {
    let Some(system) = state.systems.get(&key) else { return Vec::new() };
    let mut adjacent: IndexSet<SystemKey> = IndexSet::new();
    if system.on_board {
        if let Some(n) = physical_neighbors(&state.map).get(&key) {
            adjacent.extend(n.iter().copied());
        }
    }
    let flag = |name: &str| mover.is_some_and(|m| tactical_flag(state, &format!("{name}:{m}")));
    let entangled = mover.is_some_and(|m| faction_of(state, m) == Some(FactionId::Creuss));
    let travel_ban = mover.is_some() && law_in_force(state, "travel_ban");
    let linked = law_in_force(state, "wormhole_recon") || entangled || flag("lostStar");

    let sovereignty = mover.is_some() && law_in_force(state, "nexus");
    let sundered = mover.is_some_and(|m| faction_of(state, m) == Some(FactionId::Crimson));
    let usable = |wormholes: Vec<Wormhole>, of: &SystemState| -> Vec<Wormhole> {
        if mover.is_some() && state.severed.as_ref().is_some_and(|s| s.contains(&of.key)) {
            return Vec::new();
        }
        if sundered {
            return wormholes.into_iter().filter(|&w| w == Wormhole::Epsilon).collect();
        }
        if (travel_ban && !entangled) || (sovereignty && of.system_id == WORMHOLE_NEXUS_ID) {
            wormholes.into_iter().filter(|w| !ALPHA_BETA.contains(w)).collect()
        } else {
            wormholes
        }
    };
    let wormholes = usable(wormholes_in(state, system, mover), system);
    if !wormholes.is_empty() {
        let alpha_or_beta = linked && wormholes.iter().any(|w| ALPHA_BETA.contains(w));
        for other in state.systems.values() {
            if other.key == key {
                continue;
            }
            let theirs = usable(wormholes_in(state, other, mover), other);
            if theirs.iter().any(|w| wormholes.contains(w))
                || (alpha_or_beta && theirs.iter().any(|w| ALPHA_BETA.contains(w)))
            {
                adjacent.insert(other.key);
            }
        }
    }
    // Emissary Taivra joins the active system to every system with a wormhole.
    if let (Some(_), true, Some(tactical)) = (mover, flag("taivra"), state.tactical.as_ref()) {
        let active = tactical.system;
        if key == active {
            for other in state.systems.values() {
                if other.key != key && !wormholes_in(state, other, mover).is_empty() {
                    adjacent.insert(other.key);
                }
            }
        } else if !wormholes_in(state, system, mover).is_empty() {
            adjacent.insert(active);
        }
    }
    // Spatial Conduit Cylinder joins the active system to every system with
    // the player's units.
    if let (Some(m), true, Some(tactical)) = (mover, flag("scc"), state.tactical.as_ref()) {
        let active = tactical.system;
        let has_units = |k: SystemKey| {
            let s = &state.systems[&k];
            total_units(s.space.get(&m), any_unit) > 0
                || s.planets.iter().any(|p| total_units(state.planets[p].units.get(&m), any_unit) > 0)
        };
        if key == active {
            for other in state.systems.values() {
                if other.key != key && has_units(other.key) {
                    adjacent.insert(other.key);
                }
            }
        } else if has_units(key) {
            adjacent.insert(active);
        }
    }
    adjacent.into_iter().filter(|k| state.systems.contains_key(k)).collect()
}

pub fn are_adjacent(state: &GameState, a: SystemKey, b: SystemKey, mover: Option<PlayerId>) -> bool {
    adjacent_systems(state, a, mover).contains(&b)
}

/// A tile with at least one side not touching another tile (LRR 39.2).
pub fn is_on_edge(state: &GameState, key: SystemKey) -> bool {
    let Some(system) = state.systems.get(&key) else { return false };
    if !system.on_board {
        return true;
    }
    let Some(tile) = usize::try_from(key).ok().and_then(|k| state.map.get(k)) else { return false };
    let position = tile_position(tile);
    const OFFSETS: [(i32, i32); 6] = [(0, -1), (1, -1), (1, 0), (0, 1), (-1, 1), (-1, 0)];
    OFFSETS.iter().any(|(dx, dy)| {
        let found = state.map.iter().find(|t| {
            let p = tile_position(t);
            p.x == position.x + dx && p.y == position.y + dy
        });
        !matches!(found, Some(Tile::System { .. }))
    })
}

pub fn systems_with_units(state: &GameState, player: PlayerId) -> Vec<&SystemState> {
    state
        .systems
        .values()
        .filter(|system| {
            total_units(system.space.get(&player), any_unit) > 0
                || system.planets.iter().any(|p| total_units(state.planets[p].units.get(&player), any_unit) > 0)
        })
        .collect()
}

pub fn systems_with_ships(state: &GameState, player: PlayerId) -> Vec<&SystemState> {
    state.systems.values().filter(|s| has_ships(s.space.get(&player))).collect()
}

/// Systems where a player has a unit or controls a planet (for neighbors).
pub fn presence(state: &GameState, player: PlayerId) -> Vec<SystemKey> {
    state
        .systems
        .values()
        .filter(|system| {
            total_units(system.space.get(&player), any_unit) > 0
                || system.planets.iter().any(|p| {
                    let planet = &state.planets[p];
                    planet.controller == Some(player) || total_units(planet.units.get(&player), any_unit) > 0
                })
        })
        .map(|s| s.key)
        .collect()
}

pub fn are_neighbors(state: &GameState, a: PlayerId, b: PlayerId) -> bool {
    if a == b {
        return false;
    }
    let theirs: std::collections::HashSet<SystemKey> = presence(state, b).into_iter().collect();
    presence(state, a)
        .into_iter()
        .any(|key| theirs.contains(&key) || adjacent_systems(state, key, None).iter().any(|k| theirs.contains(k)))
}

pub fn neighbors_of(state: &GameState, player: PlayerId) -> Vec<PlayerId> {
    state
        .seating
        .iter()
        .copied()
        .filter(|&other| !state.players[&other].eliminated && are_neighbors(state, player, other))
        .collect()
}

// --- Fleets ---------------------------------------------------------------

pub fn other_ship_owners(system: &SystemState, player: PlayerId) -> Vec<PlayerId> {
    players_with(&system.space, |g| has_ships(Some(g))).into_iter().filter(|&id| id != player).collect()
}

pub fn capacity_in(state: &GameState, key: SystemKey, player: PlayerId) -> Result<i32> {
    let system = system_of(state, key)?;
    let group = system.space.get(&player);
    let mut capacity = 0;
    for kind in unit_types(group) {
        capacity += unit_of(state, player, kind).and_then(|u| u.capacity).unwrap_or(0) * count_of(group, kind);
    }
    Ok(capacity)
}

/// Fighters that space docks in the system hold without using capacity.
pub fn dock_fighter_allowance(state: &GameState, key: SystemKey, player: PlayerId) -> Result<i32> {
    let system = system_of(state, key)?;
    let docks = system
        .planets
        .iter()
        .map(|p| count_of(state.planets[p].units.get(&player), UnitType::Spacedock))
        .sum::<i32>()
        + count_of(system.space.get(&player), UnitType::Spacedock);
    // Dimensional tears hold 6 fighters, or 12 once upgraded.
    let dock = unit_of(state, player, UnitType::Spacedock);
    let per_dock = match dock.as_ref().map(|d| d.id.as_str()) {
        Some("cabal_spacedock2") => 12,
        Some("cabal_spacedock") => 6,
        _ => 3,
    };
    Ok(docks * per_dock)
}

/// Aerie Sentinels ride for free with ships that have capacity.
pub fn free_riders(state: &GameState, player: PlayerId, group: Option<&UnitGroup>) -> i32 {
    if unit_of(state, player, UnitType::Mech).is_some_and(|u| u.id == "argent_mech")
        && !state.laws.iter().any(|law| law.id == "articles_war" && law.outcome.as_deref() != Some("Against"))
    {
        count_of(group, UnitType::Mech)
    } else {
        0
    }
}

pub fn non_fighter_ships(state: &GameState, key: SystemKey, player: PlayerId) -> Result<i32> {
    let group = system_of(state, key)?.space.get(&player);
    Ok(total_units(group, |kind| is_ship(kind) && kind != UnitType::Fighter))
}

/// Non-fighter ships a player may have in one system (Armada adds 2);
/// `INFINITY` with Dark Talon.
pub fn fleet_limit(state: &GameState, player: PlayerId) -> i32 {
    let p = &state.players[&player];
    if p.used.as_ref().is_some_and(|u| u.iter().any(|x| x == "darktalon")) {
        return INFINITY;
    }
    p.pools.fleet
        + p.edict_tokens.as_ref().map_or(0, |t| t.len() as i32)
        + if p.faction == FactionId::Barony { 2 } else { 0 }
}

/// Describes why a player's units in a system break fleet supply or capacity,
/// or returns `None` when the fleet is legal.
pub fn fleet_problem(state: &GameState, key: SystemKey, player: PlayerId) -> Result<Option<String>> {
    let system = system_of(state, key)?;
    let group = system.space.get(&player);
    let fighters = count_of(group, UnitType::Fighter);
    let capacity = capacity_in(state, key, player)?;
    let ground_forces = count_of(group, UnitType::Infantry) + count_of(group, UnitType::Mech)
        - if capacity > 0 { free_riders(state, player, group) } else { 0 };
    let uncounted = fighters.min(dock_fighter_allowance(state, key, player)?);
    let mut excess = 0.max(fighters - uncounted + ground_forces - capacity);

    // Upgraded fighters may fly without a carrier, counting against the fleet
    // pool instead (LRR Fighter II).
    let mut fleet = non_fighter_ships(state, key, player)?;
    let fighter = unit_of(state, player, UnitType::Fighter);
    if excess > 0 {
        if let Some(fighter) = fighter.as_ref().filter(|f| f.movement.is_some_and(|m| m != 0)) {
            let free_fighters = excess.min(fighters - uncounted);
            // Hybrid Crystal Fighter II counts as half a ship.
            fleet += if fighter.id == "naalu_fighter2" {
                (free_fighters as f64 / 2.0).ceil() as i32
            } else {
                free_fighters
            };
            excess -= free_fighters;
        }
    }
    if excess > 0 {
        return Ok(Some(format!(
            "That leaves {excess} more fighters and ground forces than your ships can carry."
        )));
    }
    let limit = fleet_limit(state, player);
    if fleet > limit {
        return Ok(Some(format!("That is {fleet} ships in one system, but your fleet pool supports {limit}.")));
    }
    Ok(None)
}

// --- Movement -------------------------------------------------------------

/// `MoveRules`. Optional booleans of the TypeScript type are plain `bool`s
/// (undefined reads as false).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MoveRules {
    pub player: PlayerId,
    pub destination: SystemKey,
    /// Nebulae do not slow or stop these ships (Voidborn, Nav Suite).
    pub ignore_nebulae: bool,
    /// Gravity rifts neither help nor roll for these ships (Nav Suite).
    pub ignore_rifts: bool,
    /// Ships of these players do not block movement (Aetherpassage).
    pub pass_through: Option<Vec<PlayerId>>,
    /// Systems the moving ships count as adjacent to (Memoria and the Nomad's mechs).
    pub extra_adjacent: Option<Vec<SystemKey>>,
    /// Ships may pass through other players' fleets (Light/Wave Deflector).
    pub ignore_blockades: bool,
    /// Ships may enter asteroid fields (Antimass Deflectors).
    pub enter_asteroids: bool,
    /// Ships may move through and into supernovas (Gashlai Physiology, Magmus Reactor).
    pub enter_supernovas: bool,
    /// Ships may move through nebulae (Shared Research).
    pub through_nebulae: bool,
}

/// The group `moveRulesFor` narrows the rules to.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MoveGroup {
    pub origin: Option<SystemKey>,
    pub ships: Option<Vec<UnitType>>,
}

/// How a player's ships may move this tactical action. `group.ships` and
/// `group.origin` narrow it to one group: the Yssaril flagship and In the
/// Silence of Space let only some ships pass through other fleets.
pub fn move_rules_for(state: &GameState, player: PlayerId, destination: SystemKey, group: &MoveGroup) -> MoveRules {
    let silenced = group.origin.is_some_and(|o| tactical_flag(state, &format!("silence@{o}:{player}")));
    let flagship_only = |unit_id: &str| {
        group.ships.as_ref().is_some_and(|ships| {
            !ships.is_empty()
                && ships.iter().all(|&kind| {
                    kind == UnitType::Flagship
                        && unit_of(state, player, kind).is_some_and(|u| u.id.starts_with(unit_id))
                })
        })
    };
    let flagged = |flag: &str| tactical_flag(state, &format!("{flag}:{player}"));
    let nav_suite = flagged("navsuite");
    let faction = state.players.get(&player).map(|p| p.faction);
    // Memoria counts as adjacent to every system with the Nomad's mechs.
    let mech_systems = if flagship_only("nomad_flagship") {
        Some(
            state
                .systems
                .values()
                .filter(|s| {
                    count_of(s.space.get(&player), UnitType::Mech) > 0
                        || s.planets.iter().any(|p| count_of(state.planets[p].units.get(&player), UnitType::Mech) > 0)
                })
                .map(|s| s.key)
                .collect(),
        )
    } else {
        None
    };
    MoveRules {
        player,
        destination,
        ignore_blockades: has_tech(state, player, &["lwd"]) || silenced || flagship_only("yssaril_flagship"),
        enter_asteroids: has_tech(state, player, &["amd"]) || nav_suite,
        enter_supernovas: faction == Some(FactionId::Muaat) || has_tech(state, player, &["mr"]) || nav_suite,
        through_nebulae: state.laws.iter().any(|l| l.id == "shared_research" && l.outcome.as_deref() != Some("Against")),
        ignore_nebulae: nav_suite || faction == Some(FactionId::Empyrean),
        ignore_rifts: nav_suite,
        pass_through: Some(state.seating.iter().copied().filter(|other| flagged(&format!("aether@{other}"))).collect()),
        extra_adjacent: mech_systems,
    }
}

fn can_enter(state: &GameState, key: SystemKey, rules: &MoveRules) -> bool {
    let Some(system) = state.systems.get(&key) else { return false };
    if has_anomaly(system, Anomaly::Supernova) && !rules.enter_supernovas {
        return false;
    }
    if has_anomaly(system, Anomaly::AsteroidField) && !rules.enter_asteroids {
        return false;
    }
    // A nebula can only be entered as the active system.
    if has_anomaly(system, Anomaly::Nebula) && key != rules.destination && !rules.through_nebulae && !rules.ignore_nebulae
    {
        return false;
    }
    true
}

fn can_leave(state: &GameState, key: SystemKey, rules: &MoveRules) -> bool {
    if key == rules.destination {
        return true;
    }
    let system = &state.systems[&key];
    // Aerie Hololattice: no passing through systems with the Argent's structures.
    let hololattice = state.seating.iter().any(|&other| {
        other != rules.player
            && has_tech(state, other, &["ah"])
            && system.planets.iter().any(|p| {
                unit_types(state.planets[p].units.get(&other))
                    .iter()
                    .any(|&t| t == UnitType::Pds || t == UnitType::Spacedock)
            })
    });
    if hololattice {
        return false;
    }
    let blockers: Vec<PlayerId> = other_ship_owners(system, rules.player)
        .into_iter()
        .filter(|other| !rules.pass_through.as_ref().is_some_and(|p| p.contains(other)))
        .collect();
    rules.ignore_blockades || blockers.is_empty()
}

/// Systems a ship can step to next: adjacent ones, and any the rules add.
fn next_steps(state: &GameState, key: SystemKey, rules: &MoveRules) -> Vec<SystemKey> {
    let mut steps: IndexSet<SystemKey> = adjacent_systems(state, key, Some(rules.player)).into_iter().collect();
    if let Some(extra) = &rules.extra_adjacent {
        steps.extend(extra.iter().copied());
    }
    steps.into_iter().collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub path: Vec<SystemKey>,
    pub rifts: i32,
}

/// Number of gravity rifts a path moves out of or through.
pub fn rifts_exited(state: &GameState, path: &[SystemKey], rules: Option<&MoveRules>) -> i32 {
    if rules.is_some_and(|r| r.ignore_rifts) {
        return 0;
    }
    let before_last = &path[..path.len().saturating_sub(1)];
    before_last.iter().filter(|key| is_gravity_rift(state, &state.systems[key])).count() as i32
}

/// Gravity rifts a player's ships roll for on a path: not the Vuil'raith's own
/// dimensional tears, and none at all with the Crucible or Nav Suite.
pub fn rift_rolls(state: &GameState, path: &[SystemKey], rules: &MoveRules) -> i32 {
    let player = rules.player;
    if rules.ignore_rifts || tactical_flag(state, &format!("crucible:{player}")) {
        return 0;
    }
    let before_last = &path[..path.len().saturating_sub(1)];
    before_last
        .iter()
        .filter(|key| {
            let system = &state.systems[key];
            if has_anomaly(system, Anomaly::GravityRift) {
                return true;
            }
            let tears = tear_owners(state, system);
            !tears.is_empty() && !tears.contains(&player)
        })
        .count() as i32
}

/// Checks a path a ship intends to fly. `path` starts at the origin and ends
/// in the active system.
pub fn route_problem(state: &GameState, path: &[SystemKey], movement: i32, rules: &MoveRules) -> Option<String> {
    if path.len() < 2 {
        return Some("A route needs an origin and a destination.".to_string());
    }
    if path[path.len() - 1] != rules.destination {
        return Some("Ships must end their movement in the active system.".to_string());
    }
    let origin = &state.systems[&path[0]];
    let mut allowance = if has_anomaly(origin, Anomaly::Nebula) && !rules.ignore_nebulae { 1 } else { movement };
    allowance += rifts_exited(state, path, Some(rules));
    if path.len() as i32 - 1 > allowance {
        return Some("That ship cannot move that far.".to_string());
    }
    for i in 1..path.len() {
        if !next_steps(state, path[i - 1], rules).contains(&path[i]) {
            return Some("That route passes between systems that are not adjacent.".to_string());
        }
        if !can_enter(state, path[i], rules) {
            return Some("That route enters a system ships cannot move into.".to_string());
        }
        let is_last = i == path.len() - 1;
        if !is_last && !can_leave(state, path[i], rules) {
            return Some("That route passes through another player's ships.".to_string());
        }
    }
    None
}

/// Finds the best route to the active system for a ship with the given move
/// value, preferring routes that avoid gravity rifts and then shorter ones.
pub fn find_route(state: &GameState, from: SystemKey, movement: i32, rules: &MoveRules) -> Option<Route> {
    let origin = state.systems.get(&from)?;
    let base_move = if has_anomaly(origin, Anomaly::Nebula) && !rules.ignore_nebulae { 1 } else { movement };
    let max_rifts = 3;

    struct Node {
        key: SystemKey,
        path: Vec<SystemKey>,
        rifts: i32,
    }
    let mut best: Option<Route> = None;
    let mut seen: HashMap<(SystemKey, i32), i32> = HashMap::new();
    let mut frontier = vec![Node { key: from, path: vec![from], rifts: 0 }];

    while !frontier.is_empty() {
        let mut next: Vec<Node> = Vec::new();
        for node in &frontier {
            let steps = node.path.len() as i32 - 1;
            if node.key == rules.destination && steps > 0 {
                let better = match &best {
                    None => true,
                    Some(b) => node.rifts < b.rifts || (node.rifts == b.rifts && node.path.len() < b.path.len()),
                };
                if better {
                    best = Some(Route { path: node.path.clone(), rifts: node.rifts });
                }
            }
            if steps > 0 && !can_leave(state, node.key, rules) {
                continue;
            }
            let rifts = node.rifts
                + i32::from(!rules.ignore_rifts && is_gravity_rift(state, &state.systems[&node.key]));
            if rifts > max_rifts {
                continue;
            }
            if steps + 1 > base_move + rifts {
                continue;
            }
            for neighbor in next_steps(state, node.key, rules) {
                if !can_enter(state, neighbor, rules) {
                    continue;
                }
                let state_key = (neighbor, rifts);
                if seen.get(&state_key).is_some_and(|&previous| previous <= steps + 1) {
                    continue;
                }
                seen.insert(state_key, steps + 1);
                let mut path = node.path.clone();
                path.push(neighbor);
                next.push(Node { key: neighbor, path, rifts });
            }
        }
        frontier = next;
    }
    best
}

/// Systems a retreating fleet may withdraw to (LRR 78.7).
pub fn retreat_options(state: &GameState, key: SystemKey, player: PlayerId) -> Vec<SystemKey> {
    adjacent_systems(state, key, None)
        .into_iter()
        .filter(|other| {
            let system = &state.systems[other];
            if !other_ship_owners(system, player).is_empty() {
                return false;
            }
            if has_anomaly(system, Anomaly::Supernova)
                && !(state.players[&player].faction == FactionId::Muaat || has_tech(state, player, &["mr"]))
            {
                return false;
            }
            if has_anomaly(system, Anomaly::AsteroidField) && !has_tech(state, player, &["amd"]) {
                return false;
            }
            let has_units = total_units(system.space.get(&player), any_unit) > 0
                || system.planets.iter().any(|p| total_units(state.planets[p].units.get(&player), any_unit) > 0);
            let has_planet = system.planets.iter().any(|p| state.planets[p].controller == Some(player));
            // Dark Energy Tap: any adjacent system without other players' units.
            let empty = has_tech(state, player, &["det"])
                && system.space.iter().all(|(&o, g)| o == player || total_units(Some(g), any_unit) == 0)
                && system.planets.iter().all(|p| {
                    state.planets[p].units.iter().all(|(&o, g)| o == player || total_units(Some(g), any_unit) == 0)
                });
            has_units || has_planet || empty
        })
        .collect()
}
