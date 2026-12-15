//! Port of app/game/bots/net/models.ts: trained value networks loaded by
//! name from app/game/bots/net/models/<name>.json (or a path ending in .json).
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use super::features::FEATURE_NAMES;
use super::mlp::{load_network, Network, SavedNetwork};

/// The TypeScript models directory, relative to this crate.
pub const MODELS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../app/game/bots/net/models");

pub fn network_named(name: &str) -> Arc<Network> {
    static LOADED: OnceLock<Mutex<HashMap<String, Arc<Network>>>> = OnceLock::new();
    let loaded = LOADED.get_or_init(Default::default);
    if let Some(n) = loaded.lock().unwrap().get(name) {
        return n.clone();
    }
    let path = if name.ends_with(".json") { name.to_string() } else { format!("{MODELS_DIR}/{name}.json") };
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("Cannot read network {path}: {e}"));
    let saved: SavedNetwork = serde_json::from_str(&text).expect("network JSON");
    if saved.feature_names.join(",") != FEATURE_NAMES.join(",") {
        panic!("Network {name} was trained on other features; train it again.");
    }
    let network = Arc::new(load_network(&saved));
    loaded.lock().unwrap().insert(name.to_string(), network.clone());
    network
}
