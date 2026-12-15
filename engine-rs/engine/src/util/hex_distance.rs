//! Port of app/utils/hexDistance.ts: the hex graph of a map, with hyperlanes.
//!
//! Positions are indices into the map. Edge maps keep insertion order, as the
//! JavaScript `Map`s do, since callers iterate them.
use std::collections::{HashSet, VecDeque};

use indexmap::IndexMap;

use crate::data::{system_data, Anomaly, SystemType};
use crate::state::{TiMap, Tile, TilePosition};

/// Anomalies that we want to avoid when choosing between equal-length paths.
const AVOIDABLE_ANOMALIES: [Anomaly; 4] =
    [Anomaly::Supernova, Anomaly::Nebula, Anomaly::AsteroidField, Anomaly::GravityRift];

/// The position of any tile.
pub fn tile_position(tile: &Tile) -> &TilePosition {
    match tile {
        Tile::System { position, .. }
        | Tile::Home { position, .. }
        | Tile::Open { position, .. }
        | Tile::Closed { position, .. } => position,
    }
}

fn system_tile(map: &TiMap, position: usize) -> Option<(&str, Option<i32>)> {
    match map.get(position) {
        Some(Tile::System { system_id, rotation, .. }) => Some((system_id.as_str(), *rotation)),
        _ => None,
    }
}

/// Check if a tile contains any avoidable anomaly.
fn has_avoidable_anomaly(map: &TiMap, position: usize) -> bool {
    let Some((system_id, _)) = system_tile(map, position) else { return false };
    let Some(system) = system_data().get(system_id) else { return false };
    system.anomalies.iter().any(|a| AVOIDABLE_ANOMALIES.contains(a))
}

/// Hex graph for pathfinding with hyperlane support.
/// Edges map: position -> (neighbor position -> cost)
///
/// Cost model (destination-based):
/// - Moving TO a non-hyperlane tile = 1 cost (arriving at a system/home)
/// - Moving TO a hyperlane tile = 0 cost when a lane pair exits into one
#[derive(Debug, Clone, PartialEq)]
pub struct HexGraph {
    pub edges: IndexMap<usize, IndexMap<usize, i32>>,
}

/// The 6 neighbor direction offsets in cube coordinates (x, y, z).
/// Index corresponds to hex side number (0-5) as used in hyperlane rendering.
const DIRECTION_OFFSETS: [(i32, i32, i32); 6] = [
    (0, -1, 1),  // Side 0: North
    (1, -1, 0),  // Side 1: Northeast
    (1, 0, -1),  // Side 2: Southeast
    (0, 1, -1),  // Side 3: South
    (-1, 1, 0),  // Side 4: Southwest
    (-1, 0, 1),  // Side 5: Northwest
];

/// The neighbor position index for a given position and direction, or
/// `None` (-1 in the TypeScript) if no neighbor exists there.
fn get_neighbor_at_direction(map: &TiMap, position: usize, direction: usize) -> Option<usize> {
    let pos = tile_position(map.get(position)?);
    let offset = DIRECTION_OFFSETS[direction];
    let neighbor_x = pos.x + offset.0;
    let neighbor_y = pos.y + offset.1;
    // For cube coordinates, z = -x - y
    let neighbor_z = -neighbor_x - neighbor_y;
    map.iter().position(|tile| {
        let p = tile_position(tile);
        let pz = -p.x - p.y;
        p.x == neighbor_x && p.y == neighbor_y && pz == neighbor_z
    })
}

/// All 6 neighbor indices for a position.
pub fn get_all_neighbors(map: &TiMap, position: usize) -> Vec<usize> {
    (0..6)
        .filter_map(|dir| get_neighbor_at_direction(map, position, dir))
        .filter(|&n| n < map.len())
        .collect()
}

/// Apply rotation to hyperlane side indices.
/// Rotation is in degrees (0, 60, 120, 180, 240, 300).
fn apply_rotation(side: i32, rotation_degrees: i32) -> i32 {
    // Math.round, then JavaScript's remainder (sign of the dividend).
    let offset = ((rotation_degrees as f64 / 60.0 + 0.5).floor() as i32) % 6;
    (side + offset) % 6
}

/// The rotated hyperlane connections for a tile: [sideA, sideB] pairs.
fn get_rotated_hyperlanes(hyperlanes: &[Vec<i32>], rotation_degrees: i32) -> Vec<(i32, i32)> {
    hyperlanes
        .iter()
        .map(|lane| {
            (apply_rotation(lane[0], rotation_degrees), apply_rotation(lane[1], rotation_degrees))
        })
        .collect()
}

/// Check if a tile at the given position is passable. SYSTEM (including
/// hyperlanes) and HOME tiles are passable; OPEN tiles only with `include_open`.
fn is_passable_tile(map: &TiMap, position: usize, include_open: bool) -> bool {
    match map.get(position) {
        None => false,
        Some(Tile::Open { .. }) => include_open,
        Some(Tile::System { .. }) | Some(Tile::Home { .. }) => true,
        Some(Tile::Closed { .. }) => false,
    }
}

/// The cost of moving TO a destination tile: 0 for a hyperlane, else 1.
fn get_movement_cost(map: &TiMap, dest_position: usize) -> i32 {
    if is_hyperlane_tile(map, dest_position) { 0 } else { 1 }
}

/// Check if a tile at the given position is a hyperlane.
fn is_hyperlane_tile(map: &TiMap, position: usize) -> bool {
    let Some((system_id, _)) = system_tile(map, position) else { return false };
    system_data().get(system_id).is_some_and(|s| s.kind == SystemType::Hyperlane)
}

/// Hyperlane data for a tile (if it's a hyperlane): lanes and rotation.
fn get_hyperlane_data(map: &TiMap, position: usize) -> Option<(&'static [Vec<i32>], i32)> {
    let (system_id, rotation) = system_tile(map, position)?;
    let system = system_data().get(system_id)?;
    let hyperlanes = system.hyperlanes.as_ref()?;
    Some((hyperlanes.as_slice(), rotation.unwrap_or(0)))
}

fn add_edge(edges: &mut IndexMap<usize, IndexMap<usize, i32>>, map: &TiMap, from: usize, to: usize) {
    let cost = get_movement_cost(map, to);
    edges.get_mut(&from).expect("edge map for every position").insert(to, cost);
}

fn get_opposite_side(side: i32) -> i32 {
    (side + 3) % 6
}

fn resolve_hyperlane_entry(
    map: &TiMap,
    hyperlane_position: usize,
    entry_side: i32,
    include_open_tiles: bool,
    excluded: &HashSet<usize>,
    visited: &HashSet<(usize, i32)>,
) -> Vec<usize> {
    let key = (hyperlane_position, entry_side);
    if visited.contains(&key) {
        return Vec::new();
    }
    let Some((hyperlanes, rotation)) = get_hyperlane_data(map, hyperlane_position) else {
        return Vec::new();
    };
    let mut next_visited = visited.clone();
    next_visited.insert(key);

    get_rotated_hyperlanes(hyperlanes, rotation)
        .into_iter()
        .flat_map(|(side_a, side_b)| {
            if side_a == entry_side {
                resolve_hyperlane_exit(map, hyperlane_position, side_b, include_open_tiles, excluded, &next_visited)
            } else if side_b == entry_side {
                resolve_hyperlane_exit(map, hyperlane_position, side_a, include_open_tiles, excluded, &next_visited)
            } else {
                Vec::new()
            }
        })
        .collect()
}

fn resolve_hyperlane_exit(
    map: &TiMap,
    hyperlane_position: usize,
    exit_side: i32,
    include_open_tiles: bool,
    excluded: &HashSet<usize>,
    visited: &HashSet<(usize, i32)>,
) -> Vec<usize> {
    // Sides are 0-5 here; a negative side (a negative rotation) finds nothing,
    // as `DIRECTION_OFFSETS[-1]` would crash the TypeScript.
    let Ok(direction) = usize::try_from(exit_side) else {
        panic!("Cannot read properties of undefined (reading 'x')");
    };
    let Some(neighbor) = get_neighbor_at_direction(map, hyperlane_position, direction) else {
        return Vec::new();
    };
    if neighbor >= map.len() || excluded.contains(&neighbor) {
        return Vec::new();
    }
    if !is_passable_tile(map, neighbor, include_open_tiles) {
        return Vec::new();
    }
    if !is_hyperlane_tile(map, neighbor) {
        return vec![neighbor];
    }
    resolve_hyperlane_entry(map, neighbor, get_opposite_side(exit_side), include_open_tiles, excluded, visited)
}

fn add_hyperlane_pair_edges(
    edges: &mut IndexMap<usize, IndexMap<usize, i32>>,
    map: &TiMap,
    hyperlane_position: usize,
    include_open_tiles: bool,
    excluded: &HashSet<usize>,
) {
    if excluded.contains(&hyperlane_position) {
        return;
    }
    let Some((hyperlanes, rotation)) = get_hyperlane_data(map, hyperlane_position) else { return };
    for (side_a, side_b) in get_rotated_hyperlanes(hyperlanes, rotation) {
        let exits_a =
            resolve_hyperlane_exit(map, hyperlane_position, side_a, include_open_tiles, excluded, &HashSet::new());
        let exits_b =
            resolve_hyperlane_exit(map, hyperlane_position, side_b, include_open_tiles, excluded, &HashSet::new());
        for &exit_a in &exits_a {
            for &exit_b in &exits_b {
                add_edge(edges, map, exit_a, exit_b);
                add_edge(edges, map, exit_b, exit_a);
            }
        }
    }
}

/// Options for building the hex graph.
#[derive(Debug, Clone, Copy, Default)]
pub struct BuildHexGraphOptions {
    /// If true, treat OPEN tiles as traversable.
    pub include_open_tiles: bool,
}

fn empty_edges(map: &TiMap) -> IndexMap<usize, IndexMap<usize, i32>> {
    (0..map.len()).map(|i| (i, IndexMap::new())).collect()
}

/// Build a hex graph from the map, accounting for hyperlanes.
///
/// Connectivity rules:
/// - Non-hyperlane tiles connect to adjacent non-hyperlane tiles
/// - Hyperlane lane pairs connect their two neighboring exits directly
pub fn build_hex_graph(map: &TiMap, options: BuildHexGraphOptions) -> HexGraph {
    let include_open_tiles = options.include_open_tiles;
    let mut edges = empty_edges(map);

    for position in 0..map.len() {
        if !is_passable_tile(map, position, include_open_tiles) || is_hyperlane_tile(map, position) {
            continue;
        }
        for neighbor in get_all_neighbors(map, position) {
            if !is_passable_tile(map, neighbor, include_open_tiles) || is_hyperlane_tile(map, neighbor) {
                continue;
            }
            add_edge(&mut edges, map, position, neighbor);
        }
    }

    let none = HashSet::new();
    for position in 0..map.len() {
        if is_hyperlane_tile(map, position) {
            add_hyperlane_pair_edges(&mut edges, map, position, include_open_tiles, &none);
        }
    }
    HexGraph { edges }
}

/// Shortest distance between two positions using 0-1 BFS, or `None`
/// (Infinity) if the destination is unreachable.
pub fn get_graph_distance(graph: &HexGraph, from: usize, to: usize) -> Option<i32> {
    if from == to {
        return Some(0);
    }
    let mut dist: IndexMap<usize, i32> = IndexMap::new();
    let mut deque: VecDeque<usize> = VecDeque::from([from]);
    dist.insert(from, 0);

    while let Some(current) = deque.pop_front() {
        let current_dist = dist[&current];
        if current == to {
            return Some(current_dist);
        }
        let Some(neighbors) = graph.edges.get(&current) else { continue };
        for (&neighbor, &cost) in neighbors {
            let new_dist = current_dist + cost;
            if dist.get(&neighbor).is_none_or(|&existing| new_dist < existing) {
                dist.insert(neighbor, new_dist);
                if cost == 0 {
                    deque.push_front(neighbor);
                } else {
                    deque.push_back(neighbor);
                }
            }
        }
    }
    None
}

/// The shortest path between two positions using 0-1 BFS, from start to end
/// inclusive, or empty if unreachable. With a map, ties prefer paths through
/// fewer anomalies.
pub fn get_graph_path(graph: &HexGraph, from: usize, to: usize, map: Option<&TiMap>) -> Vec<usize> {
    if from == to {
        return vec![from];
    }
    let mut dist: IndexMap<usize, i32> = IndexMap::new();
    let mut anomaly_count: IndexMap<usize, i32> = IndexMap::new();
    let mut parent: IndexMap<usize, usize> = IndexMap::new();
    let mut deque: VecDeque<usize> = VecDeque::from([from]);
    dist.insert(from, 0);
    anomaly_count.insert(from, 0);

    while let Some(current) = deque.pop_front() {
        let current_dist = dist[&current];
        let current_anomalies = anomaly_count[&current];

        if current == to {
            let mut path = vec![to];
            let mut node = parent.get(&to).copied();
            while let Some(n) = node {
                path.insert(0, n);
                node = parent.get(&n).copied();
            }
            return path;
        }

        let Some(neighbors) = graph.edges.get(&current) else { continue };
        for (&neighbor, &cost) in neighbors {
            let new_dist = current_dist + cost;
            let existing_dist = dist.get(&neighbor).copied();
            let neighbor_has_anomaly = map.is_some_and(|m| has_avoidable_anomaly(m, neighbor));
            let new_anomaly_count = current_anomalies + i32::from(neighbor_has_anomaly);
            let existing_anomaly_count = anomaly_count.get(&neighbor).copied();
            let is_better = match existing_dist {
                None => true,
                Some(existing) => {
                    new_dist < existing
                        || (new_dist == existing
                            && existing_anomaly_count.is_none_or(|c| new_anomaly_count < c))
                }
            };
            if is_better {
                dist.insert(neighbor, new_dist);
                anomaly_count.insert(neighbor, new_anomaly_count);
                parent.insert(neighbor, current);
                if cost == 0 {
                    deque.push_front(neighbor);
                } else {
                    deque.push_back(neighbor);
                }
            }
        }
    }
    Vec::new()
}

/// All positions reachable from a starting position within a maximum
/// distance, as position -> distance in the order they were first reached.
pub fn get_positions_within_distance(graph: &HexGraph, from: usize, max_distance: i32) -> IndexMap<usize, i32> {
    let mut dist: IndexMap<usize, i32> = IndexMap::new();
    let mut deque: VecDeque<usize> = VecDeque::from([from]);
    dist.insert(from, 0);

    while let Some(current) = deque.pop_front() {
        let current_dist = dist[&current];
        // Don't explore beyond maxDistance
        if current_dist >= max_distance {
            continue;
        }
        let Some(neighbors) = graph.edges.get(&current) else { continue };
        for (&neighbor, &cost) in neighbors {
            let new_dist = current_dist + cost;
            if new_dist > max_distance {
                continue;
            }
            if dist.get(&neighbor).is_none_or(|&existing| new_dist < existing) {
                dist.insert(neighbor, new_dist);
                if cost == 0 {
                    deque.push_front(neighbor);
                } else {
                    deque.push_back(neighbor);
                }
            }
        }
    }
    dist
}

/// Simple hex distance (cube coordinate Chebyshev distance), ignoring
/// hyperlanes; 99 when either position is off the map.
pub fn get_simple_hex_distance(map: &TiMap, idx1: usize, idx2: usize) -> i32 {
    let (Some(a), Some(b)) = (map.get(idx1), map.get(idx2)) else { return 99 };
    let (pos1, pos2) = (tile_position(a), tile_position(b));
    let dx = (pos1.x - pos2.x).abs();
    let dy = (pos1.y - pos2.y).abs();
    let dz = ((-pos1.x - pos1.y) - (-pos2.x - pos2.y)).abs();
    dx.max(dy).max(dz)
}

/// Whether two positions have a direct edge in the graph (including through hyperlanes).
pub fn are_adjacent(graph: &HexGraph, position1: usize, position2: usize) -> bool {
    graph
        .edges
        .get(&position1)
        .and_then(|n| n.get(&position2))
        .is_some_and(|&cost| cost <= 1)
}

/// All positions adjacent to the given position (including hyperlane shortcuts).
pub fn get_adjacent_positions(graph: &HexGraph, position: usize) -> Vec<usize> {
    let Some(neighbors) = graph.edges.get(&position) else { return Vec::new() };
    neighbors.iter().filter(|(_, &cost)| cost <= 1).map(|(&pos, _)| pos).collect()
}

/// Build a hex graph from the map, excluding specified tile indices from
/// pathfinding (only intermediate tiles are blocked).
pub fn build_hex_graph_with_exclusions(map: &TiMap, excluded: &HashSet<usize>) -> HexGraph {
    let mut edges = empty_edges(map);
    for position in 0..map.len() {
        if excluded.contains(&position) || !is_passable_tile(map, position, false) {
            continue;
        }
        if is_hyperlane_tile(map, position) {
            continue;
        }
        for neighbor in get_all_neighbors(map, position) {
            if excluded.contains(&neighbor)
                || !is_passable_tile(map, neighbor, false)
                || is_hyperlane_tile(map, neighbor)
            {
                continue;
            }
            add_edge(&mut edges, map, position, neighbor);
        }
    }
    for position in 0..map.len() {
        if is_hyperlane_tile(map, position) {
            add_hyperlane_pair_edges(&mut edges, map, position, false, excluded);
        }
    }
    HexGraph { edges }
}
