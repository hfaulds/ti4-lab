//! Port of app/game/bots/cards/model.ts: learned strategy card values.
use indexmap::IndexMap;
use serde::Deserialize;

use crate::bots::net::features::FEATURE_NAMES;

pub const CONTEXT_FEATURES: [&str; 19] = [
    "round",
    "vp",
    "vpLead",
    "resources",
    "influence",
    "tacticTokens",
    "fleetTokens",
    "strategyTokens",
    "technologies",
    "tradeGoods",
    "commodities",
    "neighbours",
    "publicMetPoints",
    "publicProgress",
    "secretProgress",
    "mecatol",
    "actionCards",
    "planets",
    "homeThreat",
];

#[derive(Debug, Clone, Deserialize)]
pub struct CardModel {
    pub cards: Vec<String>,
    pub context: Vec<String>,
    pub means: Vec<f64>,
    pub deviations: Vec<f64>,
    pub base: Vec<f64>,
    pub slopes: Vec<Vec<f64>>,
    pub factions: IndexMap<String, Vec<f64>>,
    pub bonus: f64,
}

fn feature_index(name: &str) -> usize {
    FEATURE_NAMES.iter().position(|&n| n == name).unwrap_or_else(|| panic!("Unknown feature {name}"))
}

/// The standardised context of a position, from the value network's features.
pub fn context_of(model: &CardModel, x: &[f32]) -> Vec<f64> {
    model
        .context
        .iter()
        .enumerate()
        .map(|(k, name)| (x[feature_index(name)] as f64 - model.means[k]) / model.deviations[k])
        .collect()
}

/// What taking `card` (a strategy kind) is worth, given the standardised context.
pub fn card_value(model: &CardModel, context: &[f64], faction: &str, card: &str, bonus: f64) -> f64 {
    let Some(c) = model.cards.iter().position(|k| k == card) else { return 0.0 };
    let mut value = model.base[c] + model.bonus * bonus;
    for k in 0..context.len() {
        value += model.slopes[c][k] * context[k];
    }
    value += model.factions.get(faction).and_then(|f| f.get(c)).copied().unwrap_or(0.0);
    value
}
