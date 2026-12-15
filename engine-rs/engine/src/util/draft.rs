//! The parts of app/draft (`draftConfig` and `DraftConfig` in
//! app/draft/types.ts) that the engine's test fixtures need: the shape of
//! the empty map for a draft type.
use std::collections::BTreeMap;

/// A tile a draft type puts on the map before drafting (`presetTiles`).
#[derive(Debug, Clone, PartialEq)]
pub struct PresetTile {
    pub system_id: String,
    pub rotation: Option<i32>,
}

/// The map layout fields of `DraftConfig`.
#[derive(Debug, Clone, PartialEq)]
pub struct DraftConfig {
    pub num_players: i32,
    /// `mapSize`: 4 for the 61-tile map, otherwise 37 tiles.
    pub map_size: Option<i32>,
    /// The index of each home tile in the map string, clockwise from 12 o'clock.
    pub home_idx_in_map_string: Vec<i32>,
    /// Preset tiles by map index (a number-keyed record: ascending order).
    pub preset_tiles: BTreeMap<i32, PresetTile>,
    pub closed_map_tiles: Vec<i32>,
}

/// `STANDARD_6P_HOME_POSITIONS` in app/utils/mapGenerator.ts.
pub const STANDARD_6P_HOME_POSITIONS: [i32; 6] = [19, 22, 25, 28, 31, 34];

/// `draftConfig.milty`.
pub fn milty() -> DraftConfig {
    DraftConfig {
        num_players: 6,
        map_size: None,
        home_idx_in_map_string: STANDARD_6P_HOME_POSITIONS.to_vec(),
        preset_tiles: BTreeMap::new(),
        closed_map_tiles: vec![],
    }
}
