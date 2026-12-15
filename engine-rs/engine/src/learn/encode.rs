//! Encoding version 1 (engine-rs/TRAINING.md): a position, seen by one seat,
//! as fixed-size tensors for the value network.
//!
//! Everything is relative to `me`: player rows and every per-seat column are
//! rotated so that `me` is index 0, then clockwise by `state.seating`. Only
//! what `me` could see is used: `me`'s own action cards, promissory notes and
//! secret objectives; for everyone else only the counts.
//!
//! Feature names, in order, are in `schema()` and in
//! engine-rs/learn/schema.json (written by `cargo run --bin schema`). Each
//! name carries its scaling where it isn't 0/1: `/4` means the raw count
//! divided by 4.
use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Serialize;

use crate::bots::net::features::{features, FEATURE_COUNT, FEATURE_NAMES};
use crate::bots::net::models::network_named;
use crate::bots::plans::CARD_KINDS;
use crate::bots::scorer::DEFAULT_NETWORK;
use crate::data::{
    action_cards, agendas, factions, objectives, technologies, technologies_by_id, Anomaly, AgendaType, ObjectiveKind,
    ObjectivePhase, PlanetTrait, SystemType, TechSpecialty,
};
use crate::engine::board::{
    adjacent_systems, info_of, is_legendary, planet_influence, planet_resources, planet_tech_specialties,
    planet_traits, wormholes_of, MECATOL_REX,
};
use crate::engine::control::victory_points;
use crate::engine::objectives::{objective_progress, objective_status, Met};
use crate::engine::phases::available_strategy_cards;
use crate::engine::strategic::strategy_kind;
use crate::state::{GameState, LeaderStatus, Phase, PlayerId, UnitGroup, UnitType, Wormhole};

pub const VERSION: u32 = 1;
pub const S_MAX: usize = 64;
pub const E_MAX: usize = 512;
pub const O_MAX: usize = 16;
pub const P_MAX: usize = 6;

const UNIT_ORDER: [UnitType; 11] = [
    UnitType::Carrier,
    UnitType::Cruiser,
    UnitType::Destroyer,
    UnitType::Dreadnought,
    UnitType::Fighter,
    UnitType::Flagship,
    UnitType::Warsun,
    UnitType::Infantry,
    UnitType::Mech,
    UnitType::Pds,
    UnitType::Spacedock,
];
const ANOMALIES: [Anomaly; 5] =
    [Anomaly::Nebula, Anomaly::GravityRift, Anomaly::AsteroidField, Anomaly::Supernova, Anomaly::EntropicScar];
const WORMHOLES: [Wormhole; 5] = [Wormhole::Alpha, Wormhole::Beta, Wormhole::Gamma, Wormhole::Delta, Wormhole::Epsilon];
const SPECIALTIES: [TechSpecialty; 4] =
    [TechSpecialty::Biotic, TechSpecialty::Warfare, TechSpecialty::Propulsion, TechSpecialty::Cybernetic];
const COLORS: [TechSpecialty; 4] =
    [TechSpecialty::Propulsion, TechSpecialty::Biotic, TechSpecialty::Cybernetic, TechSpecialty::Warfare];
const TRAITS: [PlanetTrait; 3] = [PlanetTrait::Cultural, PlanetTrait::Hazardous, PlanetTrait::Industrial];
const PHASES: [Phase; 4] = [Phase::Strategy, Phase::Action, Phase::Status, Phase::Agenda];
const GENERIC_NOTES: [&str; 5] = ["cf", "ps", "sftt", "ta", "an"];

// --- Feature names --------------------------------------------------------

const SYS_TILE: [&str; 16] = [
    "planets",
    "resources/6",
    "influence/6",
    "nebula",
    "gravity_rift",
    "asteroid_field",
    "supernova",
    "entropic_scar",
    "wormhole_alpha",
    "wormhole_beta",
    "wormhole_gamma",
    "wormhole_delta",
    "wormhole_epsilon",
    "red_tile",
    "hyperlane",
    "on_board",
];
/// Per seat k (rotated): unit counts summed over space and planets.
const SYS_SEAT: [&str; 13] = [
    "carrier/4",
    "cruiser/4",
    "destroyer/4",
    "dreadnought/4",
    "fighter/4",
    "flagship/4",
    "warsun/4",
    "infantry/4",
    "mech/4",
    "pds/4",
    "spacedock/4",
    "damaged/4",
    "command_token",
];
const SYS_PLANETS: [&str; 10] = [
    "planets_exhausted",
    "spec_biotic",
    "spec_warfare",
    "spec_propulsion",
    "spec_cybernetic",
    "trait_cultural",
    "trait_hazardous",
    "trait_industrial",
    "legendary",
    "attachments",
];
const SYS_FLAGS: [&str; 3] = ["mecatol_rex", "frontier_token", "active_system"];
const SYS_EXPANSION: [&str; 3] = ["sleeper_tokens", "ion_storm", "galvanized/4"];

const PL_SCALARS: [&str; 33] = [
    "present",
    "eliminated",
    "vp/10",
    "vp_to_go/10",
    "tactic_tokens/5",
    "fleet_tokens/5",
    "strategy_tokens/5",
    "trade_goods/5",
    "commodities/5",
    "commodity_limit/5",
    "tech_propulsion/5",
    "tech_biotic/5",
    "tech_cybernetic/5",
    "tech_warfare/5",
    "unit_upgrades/5",
    "technologies/10",
    "faction_technologies/3",
    "passed",
    "speaker",
    "active",
    "action_cards/5",
    "secrets_held/3",
    "secrets_scored/3",
    "promissory_notes/5",
    "notes_in_play/3",
    "support_in_play/2",
    "planets/10",
    "resources/10",
    "influence/10",
    "ready_resources/10",
    "ready_influence/10",
    "public_points/10",
    "laws_owned/2",
];
const PL_EXPANSION: [&str; 5] =
    ["leaders_unlocked/3", "relics/3", "relic_fragments/3", "breakthrough_unlocked", "bonus_vp/2"];

const OBJ_SCALARS: [&str; 10] = [
    "points/2",
    "stage1",
    "stage2",
    "secret",
    "public",
    "my_secret_unscored",
    "my_secret_scored",
    "when_status",
    "when_action",
    "when_agenda",
];

const G_SCALARS: [&str; 10] = [
    "round/10",
    "my_turn",
    "tactical_in_progress",
    "custodians",
    "vp_target/10",
    "players/6",
    "publics_revealed/10",
    "stage1_deck/5",
    "stage2_deck/5",
    "agenda_number/2",
];

#[derive(Debug, Clone, Serialize)]
pub struct Schema {
    pub version: u32,
    #[serde(rename = "S_MAX")]
    pub s_max: usize,
    #[serde(rename = "E_MAX")]
    pub e_max: usize,
    #[serde(rename = "O_MAX")]
    pub o_max: usize,
    #[serde(rename = "P_MAX")]
    pub p_max: usize,
    #[serde(rename = "F_sys")]
    pub f_sys: usize,
    #[serde(rename = "F_pl")]
    pub f_pl: usize,
    #[serde(rename = "F_obj")]
    pub f_obj: usize,
    #[serde(rename = "F_g")]
    pub f_g: usize,
    pub systems: Vec<String>,
    pub players: Vec<String>,
    pub objectives: Vec<String>,
    pub global: Vec<String>,
}

/// Lookup tables, built once.
struct Tables {
    /// Technology id to its slot in the multi-hot: generic technologies by
    /// themselves, faction unit upgrades on the generic upgrade they replace.
    tech_slot: HashMap<&'static str, usize>,
    tech_count: usize,
    faction_index: HashMap<crate::state::FactionId, usize>,
    objective_index: HashMap<&'static str, usize>,
    law_index: HashMap<&'static str, usize>,
    /// Action card id to its name's slot.
    card_slot: HashMap<&'static str, usize>,
    card_names: Vec<&'static str>,
    /// Mean and deviation for the 65 hand-made features (v4's).
    feature_norm: Option<(Vec<f32>, Vec<f32>)>,
    schema: Schema,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(build_tables)
}

pub fn schema() -> &'static Schema {
    &tables().schema
}

/// The slot of a technology in the encoding's technology multi-hot (generic
/// technologies by themselves, faction unit upgrades on the generic upgrade
/// they replace), and how many slots there are.
pub fn technology_slot(id: &str) -> Option<usize> {
    tables().tech_slot.get(id).copied()
}

pub fn technology_slots() -> usize {
    tables().tech_count
}

fn build_tables() -> Tables {
    let generic: Vec<&'static str> =
        technologies().iter().filter(|t| t.faction.is_none()).map(|t| t.id.as_str()).collect();
    let mut tech_slot: HashMap<&'static str, usize> = generic.iter().enumerate().map(|(i, &t)| (t, i)).collect();
    for t in technologies() {
        if t.faction.is_some() {
            if let Some(slot) = t.base_upgrade.as_deref().and_then(|b| tech_slot.get(b).copied()) {
                tech_slot.insert(t.id.as_str(), slot);
            }
        }
    }
    let faction_ids: Vec<_> = factions().keys().copied().collect();
    let faction_index = faction_ids.iter().enumerate().map(|(i, &f)| (f, i)).collect();
    let objective_ids: Vec<&'static str> = objectives().iter().map(|o| o.id.as_str()).collect();
    let objective_index = objective_ids.iter().enumerate().map(|(i, &o)| (o, i)).collect();
    let law_ids: Vec<&'static str> =
        agendas().iter().filter(|a| a.kind == AgendaType::Law).map(|a| a.id.as_str()).collect();
    let law_index = law_ids.iter().enumerate().map(|(i, &o)| (o, i)).collect();
    let mut card_names: Vec<&'static str> = Vec::new();
    let mut card_slot = HashMap::new();
    for c in action_cards() {
        let slot = match card_names.iter().position(|&n| n == c.name.as_str()) {
            Some(s) => s,
            None => {
                card_names.push(c.name.as_str());
                card_names.len() - 1
            }
        };
        card_slot.insert(c.id.as_str(), slot);
    }
    let feature_norm = std::panic::catch_unwind(|| network_named(DEFAULT_NETWORK)).ok().map(|n| {
        (n.means.clone(), n.deviations.iter().map(|&d| if d > 1e-6 { d } else { 1.0 }).collect::<Vec<f32>>())
    });

    let name = |s: &str| s.to_string();
    let mut systems: Vec<String> = SYS_TILE.iter().map(|s| name(s)).collect();
    for k in 0..P_MAX {
        systems.extend(SYS_SEAT.iter().map(|s| format!("p{k}_{s}")));
    }
    for k in 0..P_MAX {
        systems.push(format!("planets_controlled_p{k}"));
    }
    systems.push("planets_uncontrolled".into());
    systems.extend(SYS_PLANETS.iter().map(|s| name(s)));
    for k in 0..P_MAX {
        systems.push(format!("home_p{k}"));
    }
    systems.extend(SYS_FLAGS.iter().map(|s| name(s)));
    systems.extend(SYS_EXPANSION.iter().map(|s| name(s)));

    let mut players: Vec<String> = PL_SCALARS.iter().map(|s| name(s)).collect();
    players.extend(CARD_KINDS.iter().map(|k| format!("card_{k}")));
    players.extend(CARD_KINDS.iter().map(|k| format!("card_{k}_exhausted")));
    players.extend(PL_EXPANSION.iter().map(|s| name(s)));
    players.extend(generic.iter().map(|t| format!("tech:{t}")));
    players.extend(faction_ids.iter().map(|f| format!("faction:{}", serde_json::to_value(f).unwrap().as_str().unwrap())));

    let mut objs: Vec<String> = OBJ_SCALARS.iter().map(|s| name(s)).collect();
    for k in 0..P_MAX {
        objs.push(format!("scored_p{k}"));
    }
    for k in 0..P_MAX {
        objs.push(format!("progress_p{k}"));
    }
    objs.push("has_progress".into());
    for k in 0..P_MAX {
        objs.push(format!("met_p{k}"));
    }
    objs.extend(objective_ids.iter().map(|o| format!("objective:{o}")));

    let mut global: Vec<String> = G_SCALARS.iter().map(|s| name(s)).collect();
    global.extend(["phase_strategy", "phase_action", "phase_status", "phase_agenda"].iter().map(|s| name(s)));
    for k in 0..P_MAX {
        global.push(format!("speaker_p{k}"));
    }
    for k in 0..P_MAX {
        global.push(format!("active_p{k}"));
    }
    global.extend(CARD_KINDS.iter().map(|k| format!("available_{k}")));
    global.extend(CARD_KINDS.iter().map(|k| format!("available_{k}_bonus/3")));
    global.extend(law_ids.iter().map(|l| format!("law:{l}")));
    global.extend(card_names.iter().map(|c| format!("my_card:{c}")));
    global.extend(GENERIC_NOTES.iter().map(|n| format!("my_note:{n}")));
    global.push("my_faction_notes".into());
    global.extend(FEATURE_NAMES.iter().map(|f| format!("hand:{f}")));

    let schema = Schema {
        version: VERSION,
        s_max: S_MAX,
        e_max: E_MAX,
        o_max: O_MAX,
        p_max: P_MAX,
        f_sys: systems.len(),
        f_pl: players.len(),
        f_obj: objs.len(),
        f_g: global.len(),
        systems,
        players,
        objectives: objs,
        global,
    };
    Tables {
        tech_slot,
        tech_count: generic.len(),
        faction_index,
        objective_index,
        law_index,
        card_slot,
        card_names,
        feature_norm,
        schema,
    }
}

// --- The encoding ---------------------------------------------------------

/// One position's tensors, flattened row-major.
#[derive(Debug, Clone, PartialEq)]
pub struct Encoded {
    pub systems: Vec<f32>,
    pub system_mask: Vec<f32>,
    pub edges: Vec<i32>,
    pub edge_mask: Vec<f32>,
    pub players: Vec<f32>,
    pub objectives: Vec<f32>,
    pub objective_mask: Vec<f32>,
    pub global: Vec<f32>,
}

impl Default for Encoded {
    fn default() -> Self {
        Self::new()
    }
}

impl Encoded {
    pub fn new() -> Self {
        let s = schema();
        Encoded {
            systems: vec![0.0; S_MAX * s.f_sys],
            system_mask: vec![0.0; S_MAX],
            edges: vec![0; E_MAX * 2],
            edge_mask: vec![0.0; E_MAX],
            players: vec![0.0; P_MAX * s.f_pl],
            objectives: vec![0.0; O_MAX * s.f_obj],
            objective_mask: vec![0.0; O_MAX],
            global: vec![0.0; s.f_g],
        }
    }

    fn clear(&mut self) {
        self.systems.fill(0.0);
        self.system_mask.fill(0.0);
        self.edges.fill(0);
        self.edge_mask.fill(0.0);
        self.players.fill(0.0);
        self.objectives.fill(0.0);
        self.objective_mask.fill(0.0);
        self.global.fill(0.0);
    }
}

/// A cursor over one row.
struct Row<'a> {
    out: &'a mut [f32],
    at: usize,
}

impl<'a> Row<'a> {
    fn new(out: &'a mut [f32]) -> Self {
        Row { out, at: 0 }
    }
    #[inline]
    fn put(&mut self, v: f64) {
        self.out[self.at] = v as f32;
        self.at += 1;
    }
    #[inline]
    fn flag(&mut self, b: bool) {
        self.put(if b { 1.0 } else { 0.0 });
    }
    /// Reserves `n` columns, returning where they start.
    #[inline]
    fn block(&mut self, n: usize) -> usize {
        let start = self.at;
        self.at += n;
        start
    }
    fn done(&self) {
        debug_assert_eq!(self.at, self.out.len(), "row written to {} of {}", self.at, self.out.len());
    }
}

/// Seat order and rotation as seen from `me`.
pub struct Seats {
    /// rotated index -> player id
    pub order: Vec<PlayerId>,
    /// player id -> rotated index (players ids are small integers)
    pub index: [usize; 16],
}

pub fn seats_from(state: &GameState, me: PlayerId) -> Seats {
    let n = state.seating.len();
    let start = state.seating.iter().position(|&p| p == me).expect("me is seated");
    let order: Vec<PlayerId> = (0..n).map(|i| state.seating[(start + i) % n]).collect();
    let mut index = [usize::MAX; 16];
    for (i, &p) in order.iter().enumerate() {
        index[p as usize] = i;
    }
    Seats { order, index }
}

impl Seats {
    #[inline]
    pub fn of(&self, p: PlayerId) -> Option<usize> {
        let i = *self.index.get(p as usize)?;
        (i < P_MAX).then_some(i)
    }
}

/// The parts of an encoding that don't depend on the seat: adjacency, and
/// every player's standing on the revealed public objectives. Compute once
/// per position and encode it for every seat with `encode_with`.
pub struct Shared {
    /// Directed edges between system rows (rows in `state.systems` order).
    pub edges: Vec<(i32, i32)>,
    /// Per revealed public objective, per player id: (has a progress
    /// measure, progress have/need clipped to 1, met).
    pub publics: Vec<[(bool, f32, bool); 16]>,
}

impl Shared {
    pub fn new(state: &GameState) -> Shared {
        let keys: Vec<i32> = state.systems.keys().copied().take(S_MAX).collect();
        let row_of = |k: i32| keys.iter().position(|&x| x == k);
        let n = keys.len();
        let mut seen = vec![false; n * n];
        let mut edges = Vec::with_capacity(E_MAX);
        for (a, &key) in keys.iter().enumerate() {
            for other in adjacent_systems(state, key, None) {
                let Some(b) = row_of(other) else { continue };
                for (x, y) in [(a, b), (b, a)] {
                    if x != y && !seen[x * n + y] && edges.len() < E_MAX {
                        seen[x * n + y] = true;
                        edges.push((x as i32, y as i32));
                    }
                }
            }
        }
        Shared { edges, publics: Shared::publics_of(state) }
    }

    /// `Shared` for a position on the same board as `base` (same systems
    /// and adjacency, e.g. after a transaction): reuses its edges.
    pub fn on_board_of(base: &Shared, state: &GameState) -> Shared {
        Shared { edges: base.edges.clone(), publics: Shared::publics_of(state) }
    }

    fn publics_of(state: &GameState) -> Vec<[(bool, f32, bool); 16]> {
        state
            .public_objectives
            .iter()
            .filter(|o| o.revealed)
            .map(|o| {
                let mut per = [(false, 0.0, false); 16];
                for &p in &state.seating {
                    if state.players[&p].eliminated || p as usize >= 16 {
                        continue;
                    }
                    per[p as usize] = standing(state, p, &o.id);
                }
                per
            })
            .collect()
    }
}

fn standing(state: &GameState, p: PlayerId, id: &str) -> (bool, f32, bool) {
    let (has, progress) = match objective_progress(state, p, id) {
        Some(pr) if pr.need > 0 => (true, (pr.have as f32 / pr.need as f32).min(1.0)),
        Some(_) => (true, 0.0),
        None => (false, 0.0),
    };
    (has, progress, matches!(objective_status(state, p, id).met, Met::Bool(true)))
}

pub fn encode(state: &GameState, me: PlayerId) -> Encoded {
    let mut out = Encoded::new();
    encode_into(state, me, &mut out);
    out
}

fn units_of(group: Option<&UnitGroup>, base: usize, row: &mut [f32]) {
    let Some(group) = group else { return };
    for (&kind, stack) in group {
        if stack.count <= 0 {
            continue;
        }
        let slot = UNIT_ORDER.iter().position(|&u| u == kind).unwrap();
        row[base + slot] += stack.count as f32 / 4.0;
        row[base + 11] += stack.damaged as f32 / 4.0;
    }
}

fn galvanized_of(group: Option<&UnitGroup>) -> f32 {
    group.map_or(0.0, |g| g.values().map(|s| s.galvanized.unwrap_or(0) as f32).sum())
}

/// Encodes into `out`, reusing its buffers.
pub fn encode_into(state: &GameState, me: PlayerId, out: &mut Encoded) {
    encode_with(state, me, &Shared::new(state), out)
}

/// Encodes into `out`, reusing its buffers and the seat-independent parts.
pub fn encode_with(state: &GameState, me: PlayerId, shared: &Shared, out: &mut Encoded) {
    let t = tables();
    let s = &t.schema;
    out.clear();
    let seats = seats_from(state, me);
    let me_player = &state.players[&me];

    // --- systems
    let active_system = state.tactical.as_ref().map(|t| t.system);
    for (i, system) in state.systems.values().take(S_MAX).enumerate() {
        out.system_mask[i] = 1.0;
        let row = &mut out.systems[i * s.f_sys..(i + 1) * s.f_sys];
        let info = info_of(system);
        let mut r = Row::new(row);
        let (mut res, mut inf) = (0.0, 0.0);
        for p in &system.planets {
            res += planet_resources(state, p) as f64;
            inf += planet_influence(state, p) as f64;
        }
        r.put(system.planets.len() as f64);
        r.put(res / 6.0);
        r.put(inf / 6.0);
        for a in ANOMALIES {
            r.flag(info.is_some_and(|i| i.anomalies.contains(&a)));
        }
        let wormholes = wormholes_of(system);
        for w in WORMHOLES {
            r.flag(wormholes.contains(&w));
        }
        r.flag(info.is_some_and(|i| i.kind == SystemType::Red));
        r.flag(info.is_some_and(|i| i.kind == SystemType::Hyperlane));
        r.flag(system.on_board);

        let seat_base = r.block(P_MAX * SYS_SEAT.len());
        let mut galvanized = 0.0;
        for (&p, group) in &system.space {
            galvanized += galvanized_of(Some(group));
            if let Some(k) = seats.of(p) {
                units_of(Some(group), seat_base + k * SYS_SEAT.len(), r.out);
            }
        }
        for &p in &system.command_tokens {
            if let Some(k) = seats.of(p) {
                r.out[seat_base + k * SYS_SEAT.len() + 12] = 1.0;
            }
        }
        let ctrl_base = r.block(P_MAX + 1);
        let planets_base = r.block(SYS_PLANETS.len());
        let mut sleepers = 0.0;
        for name in &system.planets {
            let Some(planet) = state.planets.get(name) else { continue };
            for (&p, group) in &planet.units {
                galvanized += galvanized_of(Some(group));
                if let Some(k) = seats.of(p) {
                    units_of(Some(group), seat_base + k * SYS_SEAT.len(), r.out);
                }
            }
            match planet.controller.and_then(|c| seats.of(c)) {
                Some(k) => r.out[ctrl_base + k] += 1.0,
                None => r.out[ctrl_base + P_MAX] += 1.0,
            }
            let o = &mut r.out[planets_base..planets_base + SYS_PLANETS.len()];
            if planet.exhausted {
                o[0] += 1.0;
            }
            for spec in planet_tech_specialties(state, name) {
                let j = SPECIALTIES.iter().position(|&x| x == spec).unwrap();
                o[1 + j] += 1.0;
            }
            for tr in planet_traits(state, name) {
                let j = TRAITS.iter().position(|&x| x == tr).unwrap();
                o[5 + j] += 1.0;
            }
            if is_legendary(state, name) {
                o[8] += 1.0;
            }
            o[9] += planet.attachments.len() as f32;
            if planet.sleeper == Some(true) {
                sleepers += 1.0;
            }
        }
        let home_base = r.block(P_MAX);
        if let Some(k) = system.home_of.and_then(|h| seats.of(h)) {
            r.out[home_base + k] = 1.0;
        }
        r.flag(system.planets.iter().any(|p| p == MECATOL_REX));
        r.flag(system.frontier);
        r.flag(active_system == Some(system.key));
        r.put(sleepers);
        r.flag(state.ion_storm.as_ref().is_some_and(|st| st.system == system.key));
        r.put(galvanized as f64 / 4.0);
        r.done();
    }

    // --- edges (both directions)
    for (e, &(x, y)) in shared.edges.iter().enumerate() {
        out.edges[e * 2] = x;
        out.edges[e * 2 + 1] = y;
        out.edge_mask[e] = 1.0;
    }

    // --- players
    let vp_target = state.options.victory_points as f64;
    for (k, &p) in seats.order.iter().enumerate().take(P_MAX) {
        let player = &state.players[&p];
        let row = &mut out.players[k * s.f_pl..(k + 1) * s.f_pl];
        let mut r = Row::new(row);
        let vp = victory_points(state, p) as f64;
        r.flag(!player.eliminated);
        r.flag(player.eliminated);
        r.put(vp / 10.0);
        r.put((vp_target - vp) / 10.0);
        r.put(player.pools.tactic as f64 / 5.0);
        r.put(player.pools.fleet as f64 / 5.0);
        r.put(player.pools.strategy as f64 / 5.0);
        r.put(player.trade_goods as f64 / 5.0);
        r.put(player.commodities as f64 / 5.0);
        r.put(player.commodity_limit as f64 / 5.0);
        let mut colors = [0.0f64; 4];
        let (mut upgrades, mut faction_techs) = (0.0, 0.0);
        let tech_base_offset;
        for tech in &player.technologies {
            if let Some(d) = technologies_by_id().get(tech.as_str()) {
                if let Some(c) = d.color {
                    colors[COLORS.iter().position(|&x| x == c).unwrap()] += 1.0;
                }
                if d.unit_upgrade {
                    upgrades += 1.0;
                }
                if d.faction.is_some() {
                    faction_techs += 1.0;
                }
            }
        }
        for c in colors {
            r.put(c / 5.0);
        }
        r.put(upgrades / 5.0);
        r.put(player.technologies.len() as f64 / 10.0);
        r.put(faction_techs / 3.0);
        r.flag(player.passed);
        r.flag(state.speaker == p);
        r.flag(state.active_player == Some(p));
        r.put(player.action_cards.len() as f64 / 5.0);
        r.put(player.secret_objectives.len() as f64 / 3.0);
        r.put(player.scored_secrets.len() as f64 / 3.0);
        r.put(player.promissory_notes.len() as f64 / 5.0);
        r.put(player.promissory_notes_in_play.len() as f64 / 3.0);
        r.put(player.promissory_notes_in_play.iter().filter(|n| n.id == "sftt").count() as f64 / 2.0);
        let (mut planets, mut res, mut inf, mut rres, mut rinf) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for planet in state.planets.values().filter(|pl| pl.controller == Some(p)) {
            let (pr, pi) = (planet_resources(state, &planet.name) as f64, planet_influence(state, &planet.name) as f64);
            planets += 1.0;
            res += pr;
            inf += pi;
            if !planet.exhausted {
                rres += pr;
                rinf += pi;
            }
        }
        r.put(planets / 10.0);
        r.put(res / 10.0);
        r.put(inf / 10.0);
        r.put(rres / 10.0);
        r.put(rinf / 10.0);
        let public_points: i32 = state
            .public_objectives
            .iter()
            .filter(|o| o.scored_by.contains(&p))
            .map(|o| crate::data::objectives_by_id().get(o.id.as_str()).map_or(0, |d| d.points))
            .sum();
        r.put(public_points as f64 / 10.0);
        r.put(state.laws.iter().filter(|l| l.owner == Some(p)).count() as f64 / 2.0);
        let held = r.block(CARD_KINDS.len());
        let exhausted = r.block(CARD_KINDS.len());
        for card in &player.strategy_cards {
            let kind = strategy_kind(&card.id);
            if let Some(j) = CARD_KINDS.iter().position(|&c| c == kind) {
                r.out[held + j] = 1.0;
                if card.exhausted {
                    r.out[exhausted + j] = 1.0;
                }
            }
        }
        r.put(player.leaders.iter().filter(|l| l.status != LeaderStatus::Locked).count() as f64 / 3.0);
        r.put(player.relics.len() as f64 / 3.0);
        r.put(player.relic_fragments.len() as f64 / 3.0);
        r.flag(player.breakthrough.as_ref().is_some_and(|b| b.unlocked));
        r.put(player.bonus_victory_points as f64 / 2.0);
        tech_base_offset = r.block(t.tech_count);
        for tech in &player.technologies {
            if let Some(&slot) = t.tech_slot.get(tech.as_str()) {
                r.out[tech_base_offset + slot] = 1.0;
            }
        }
        let faction_base = r.block(t.faction_index.len());
        if let Some(&f) = t.faction_index.get(&player.faction) {
            r.out[faction_base + f] = 1.0;
        }
        r.done();
    }

    // --- objectives: revealed publics, then my secrets, then my scored secrets
    let mut o = 0;
    let mut write_objective = |id: &str, public_index: Option<usize>, scored_by: &[PlayerId], mine_scored: bool, out: &mut Encoded| {
        let public = public_index.is_some();
        if o >= O_MAX {
            return;
        }
        let Some(data) = crate::data::objectives_by_id().get(id) else { return };
        out.objective_mask[o] = 1.0;
        let row = &mut out.objectives[o * s.f_obj..(o + 1) * s.f_obj];
        let mut r = Row::new(row);
        r.put(data.points as f64 / 2.0);
        r.flag(data.kind == ObjectiveKind::Stage1);
        r.flag(data.kind == ObjectiveKind::Stage2);
        r.flag(data.kind == ObjectiveKind::Secret);
        r.flag(public);
        r.flag(!public && !mine_scored);
        r.flag(!public && mine_scored);
        r.flag(data.phase == ObjectivePhase::Status);
        r.flag(data.phase == ObjectivePhase::Action);
        r.flag(data.phase == ObjectivePhase::Agenda);
        let scored = r.block(P_MAX);
        for &p in scored_by {
            if let Some(k) = seats.of(p) {
                r.out[scored + k] = 1.0;
            }
        }
        let progress = r.block(P_MAX);
        let has_progress = r.block(1);
        let met = r.block(P_MAX);
        // Everyone's standing on a public objective; on a secret, only mine.
        let mut put_standing = |k: usize, (has, pr, is_met): (bool, f32, bool)| {
            if has {
                r.out[has_progress] = 1.0;
            }
            r.out[progress + k] = pr;
            if is_met {
                r.out[met + k] = 1.0;
            }
        };
        match public_index {
            Some(j) => {
                for (k, &p) in seats.order.iter().enumerate().take(P_MAX) {
                    if !state.players[&p].eliminated {
                        put_standing(k, shared.publics[j][p as usize]);
                    }
                }
            }
            None => put_standing(0, standing(state, me, id)),
        }
        let ids = r.block(t.objective_index.len());
        if let Some(&j) = t.objective_index.get(id) {
            r.out[ids + j] = 1.0;
        }
        r.done();
        o += 1;
    };
    for (j, public) in state.public_objectives.iter().filter(|o| o.revealed).enumerate() {
        write_objective(&public.id, Some(j), &public.scored_by, false, out);
    }
    for secret in &me_player.secret_objectives {
        write_objective(secret, None, &[], false, out);
    }
    for secret in &me_player.scored_secrets {
        write_objective(secret, None, &[me], true, out);
    }

    // --- global
    let mut r = Row::new(&mut out.global);
    r.put(state.round as f64 / 10.0);
    r.flag(state.active_player == Some(me));
    r.flag(state.tactical.is_some());
    r.flag(state.custodians);
    r.put(vp_target / 10.0);
    r.put(state.seating.len() as f64 / 6.0);
    r.put(state.public_objectives.iter().filter(|o| o.revealed).count() as f64 / 10.0);
    r.put(state.decks.stage1.draw.len() as f64 / 5.0);
    r.put(state.decks.stage2.draw.len() as f64 / 5.0);
    r.put(state.agenda.as_ref().map_or(0, |a| a.number) as f64 / 2.0);
    for ph in PHASES {
        r.flag(state.phase == ph);
    }
    let speaker = r.block(P_MAX);
    if let Some(k) = seats.of(state.speaker) {
        r.out[speaker + k] = 1.0;
    }
    let active = r.block(P_MAX);
    if let Some(k) = state.active_player.and_then(|a| seats.of(a)) {
        r.out[active + k] = 1.0;
    }
    let available = r.block(CARD_KINDS.len());
    let bonus = r.block(CARD_KINDS.len());
    if state.phase == Phase::Strategy {
        for card in available_strategy_cards(state) {
            let kind = strategy_kind(&card);
            if let Some(j) = CARD_KINDS.iter().position(|&c| c == kind) {
                r.out[available + j] = 1.0;
                r.out[bonus + j] = state.strategy_card_bonus.get(&card).copied().unwrap_or(0) as f32 / 3.0;
            }
        }
    }
    let laws = r.block(t.law_index.len());
    for law in &state.laws {
        if let Some(&j) = t.law_index.get(law.id.as_str()) {
            r.out[laws + j] = 1.0;
        }
    }
    let hand = r.block(t.card_names.len());
    for card in &me_player.action_cards {
        if let Some(&j) = t.card_slot.get(card.as_str()) {
            r.out[hand + j] += 1.0;
        }
    }
    let notes = r.block(GENERIC_NOTES.len() + 1);
    for note in &me_player.promissory_notes {
        match GENERIC_NOTES.iter().position(|&n| n == note.id) {
            Some(j) => r.out[notes + j] += 1.0,
            None => r.out[notes + GENERIC_NOTES.len()] += 1.0,
        }
    }
    let hand_made = r.block(FEATURE_COUNT);
    let raw = features(state, me);
    for (j, v) in raw.into_iter().enumerate() {
        r.out[hand_made + j] = match &t.feature_norm {
            Some((m, d)) => (v - m[j]) / d[j],
            None => v,
        };
    }
    r.done();
}
