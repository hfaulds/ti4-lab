//! Port of app/game/bots/cards/models.ts: card models loaded by name from
//! app/game/bots/cards/models/<name>.json (or a path ending in .json).
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use super::model::CardModel;

pub const MODELS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../app/game/bots/cards/models");

pub fn card_model_named(name: &str) -> Arc<CardModel> {
    static LOADED: OnceLock<Mutex<HashMap<String, Arc<CardModel>>>> = OnceLock::new();
    let loaded = LOADED.get_or_init(Default::default);
    if let Some(m) = loaded.lock().unwrap().get(name) {
        return m.clone();
    }
    let path = if name.ends_with(".json") { name.to_string() } else { format!("{MODELS_DIR}/{name}.json") };
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("Cannot read card model {path}: {e}"));
    let model = Arc::new(serde_json::from_str::<CardModel>(&text).expect("card model JSON"));
    loaded.lock().unwrap().insert(name.to_string(), model.clone());
    model
}
