//! Port of app/game/arena/maps.ts: a fresh, balanced Milty map for each seed,
//! drawn from the base game's systems. Bit for bit the same as the
//! TypeScript `draftedMap`: the same random draws in the same order, through
//! ports of the draft helpers it reaches (shuffle, separateAnomalies,
//! calculateSliceValue, systemIdsToSlices, hydrateMap) for the milty config.
use crate::data::{system_data, Anomaly, System, SystemType};
use crate::rng::random;
use crate::state::{TiMap, Tile, TilePosition, Wormhole};
use crate::util::draft::milty;
use crate::util::map::generate_empty_map;

/// The draft site's default Milty balance (`BALANCE` in maps.ts).
const MIN_OPTIMAL_INFLUENCE: i32 = 4;
const MIN_OPTIMAL_RESOURCES: i32 = 3;
const MIN_SLICE_VALUE: f64 = 9.0;
const MAX_SLICE_VALUE: f64 = 13.0;
const MIN_ALPHA_WORMHOLES: usize = 2;
const MIN_BETA_WORMHOLES: usize = 2;

/// `draftConfig.milty.mecatolPathSystemIndices`.
const MILTY_MECATOL_PATH_SYSTEM_INDICES: [usize; 2] = [1, 4];

/// The milty slice's tile offsets from the home system (`slice` in
/// app/draft/milty/config.ts), before rotating for the seat.
const MILTY_SLICE: [(i32, i32); 5] = [(1, 0), (0, 1), (-1, 1), (1, 1), (0, 2)];

/// `SLICE_SHAPES.milty` as cube coordinates: home first, then the five systems.
const MILTY_SHAPE: [(i32, i32, i32); 6] = [(0, 0, 0), (1, -1, 0), (1, 0, -1), (0, 1, -1), (2, -1, -1), (2, 0, -2)];

/// Math.random replaced by mulberry32 (maps.ts `seeded`), with its state kept
/// as the i32 bits that `rng::random` advances.
struct Random(i32);

impl Random {
    fn next(&mut self) -> f64 {
        random(&mut self.0)
    }

    /// `shuffle` in app/draft/helpers/randomization.ts (without `x`).
    fn shuffle<T: Clone>(&mut self, array: &[T]) -> Vec<T> {
        let mut copied = array.to_vec();
        for i in (1..copied.len()).rev() {
            let j = (self.next() * (i as f64 + 1.0)).floor() as usize;
            copied.swap(i, j);
        }
        copied
    }
}

fn sys(id: &str) -> &'static System {
    &system_data()[id]
}

/// `isAlpha` / `isBeta` in sliceGeneration.ts.
fn is_alpha(system: &System) -> bool {
    system.wormholes.contains(&Wormhole::Alpha)
}
fn is_beta(system: &System) -> bool {
    system.wormholes.contains(&Wormhole::Beta)
}

/// `Number(id)` for a system id: NaN (None) unless it reads as a number.
fn js_number(id: &str) -> Option<f64> {
    let t = id.trim();
    if t.is_empty() {
        return Some(0.0);
    }
    if t.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == 'e' || c == 'E') {
        t.parse::<f64>().ok()
    } else {
        None
    }
}

/// `getSystemPool(["base"])`: the draftable systems numbered 19 to 50, in
/// systemData order.
fn base_system_pool() -> Vec<&'static str> {
    system_data()
        .values()
        .filter(|s| {
            matches!(s.kind, SystemType::Blue | SystemType::Red)
                && js_number(&s.id).is_some_and(|n| n < 92.0)
                && s.id != "18"
                && s.id != "82"
                && s.id != "81"
        })
        .map(|s| s.id.as_str())
        .filter(|id| js_number(id).is_some_and(|n| (19.0..=50.0).contains(&n)))
        .collect()
}

/// `calculateSliceValue` in app/stats.ts, with the config's equidistant and
/// Mecatol-path indices and the default modifiers.
fn calculate_slice_value(systems: &[&System], equidistant: &[usize], mecatol_path: &[usize]) -> f64 {
    let mut value = 0.0f64;
    for (i, system) in systems.iter().enumerate() {
        let multiplier = if equidistant.contains(&i) { 0.5 } else { 1.0 };
        let mut system_value = 0.0f64;
        system_value +=
            (system.optimal_spend.resources + system.optimal_spend.influence + system.optimal_spend.flex) as f64;
        if system.anomalies.contains(&Anomaly::EntropicScar) {
            system_value += 2.0;
        }
        for planet in &system.planets {
            if let Some(tech) = &planet.tech {
                if !tech.is_empty() {
                    system_value += tech.len() as f64 * 0.5;
                }
            }
            if planet.legendary == Some(true) {
                system_value += match planet.name.as_str() {
                    "Hope's End" => 2.0,
                    "Emelpar" => 3.0,
                    "Industrex" => 2.0,
                    _ => 1.0,
                };
            }
            if planet.trade_station == Some(true) {
                system_value += 1.0;
            }
        }
        if mecatol_path.contains(&i) {
            if system.anomalies.contains(&Anomaly::Supernova) {
                system_value += -2.0;
            }
            if system.anomalies.contains(&Anomaly::Nebula) {
                system_value += -1.0;
            }
        }
        value += system_value * multiplier;
    }
    value
}

/// `neighbors` in app/draft/hex.ts.
fn neighbors((q, r, s): (i32, i32, i32)) -> [(i32, i32, i32); 6] {
    [
        (q + 1, r, s - 1),
        (q + 1, r - 1, s),
        (q, r - 1, s + 1),
        (q - 1, r, s + 1),
        (q - 1, r + 1, s),
        (q, r + 1, s - 1),
    ]
}

/// `hasAdjacentAnomalies` for the milty shape.
fn has_adjacent_anomalies(slice: &[&str]) -> bool {
    let mut anomaly_hexes = Vec::new();
    for (i, id) in slice.iter().enumerate() {
        let hex = MILTY_SHAPE[i + 1];
        if let Some(system) = system_data().get(*id) {
            if !system.anomalies.is_empty() {
                anomaly_hexes.push(hex);
            }
        }
    }
    for hex in MILTY_SHAPE {
        if !anomaly_hexes.contains(&hex) {
            continue;
        }
        if neighbors(hex).iter().any(|adj| anomaly_hexes.contains(adj)) {
            return true;
        }
    }
    false
}

/// `permutator`: the first permutation, in the recursive order, that the
/// inspector accepts.
fn permutator<'a>(array: &[&'a str], inspector: &dyn Fn(&[&'a str]) -> bool) -> Option<Vec<&'a str>> {
    fn permute<'a>(
        arr: Vec<&'a str>,
        m: Vec<&'a str>,
        inspector: &dyn Fn(&[&'a str]) -> bool,
        result: &mut Option<Vec<&'a str>>,
    ) {
        if arr.is_empty() {
            if inspector(&m) {
                *result = Some(m);
            }
        } else {
            for i in 0..arr.len() {
                let mut curr = arr.clone();
                let next = curr.remove(i);
                let mut m2 = m.clone();
                m2.push(next);
                permute(curr, m2, inspector, result);
                if result.is_some() {
                    break;
                }
            }
        }
    }
    let mut result = None;
    permute(array.to_vec(), Vec::new(), inspector, &mut result);
    result
}

/// `separateAnomalies` with `SLICE_SHAPES.milty`.
fn separate_anomalies<'a>(rng: &mut Random, orig_slice: &[&'a str]) -> Vec<&'a str> {
    let mut slice = orig_slice.to_vec();
    for _ in 0..20 {
        if !has_adjacent_anomalies(&slice) {
            return slice;
        }
        slice = rng.shuffle(&slice);
    }
    if let Some(good) = permutator(&slice, &|candidate| !has_adjacent_anomalies(candidate)) {
        slice = good;
    }
    slice
}

/// `balanced` in maps.ts.
fn balanced(slice: &[&str]) -> bool {
    let systems: Vec<&System> = slice.iter().map(|id| sys(id)).collect();
    if systems.iter().filter(|s| is_alpha(s)).count() > 1 || systems.iter().filter(|s| is_beta(s)).count() > 1 {
        return false;
    }
    let (mut resources, mut influence, mut flex) = (0, 0, 0);
    for s in &systems {
        resources += s.optimal_spend.resources;
        influence += s.optimal_spend.influence;
        flex += s.optimal_spend.flex;
    }
    if influence + flex < MIN_OPTIMAL_INFLUENCE {
        return false;
    }
    if resources + flex < MIN_OPTIMAL_RESOURCES {
        return false;
    }
    let value = calculate_slice_value(&systems, &[3], &MILTY_MECATOL_PATH_SYSTEM_INDICES);
    value >= MIN_SLICE_VALUE && value <= MAX_SLICE_VALUE
}

/// `baseSlices` in maps.ts.
fn base_slices(rng: &mut Random) -> Vec<Vec<&'static str>> {
    let pool = base_system_pool();
    let blue: Vec<&str> = pool.iter().copied().filter(|id| sys(id).kind == SystemType::Blue).collect();
    let red: Vec<&str> = pool.iter().copied().filter(|id| sys(id).kind == SystemType::Red).collect();
    for _ in 0..20000 {
        let b = rng.shuffle(&blue);
        let r = rng.shuffle(&red);
        let slices: Vec<Vec<&str>> = (0..6)
            .map(|i| {
                let raw: Vec<&str> = b[i * 3..i * 3 + 3].iter().chain(&r[i * 2..i * 2 + 2]).copied().collect();
                separate_anomalies(rng, &raw)
            })
            .collect();
        let used: Vec<&System> = slices.iter().flatten().map(|id| sys(id)).collect();
        if used.iter().filter(|s| is_alpha(s)).count() < MIN_ALPHA_WORMHOLES
            || used.iter().filter(|s| is_beta(s)).count() < MIN_BETA_WORMHOLES
        {
            continue;
        }
        if slices.iter().all(|s| balanced(s)) {
            return slices;
        }
    }
    panic!("No balanced base-game slices found.");
}

/// `rotate` in app/utils/hexagonal.ts.
fn rotate(q: i32, r: i32, revolutions: i32) -> (i32, i32) {
    let (mut q, mut r) = (q, r);
    for _ in 0..revolutions.max(0) {
        let s = -q - r;
        (q, r) = (-r, -s);
    }
    (q, r)
}

/// A balanced six-player Milty map from the base game's systems, the same
/// for the same seed (`draftedMap` in maps.ts).
pub fn drafted_map(seed: i32) -> TiMap {
    let config = milty();
    // `seed * 7919 + 17` as a double, then `>>> 0` in mulberry32.
    let start = (seed as i64 * 7919 + 17).rem_euclid(1 << 32) as u32;
    let mut rng = Random(start as i32);

    // systemIdsToSlices: sorted by value (default config), highest first, stably.
    let mut slices = base_slices(&mut rng);
    let value = |ids: &Vec<&str>| {
        let systems: Vec<&System> = ids.iter().map(|id| sys(id)).collect();
        calculate_slice_value(&systems, &[], &[])
    };
    slices.sort_by(|a, b| value(b).partial_cmp(&value(a)).unwrap());

    // Slices to seats at random.
    let order = rng.shuffle(&(0..slices.len()).collect::<Vec<usize>>());

    // hydrateMap(config, generateEmptyMap(config), slices, selections), where
    // seat `s` is player `s` with slice `order[s]`.
    let mut hydrated = generate_empty_map(&config);
    let homes = &config.home_idx_in_map_string;
    for idx in 0..hydrated.len() {
        if let Some(home_idx) = homes.iter().position(|&h| h == idx as i32) {
            let tile_idx = homes[home_idx] as usize;
            let (i, position) = match &hydrated[idx] {
                Tile::System { idx, position, .. }
                | Tile::Home { idx, position, .. }
                | Tile::Open { idx, position }
                | Tile::Closed { idx, position } => (*idx, position.clone()),
            };
            let player = if home_idx < order.len() { Some(home_idx as i32) } else { None };
            hydrated[tile_idx] = Tile::Home { idx: i, position, seat: Some(home_idx as i32), player_id: player };
        }
    }
    for idx in 0..hydrated.len() {
        let Some(home_idx) = homes.iter().position(|&h| h == idx as i32) else { continue };
        if home_idx >= order.len() {
            continue;
        }
        let slice = &slices[order[home_idx]];
        let home_pos = match &hydrated[idx] {
            Tile::System { position, .. }
            | Tile::Home { position, .. }
            | Tile::Open { position, .. }
            | Tile::Closed { position, .. } => position.clone(),
        };
        for (slice_idx, &(q, r)) in MILTY_SLICE.iter().enumerate() {
            let (x, y) = rotate(q, r, home_idx as i32);
            let pos = TilePosition { x: home_pos.x + x, y: home_pos.y + y, z: None };
            let found = hydrated.iter().position(|t| {
                let p = match t {
                    Tile::System { position, .. }
                    | Tile::Home { position, .. }
                    | Tile::Open { position, .. }
                    | Tile::Closed { position, .. } => position,
                };
                p.x == pos.x && p.y == pos.y
            });
            // A -1 index only sets a property JSON ignores.
            let Some(idx_to_modify) = found else { continue };
            hydrated[idx_to_modify] = Tile::System {
                idx: idx_to_modify as i32,
                position: pos,
                system_id: slice[slice_idx].to_string(),
                rotation: None,
            };
        }
    }
    hydrated
}
