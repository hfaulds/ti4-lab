//! Game data: the JSON tables scripts/exportData.ts writes, with the lookups in
//! app/game/data/index.ts and the parts of ~/data/systemData.ts and
//! ~/data/factionData.ts the engine uses.
//!
//! Every table is parsed once, on first use, from the JSON embedded at build
//! time. Lists keep the JSON array order (the TypeScript table order); the
//! `*_by_id` maps are `IndexMap`s from id to the entry, as `byId` builds them.
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::state::{Expansion, FactionId, LeaderType, UnitType, Wormhole};

/// Stands in for JavaScript's `Infinity` in integer counts and limits
/// (`UNIT_LIMITS` for fighters and infantry, the Yssaril hand limit, the
/// fleet limit with Dark Talon). Code that subtracts from a limit checks for
/// it first, as `Infinity - n` stays `Infinity`.
pub const INFINITY: i32 = i32::MAX;

// ---------------------------------------------------------------------------
// app/types.ts (map and faction data)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum SystemType {
    Green,
    Blue,
    Red,
    Hyperlane,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TechSpecialty {
    Biotic,
    Warfare,
    Propulsion,
    Cybernetic,
}

/// `TechColor` in app/game/data/types.ts.
pub type TechColor = TechSpecialty;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum PlanetTrait {
    Industrial,
    Hazardous,
    Cultural,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Anomaly {
    Nebula,
    GravityRift,
    AsteroidField,
    EntropicScar,
    Supernova,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Planet {
    pub name: String,
    #[serde(rename = "trait", skip_serializing_if = "Option::is_none", default)]
    pub traits: Option<Vec<PlanetTrait>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub tech: Option<Vec<TechSpecialty>>,
    pub resources: i32,
    pub influence: i32,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub legendary: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub legendary_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub legendary_description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub trade_station: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TotalSpend {
    pub resources: i32,
    pub influence: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OptimalSpend {
    pub resources: i32,
    pub influence: i32,
    pub flex: i32,
}

/// `System` in app/types.ts: a tile as systemData describes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct System {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub faction: Option<FactionId>,
    pub planets: Vec<Planet>,
    #[serde(rename = "type")]
    pub kind: SystemType,
    pub anomalies: Vec<Anomaly>,
    pub wormholes: Vec<Wormhole>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub hyperlanes: Option<Vec<Vec<i32>>>,
    pub total_spend: TotalSpend,
    pub optimal_spend: OptimalSpend,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub rotation: Option<i32>,
}

/// `Faction` in app/types.ts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Faction {
    pub id: FactionId,
    pub icon_path: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub monument: Option<String>,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub wiki: Option<String>,
    pub set: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub priority_order: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub fleet_composition: Option<IndexMap<UnitType, i32>>,
}

// ---------------------------------------------------------------------------
// app/game/data/types.ts
// ---------------------------------------------------------------------------

/// Official content a card or component ships with. "base" is always in
/// play; everything else is opt-in per game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContentSource {
    Base,
    Pok,
    Codex1,
    Codex2,
    Codex3,
    Codex4,
    Te,
}

impl ContentSource {
    /// `SOURCE_RANK`: later sources supersede earlier printings of the same component.
    pub fn rank(self) -> i32 {
        match self {
            ContentSource::Base => 0,
            ContentSource::Pok => 1,
            ContentSource::Codex1 => 2,
            ContentSource::Codex2 => 3,
            ContentSource::Codex3 => 4,
            ContentSource::Codex4 => 5,
            ContentSource::Te => 6,
        }
    }

    /// The expansion this source is, or `None` for the base game.
    pub fn expansion(self) -> Option<Expansion> {
        match self {
            ContentSource::Base => None,
            ContentSource::Pok => Some(Expansion::Pok),
            ContentSource::Codex1 => Some(Expansion::Codex1),
            ContentSource::Codex2 => Some(Expansion::Codex2),
            ContentSource::Codex3 => Some(Expansion::Codex3),
            ContentSource::Codex4 => Some(Expansion::Codex4),
            ContentSource::Te => Some(Expansion::Te),
        }
    }
}

/// `UnitCounts`: `Partial<Record<UnitType, number>>`, in insertion order.
pub use crate::state::UnitCounts;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnitData {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: UnitType,
    pub name: String,
    pub source: ContentSource,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub faction: Option<FactionId>,
    /// Technology that must be owned for this version of the unit to apply.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub required_tech_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub upgrades_from_unit_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub upgrades_to_unit_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub cost: Option<i32>,
    /// Number of units produced for `cost` (2 for fighters and infantry).
    pub produced_per_cost: i32,
    #[serde(rename = "move", skip_serializing_if = "Option::is_none", default)]
    pub movement: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub capacity: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub combat: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub combat_dice: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub afb: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub afb_dice: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub bombardment: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub bombardment_dice: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub space_cannon: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub space_cannon_dice: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub deep_space_cannon: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sustain_damage: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planetary_shield: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub disables_planetary_shield: Option<bool>,
    /// Flat production value, e.g. a flagship with PRODUCTION 2.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub production: Option<i32>,
    /// Production added to the planet's resource value (space docks).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub production_plus_resources: Option<i32>,
    /// Floating Factory style units that live in the space area.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub space_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ability: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TechnologyData {
    pub id: String,
    pub name: String,
    pub source: ContentSource,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub color: Option<TechColor>,
    pub unit_upgrade: bool,
    pub prerequisites: Vec<TechColor>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub faction: Option<FactionId>,
    /// Generic unit upgrade this faction upgrade stands in for.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub base_upgrade: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionCardData {
    pub id: String,
    pub name: String,
    pub source: ContentSource,
    pub phase: String,
    pub window: String,
    pub text: String,
    /// True when playing the card uses the player's action for the turn.
    pub component_action: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgendaTarget {
    ForAgainst,
    Player,
    Planet,
    NonHomePlanet,
    CulturalPlanet,
    HazardousPlanet,
    IndustrialPlanet,
    ScoredSecret,
    Law,
    StrategyCard,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgendaType {
    Law,
    Directive,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgendaData {
    pub id: String,
    pub name: String,
    pub source: ContentSource,
    #[serde(rename = "type")]
    pub kind: AgendaType,
    pub target: AgendaTarget,
    pub target_text: String,
    pub text1: String,
    pub text2: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ObjectiveKind {
    Stage1,
    Stage2,
    Secret,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ObjectivePhase {
    Status,
    Action,
    Agenda,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectiveData {
    pub id: String,
    pub name: String,
    pub source: ContentSource,
    pub kind: ObjectiveKind,
    pub phase: ObjectivePhase,
    pub points: i32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StrategyCardData {
    pub id: String,
    pub name: String,
    pub source: ContentSource,
    pub initiative: i32,
    pub color: String,
    pub primary: Vec<String>,
    pub secondary: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExplorationDeck {
    Cultural,
    Hazardous,
    Industrial,
    Frontier,
}

impl ExplorationDeck {
    /// The deck's name, as the TypeScript string.
    pub fn as_str(self) -> &'static str {
        match self {
            ExplorationDeck::Cultural => "cultural",
            ExplorationDeck::Hazardous => "hazardous",
            ExplorationDeck::Industrial => "industrial",
            ExplorationDeck::Frontier => "frontier",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExplorationResolution {
    Instant,
    Attach,
    Fragment,
    Token,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplorationData {
    pub id: String,
    pub name: String,
    pub source: ContentSource,
    pub deck: ExplorationDeck,
    pub resolution: ExplorationResolution,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub attachment_id: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentData {
    pub id: String,
    pub name: String,
    pub source: ContentSource,
    pub resources: i32,
    pub influence: i32,
    pub tech_specialty: Vec<TechSpecialty>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub legendary: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelicData {
    pub id: String,
    pub name: String,
    pub source: ContentSource,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeaderData {
    pub id: String,
    pub faction: FactionId,
    pub source: ContentSource,
    #[serde(rename = "type")]
    pub kind: LeaderType,
    pub name: String,
    pub title: String,
    pub window: String,
    pub text: String,
    pub unlock: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromissoryNoteData {
    pub id: String,
    pub name: String,
    pub source: ContentSource,
    /// Present for faction notes, absent for the generic color notes.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub faction: Option<FactionId>,
    pub play_area: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AbilityData {
    pub id: String,
    pub name: String,
    pub source: ContentSource,
    pub faction: FactionId,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BreakthroughData {
    pub id: String,
    pub name: String,
    pub source: ContentSource,
    pub faction: FactionId,
    pub synergy: Vec<TechColor>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GalacticEventData {
    pub id: String,
    pub name: String,
    pub source: ContentSource,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartingUnits {
    pub space: UnitCounts,
    pub planets: IndexMap<String, UnitCounts>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactionSetupData {
    pub faction: FactionId,
    /// Distinguishes the three Council Keleres home system choices.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub variant: Option<FactionId>,
    pub source: ContentSource,
    pub commodities: i32,
    pub starting_tech: Vec<String>,
    pub starting_tech_options: Vec<String>,
    pub starting_tech_choices: i32,
    pub faction_tech: Vec<String>,
    pub abilities: Vec<String>,
    pub leaders: Vec<String>,
    pub promissory_notes: Vec<String>,
    pub units: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub breakthrough: Option<String>,
    pub home_planets: Vec<String>,
    pub starting_units: StartingUnits,
}

// ---------------------------------------------------------------------------
// The tables
// ---------------------------------------------------------------------------

fn parse<T: serde::de::DeserializeOwned>(name: &str, json: &str) -> T {
    serde_json::from_str(json).unwrap_or_else(|e| panic!("data/{name}.json: {e}"))
}

macro_rules! table {
    ($(#[$doc:meta])* $list:ident, $by_id:ident, $ty:ty, $file:literal) => {
        $(#[$doc])*
        pub fn $list() -> &'static [$ty] {
            static TABLE: OnceLock<Vec<$ty>> = OnceLock::new();
            TABLE.get_or_init(|| parse($file, include_str!(concat!("../../data/", $file, ".json"))))
        }

        /// Entries by id, as `byId`: a later duplicate id replaces the
        /// earlier entry and keeps its position.
        pub fn $by_id() -> &'static IndexMap<String, &'static $ty> {
            static BY_ID: OnceLock<IndexMap<String, &'static $ty>> = OnceLock::new();
            BY_ID.get_or_init(|| {
                let mut map = IndexMap::new();
                for item in $list() {
                    map.insert(item.id.clone(), item);
                }
                map
            })
        }
    };
}

table!(abilities, abilities_by_id, AbilityData, "abilities");
table!(action_cards, action_cards_by_id, ActionCardData, "actionCards");
table!(agendas, agendas_by_id, AgendaData, "agendas");
table!(attachments, attachments_by_id, AttachmentData, "attachments");
table!(breakthroughs, breakthroughs_by_id, BreakthroughData, "breakthroughs");
table!(explorations, explorations_by_id, ExplorationData, "explorations");
table!(galactic_events, galactic_events_by_id, GalacticEventData, "galacticEvents");
table!(leaders, leaders_by_id, LeaderData, "leaders");
table!(objectives, objectives_by_id, ObjectiveData, "objectives");
table!(promissory_notes, promissory_notes_by_id, PromissoryNoteData, "promissoryNotes");
table!(relics, relics_by_id, RelicData, "relics");
table!(strategy_cards, strategy_cards_by_id, StrategyCardData, "strategyCards");
table!(technologies, technologies_by_id, TechnologyData, "technologies");
table!(units, units_by_id, UnitData, "units");

pub fn faction_setups() -> &'static [FactionSetupData] {
    static TABLE: OnceLock<Vec<FactionSetupData>> = OnceLock::new();
    TABLE.get_or_init(|| parse("factionSetups", include_str!("../../data/factionSetups.json")))
}

/// `systemData` in ~/data/systemData.ts, by tile id in JavaScript key order.
pub fn system_data() -> &'static IndexMap<String, System> {
    static TABLE: OnceLock<IndexMap<String, System>> = OnceLock::new();
    TABLE.get_or_init(|| parse("systems", include_str!("../../data/systems.json")))
}

/// `factions` in ~/data/factionData.ts.
pub fn factions() -> &'static IndexMap<FactionId, Faction> {
    static TABLE: OnceLock<IndexMap<FactionId, Faction>> = OnceLock::new();
    TABLE.get_or_init(|| parse("factions", include_str!("../../data/factions.json")))
}

/// `factionSystems` in ~/data/systemData.ts: each faction's home system (the
/// last one listed, as the reduce overwrites).
pub fn faction_systems() -> &'static IndexMap<FactionId, &'static System> {
    static TABLE: OnceLock<IndexMap<FactionId, &'static System>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut map = IndexMap::new();
        for system in system_data().values() {
            if let Some(faction) = system.faction {
                map.insert(faction, system);
            }
        }
        map
    })
}

/// A faction id as its TypeScript string, such as "naazrokha".
pub fn faction_name(faction: FactionId) -> String {
    match serde_json::to_value(faction) {
        Ok(serde_json::Value::String(s)) => s,
        _ => unreachable!("faction ids serialize as strings"),
    }
}

// ---------------------------------------------------------------------------
// app/game/data/index.ts
// ---------------------------------------------------------------------------

pub fn is_enabled(source: ContentSource, expansions: &[Expansion]) -> bool {
    match source.expansion() {
        None => true,
        Some(expansion) => expansions.contains(&expansion),
    }
}

/// Content that `enabledContent` and `resolveTechnology` compare printings of.
pub trait Content {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    fn source(&self) -> ContentSource;
    fn faction(&self) -> Option<FactionId> {
        None
    }
}

macro_rules! content {
    ($ty:ty) => {
        impl Content for $ty {
            fn id(&self) -> &str { &self.id }
            fn name(&self) -> &str { &self.name }
            fn source(&self) -> ContentSource { self.source }
        }
    };
    ($ty:ty, optional faction) => {
        impl Content for $ty {
            fn id(&self) -> &str { &self.id }
            fn name(&self) -> &str { &self.name }
            fn source(&self) -> ContentSource { self.source }
            fn faction(&self) -> Option<FactionId> { self.faction }
        }
    };
    ($ty:ty, faction) => {
        impl Content for $ty {
            fn id(&self) -> &str { &self.id }
            fn name(&self) -> &str { &self.name }
            fn source(&self) -> ContentSource { self.source }
            fn faction(&self) -> Option<FactionId> { Some(self.faction) }
        }
    };
}

content!(UnitData, optional faction);
content!(TechnologyData, optional faction);
content!(PromissoryNoteData, optional faction);
content!(ActionCardData);
content!(AgendaData);
content!(ObjectiveData);
content!(StrategyCardData);
content!(ExplorationData);
content!(AttachmentData);
content!(RelicData);
content!(GalacticEventData);
content!(LeaderData, faction);
content!(AbilityData, faction);
content!(BreakthroughData, faction);

/// "Magen Defense Grid ΩΩ" and "Magen Defense Grid" are the same card:
/// `${faction ?? ""}:${name.replace(/\s*Ω+$/, "")}`.
fn printing_key<T: Content + ?Sized>(item: &T) -> String {
    let faction = item.faction().map(faction_name).unwrap_or_default();
    let name = item.name();
    let trimmed = name.trim_end_matches('Ω');
    let name = if trimmed.len() < name.len() {
        trimmed.trim_end_matches(char::is_whitespace)
    } else {
        name
    };
    format!("{faction}:{name}")
}

/// Filters to the enabled content, keeping only the newest enabled printing
/// of components that a codex reissued.
pub fn enabled_content<'a, T: Content>(items: &[&'a T], expansions: &[Expansion]) -> Vec<&'a T> {
    let mut newest: IndexMap<String, &'a T> = IndexMap::new();
    for &item in items {
        if !is_enabled(item.source(), expansions) {
            continue;
        }
        let key = printing_key(item);
        match newest.get(&key) {
            Some(current) if item.source().rank() <= current.source().rank() => {}
            _ => {
                newest.insert(key, item);
            }
        }
    }
    let kept: std::collections::HashSet<&str> = newest.values().map(|item| item.id()).collect();
    items.iter().copied().filter(|item| kept.contains(item.id())).collect()
}

/// `enabledContent` over a whole table.
pub fn enabled_in<T: Content>(items: &'static [T], expansions: &[Expansion]) -> Vec<&'static T> {
    let all: Vec<&'static T> = items.iter().collect();
    enabled_content(&all, expansions)
}

/// Maps a technology id to the printing in use for these expansions.
pub fn resolve_technology(id: &str, expansions: &[Expansion]) -> Option<&'static TechnologyData> {
    let tech = technologies_by_id().get(id)?;
    let key = printing_key(*tech);
    let printings: Vec<&'static TechnologyData> =
        technologies().iter().filter(|t| printing_key(*t) == key).collect();
    enabled_content(&printings, expansions).into_iter().next()
}

pub fn available_technologies(faction: FactionId, expansions: &[Expansion]) -> Vec<&'static TechnologyData> {
    enabled_in(technologies(), expansions)
        .into_iter()
        .filter(|tech| tech.faction.is_none_or(|f| f == faction))
        .collect()
}

/// One strategy card per initiative number, preferring the newest printing.
pub fn strategy_cards_for(expansions: &[Expansion]) -> Vec<&'static StrategyCardData> {
    // Initiative numbers are integer keys of a Map: insertion order, then sorted.
    let mut cards: IndexMap<i32, &'static StrategyCardData> = IndexMap::new();
    for card in strategy_cards() {
        // The errata'd base cards ship in every box, so they are always usable.
        let usable = card.source != ContentSource::Te || expansions.contains(&Expansion::Te);
        if !usable {
            continue;
        }
        match cards.get(&card.initiative) {
            Some(current) if card.source.rank() <= current.source.rank() => {}
            _ => {
                cards.insert(card.initiative, card);
            }
        }
    }
    let mut result: Vec<&'static StrategyCardData> = cards.into_values().collect();
    result.sort_by(|a, b| a.initiative.cmp(&b.initiative));
    result
}

pub fn faction_setup_for(faction: FactionId, variant: Option<FactionId>) -> Option<&'static FactionSetupData> {
    let setups: Vec<&'static FactionSetupData> =
        faction_setups().iter().filter(|s| s.faction == faction).collect();
    setups
        .iter()
        .copied()
        .find(|s| s.variant == variant)
        .or_else(|| setups.first().copied())
}

fn generic_unit(kind: UnitType, expansions: &[Expansion]) -> Option<&'static UnitData> {
    units().iter().find(|u| {
        u.kind == kind && u.faction.is_none() && u.required_tech_id.is_none() && is_enabled(u.source, expansions)
    })
}

const UNIT_CACHE_LIMIT: usize = 50_000;

thread_local! {
    /// `unitFor`'s answers, by its arguments.
    static UNIT_CACHE: RefCell<HashMap<(FactionId, UnitType, Vec<String>, Vec<Expansion>), Option<&'static UnitData>>> =
        RefCell::new(HashMap::new());
}

/// The version of a unit type a player is currently fielding, taking their
/// faction's unique units and the unit upgrades they own into account.
/// Returns `None` when the unit is unavailable (a war sun without the
/// technology, or a mech without Prophecy of Kings). Cached, as it depends
/// only on its arguments.
pub fn unit_for(
    faction: FactionId,
    kind: UnitType,
    owned_technologies: &[String],
    expansions: &[Expansion],
) -> Option<&'static UnitData> {
    let key = (faction, kind, owned_technologies.to_vec(), expansions.to_vec());
    if let Some(hit) = UNIT_CACHE.with(|c| c.borrow().get(&key).copied()) {
        return hit;
    }
    let unit = find_unit(faction, kind, owned_technologies, expansions);
    UNIT_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() >= UNIT_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(key, unit);
    });
    unit
}

fn find_unit(
    faction: FactionId,
    kind: UnitType,
    owned_technologies: &[String],
    expansions: &[Expansion],
) -> Option<&'static UnitData> {
    let owns = |tech: &Option<String>| tech.as_ref().is_some_and(|t| owned_technologies.contains(t));
    let setup = faction_setup_for(faction, None);
    let printed: Vec<&'static UnitData> = setup
        .map(|s| s.units.as_slice())
        .unwrap_or(&[])
        .iter()
        .filter_map(|id| units_by_id().get(id).copied())
        .filter(|u| u.kind == kind)
        .collect();

    // A faction's sheet may name a printing from content that is switched off.
    let enabled = printed.iter().copied().find(|u| is_enabled(u.source, expansions));
    let fallback = || {
        let candidates: Vec<&'static UnitData> = units()
            .iter()
            .filter(|u| u.kind == kind && u.faction == Some(faction) && u.required_tech_id.is_none())
            .collect();
        enabled_content(&candidates, expansions)
            .into_iter()
            .find(|u| !u.id.ends_with("_space"))
    };
    let mut unit = match enabled {
        Some(u) => Some(u),
        None => {
            let from_sheet = if !printed.is_empty() { fallback() } else { None };
            from_sheet.or_else(|| generic_unit(kind, expansions))
        }
    };

    let Some(mut found) = unit.take() else {
        // War suns exist only as an upgrade for most factions.
        let upgrade = units().iter().find(|u| {
            u.kind == kind
                && u.faction.is_none()
                && u.required_tech_id.is_some()
                && u.upgrades_from_unit_id.is_none()
                && is_enabled(u.source, expansions)
        })?;
        if !owns(&upgrade.required_tech_id) {
            return None;
        }
        return Some(upgrade);
    };

    if found.required_tech_id.is_some() && !owns(&found.required_tech_id) {
        return None;
    }

    while let Some(next) = &found.upgrades_to_unit_id {
        let upgrade = units_by_id().get(next).copied();
        match upgrade {
            Some(upgrade) if upgrade.required_tech_id.is_some() && owns(&upgrade.required_tech_id) => {
                found = upgrade;
            }
            _ => break,
        }
    }
    Some(found)
}

/// Plastic available to each player (Living Rules Reference 96.2).
/// Fighters and infantry are backed by tokens and are not limited.
pub fn unit_limit(kind: UnitType) -> i32 {
    match kind {
        UnitType::Spacedock => 3,
        UnitType::Pds => 6,
        UnitType::Destroyer => 8,
        UnitType::Cruiser => 8,
        UnitType::Warsun => 2,
        UnitType::Infantry => INFINITY,
        UnitType::Fighter => INFINITY,
        UnitType::Carrier => 4,
        UnitType::Dreadnought => 5,
        UnitType::Flagship => 1,
        UnitType::Mech => 4,
    }
}

/// `UNIT_LIMITS`, in its key order.
pub const UNIT_LIMITS: [(UnitType, i32); 11] = [
    (UnitType::Spacedock, 3),
    (UnitType::Pds, 6),
    (UnitType::Destroyer, 8),
    (UnitType::Cruiser, 8),
    (UnitType::Warsun, 2),
    (UnitType::Infantry, INFINITY),
    (UnitType::Fighter, INFINITY),
    (UnitType::Carrier, 4),
    (UnitType::Dreadnought, 5),
    (UnitType::Flagship, 1),
    (UnitType::Mech, 4),
];

pub const SHIP_TYPES: [UnitType; 7] = [
    UnitType::Warsun,
    UnitType::Flagship,
    UnitType::Dreadnought,
    UnitType::Carrier,
    UnitType::Cruiser,
    UnitType::Destroyer,
    UnitType::Fighter,
];
pub const GROUND_FORCE_TYPES: [UnitType; 2] = [UnitType::Mech, UnitType::Infantry];
pub const STRUCTURE_TYPES: [UnitType; 2] = [UnitType::Spacedock, UnitType::Pds];

/// Every unit type, in the order of the `UnitType` union.
pub const ALL_UNIT_TYPES: [UnitType; 11] = [
    UnitType::Carrier,
    UnitType::Cruiser,
    UnitType::Destroyer,
    UnitType::Dreadnought,
    UnitType::Fighter,
    UnitType::Flagship,
    UnitType::Infantry,
    UnitType::Mech,
    UnitType::Pds,
    UnitType::Spacedock,
    UnitType::Warsun,
];

pub fn is_ship(kind: UnitType) -> bool {
    SHIP_TYPES.contains(&kind)
}
pub fn is_ground_force(kind: UnitType) -> bool {
    GROUND_FORCE_TYPES.contains(&kind)
}
pub fn is_structure(kind: UnitType) -> bool {
    STRUCTURE_TYPES.contains(&kind)
}

/// `UNIT_NAMES`.
pub fn unit_name(kind: UnitType) -> &'static str {
    match kind {
        UnitType::Carrier => "Carrier",
        UnitType::Cruiser => "Cruiser",
        UnitType::Destroyer => "Destroyer",
        UnitType::Dreadnought => "Dreadnought",
        UnitType::Fighter => "Fighter",
        UnitType::Flagship => "Flagship",
        UnitType::Infantry => "Infantry",
        UnitType::Mech => "Mech",
        UnitType::Pds => "PDS",
        UnitType::Spacedock => "Space Dock",
        UnitType::Warsun => "War Sun",
    }
}

/// A unit type as its TypeScript string, such as "spacedock".
pub fn unit_type_str(kind: UnitType) -> &'static str {
    match kind {
        UnitType::Carrier => "carrier",
        UnitType::Cruiser => "cruiser",
        UnitType::Destroyer => "destroyer",
        UnitType::Dreadnought => "dreadnought",
        UnitType::Fighter => "fighter",
        UnitType::Flagship => "flagship",
        UnitType::Infantry => "infantry",
        UnitType::Mech => "mech",
        UnitType::Pds => "pds",
        UnitType::Spacedock => "spacedock",
        UnitType::Warsun => "warsun",
    }
}

/// `EXPANSIONS`: the opt-in content, with names for the setup screen.
pub const EXPANSIONS: [(Expansion, &str, &str); 6] = [
    (
        Expansion::Pok,
        "Prophecy of Kings",
        "Mechs, leaders, exploration, relics, legendary planets and the wormhole nexus.",
    ),
    (Expansion::Te, "Thunder's Edge", "Breakthroughs, new factions, action cards and relics."),
    (Expansion::Codex1, "Codex I: Ordinian", "Revised technologies, promissory notes and 20 action cards."),
    (Expansion::Codex2, "Codex II: Affinity", "Three additional relics. Requires Prophecy of Kings."),
    (
        Expansion::Codex3,
        "Codex III: Vigil",
        "Council Keleres and frontier exploration cards. Requires Prophecy of Kings.",
    ),
    (Expansion::Codex4, "Codex IV: Liberation", "Revised technologies and three relics."),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_load() {
        assert!(!units().is_empty());
        assert!(!faction_setups().is_empty());
        assert!(!system_data().is_empty());
        assert!(!factions().is_empty());
        for f in [
            abilities().len(),
            action_cards().len(),
            agendas().len(),
            attachments().len(),
            breakthroughs().len(),
            explorations().len(),
            galactic_events().len(),
            leaders().len(),
            objectives().len(),
            promissory_notes().len(),
            relics().len(),
            strategy_cards().len(),
            technologies().len(),
        ] {
            assert!(f > 0);
        }
        // JavaScript key order: integer-like ids ascending, then the rest.
        let keys: Vec<&String> = system_data().keys().collect();
        assert_eq!(keys[0], "1");
    }

    #[test]
    fn printing_keys() {
        let t = technologies().iter().find(|t| t.name.contains('Ω'));
        if let Some(t) = t {
            assert!(!printing_key(t).contains('Ω'));
        }
    }
}
