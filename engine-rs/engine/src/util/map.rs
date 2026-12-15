//! The parts of app/utils/map.ts, app/utils/hexCoordinates.ts and
//! app/data/mapStringOrder.ts that the engine's test fixtures need.
use crate::state::{TiMap, Tile, TilePosition};
use crate::util::draft::DraftConfig;
use crate::util::hex_distance::tile_position;

/// Direction vectors for walking around a hex ring (counterclockwise from top).
const RING_DIRECTIONS: [(i32, i32, i32); 6] = [(1, 0, -1), (0, 1, -1), (-1, 1, 0), (-1, 0, 1), (0, -1, 1), (1, -1, 0)];

/// `generateRing`: the cube coordinates of one ring, from the top.
pub fn generate_ring(n: i32) -> Vec<TilePosition> {
    if n == 0 {
        return vec![TilePosition { x: 0, y: 0, z: Some(0) }];
    }
    let mut ring = Vec::new();
    let (mut x, mut y, mut z) = (0, -n, n);
    for (dx, dy, dz) in RING_DIRECTIONS {
        for _ in 0..n {
            ring.push(TilePosition { x, y, z: Some(z) });
            x += dx;
            y += dy;
            z += dz;
        }
    }
    ring
}

/// `generateHexRings`: center, ring 1, ..., ring `max_ring`.
pub fn generate_hex_rings(max_ring: i32) -> Vec<TilePosition> {
    (0..=max_ring).flat_map(generate_ring).collect()
}

/// `mapStringOrder`: positions of the map string's tiles, up to 4 rings.
pub fn map_string_order() -> Vec<TilePosition> {
    generate_hex_rings(4)
}

/// `generateEmptyMap`: Mecatol Rex in the middle, home tiles for each seat,
/// and open tiles everywhere else.
pub fn generate_empty_map(config: &DraftConfig) -> TiMap {
    let length = if config.map_size == Some(4) { 61 } else { 37 };
    let order = map_string_order();
    let mut map: TiMap = (0..length)
        .map(|idx| {
            let position = order[idx as usize].clone();
            if idx == 0 {
                return Tile::System { idx, position, system_id: "18".to_string(), rotation: None };
            }
            if let Some(seat) = config.home_idx_in_map_string.iter().position(|&h| h == idx) {
                return Tile::Home { idx, position, seat: Some(seat as i32), player_id: None };
            }
            Tile::Open { idx, position }
        })
        .collect();

    // close off tiles
    for &idx in &config.closed_map_tiles {
        let tile = &map[idx as usize];
        let (i, position) = (tile_idx(tile), tile_position(tile).clone());
        map[idx as usize] = Tile::Closed { idx: i, position };
    }

    // add preset tiles
    for (&idx, preset) in &config.preset_tiles {
        let tile = &map[idx as usize];
        let (i, position) = (tile_idx(tile), tile_position(tile).clone());
        map[idx as usize] =
            Tile::System { idx: i, position, system_id: preset.system_id.clone(), rotation: preset.rotation };
    }
    map
}

fn tile_idx(tile: &Tile) -> i32 {
    match tile {
        Tile::System { idx, .. } | Tile::Home { idx, .. } | Tile::Open { idx, .. } | Tile::Closed { idx, .. } => *idx,
    }
}
