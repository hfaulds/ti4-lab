//! The policy head's inputs (engine-rs/learn/FORMAT.md, "Policy shards"):
//! a small feature row per candidate of the scorer's action choice,
//! computed from the move and the current position only (never from its
//! simulated result, so ranking can happen before any simulation), plus the
//! row of its target system in the encoding's `systems` tensor.
//!
//! Also the recorder self-play uses to write the scorer's decisions: a
//! thread-local list a learned scorer seat appends to when it chooses an
//! action with every candidate evaluated.
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;

use safetensors::tensor::{Dtype, TensorView};

use crate::actions::{GameAction, StrategicPayload, StructureType};
use crate::bots::plans::landing_targets;
use crate::bots::value::unit_worth;
use crate::data::{is_ground_force, is_ship};
use crate::engine::board::{adjacent_systems, other_ship_owners, MECATOL_REX};
use crate::engine::economy::{production_capacity, CapacityOptions};
use crate::engine::helpers::{count_of, total_units, unit_types};
use crate::learn::encode::{technology_slot, technology_slots, Encoded, S_MAX};
use crate::learn::shard::{Batch, Labels};
use crate::state::{GameState, PlayerId, SystemKey, UnitGroup};

/// Candidates per decision kept in a shard row (more are dropped, last first).
pub const C_MAX: usize = 32;
pub const POLICY_SHARD_SIZE: usize = 4096;
/// Version of the candidate features; bump when the layout changes.
pub const POLICY_VERSION: u32 = 1;

const KINDS: [&str; 11] = [
    "pass",
    "tactical",
    "attack",
    "leadership",
    "diplomacy",
    "politics",
    "construction",
    "trade",
    "warfare",
    "technology",
    "imperial",
];

const NUMERIC: [&str; 26] = [
    "rank/10",
    "has_target",
    "target_enemy_fleet/10",
    "target_landings/4",
    "target_landing_worth/10",
    "target_custodians",
    "target_my_production/4",
    "target_hops_from_home/4",
    "target_my_ships/10",
    "target_my_ships_adjacent/10",
    "target_enemy_adjacent",
    "target_enemy_ground/4",
    "target_my_home",
    "target_mecatol",
    "target_planets/3",
    "target_uncontrolled_planets/3",
    "leadership_influence/6",
    "leadership_tokens/6",
    "diplomacy_readied/4",
    "politics_speaker_me",
    "construction_docks",
    "construction_pds/2",
    "warfare_remove",
    "technology_research/2",
    "imperial_objective",
    "imperial_points/2",
];

/// Feature names in order: kind one-hot, numeric features, then the
/// technology multi-hot (slots as in the encoding's players rows).
pub fn candidate_names() -> &'static Vec<String> {
    static NAMES: OnceLock<Vec<String>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let mut v: Vec<String> = KINDS.iter().map(|k| format!("kind_{k}")).collect();
        v.extend(NUMERIC.iter().map(|s| s.to_string()));
        let schema = crate::learn::encode::schema();
        let techs: Vec<&String> = schema.players.iter().filter(|n| n.starts_with("tech:")).collect();
        assert_eq!(techs.len(), technology_slots());
        v.extend(techs.iter().map(|n| format!("research_{n}")));
        v
    })
}

pub fn f_cand() -> usize {
    candidate_names().len()
}

const NUM_AT: usize = KINDS.len();
const TECH_AT: usize = KINDS.len() + NUMERIC.len();

fn num(name: &str) -> usize {
    NUM_AT + NUMERIC.iter().position(|&n| n == name).expect("feature")
}

/// What is shared by every candidate of one decision.
pub struct Context {
    /// System key -> row in the encoding (state.systems order, first S_MAX).
    rows: HashMap<SystemKey, usize>,
    /// Hops from `me`'s home system.
    hops: HashMap<SystemKey, usize>,
}

impl Context {
    pub fn new(state: &GameState, id: PlayerId) -> Context {
        let rows = state.systems.keys().take(S_MAX).enumerate().map(|(i, &k)| (k, i)).collect();
        let mut hops = HashMap::new();
        let home = state.players[&id].home;
        let mut queue = VecDeque::from([home]);
        hops.insert(home, 0);
        while let Some(k) = queue.pop_front() {
            let d = hops[&k];
            for n in adjacent_systems(state, k, None) {
                if let std::collections::hash_map::Entry::Vacant(e) = hops.entry(n) {
                    e.insert(d + 1);
                    queue.push_back(n);
                }
            }
        }
        Context { rows, hops }
    }
}

fn worth(state: &GameState, owner: PlayerId, group: Option<&UnitGroup>, ships: bool) -> f64 {
    unit_types(group)
        .into_iter()
        .filter(|&t| !ships || is_ship(t))
        .map(|t| unit_worth(state, owner, t) * count_of(group, t) as f64)
        .sum()
}

/// One candidate's feature row and target system row (-1 when none).
/// `rank` is its index in its generator's list.
pub fn features(ctx: &Context, state: &GameState, id: PlayerId, action: &GameAction, rank: usize) -> (Vec<f32>, i32) {
    let mut f = vec![0f32; f_cand()];
    let kind = |f: &mut Vec<f32>, k: &str| f[KINDS.iter().position(|&x| x == k).unwrap()] = 1.0;
    f[num("rank/10")] = rank as f32 / 10.0;
    let mut target: Option<SystemKey> = None;
    match action {
        GameAction::Pass => kind(&mut f, "pass"),
        GameAction::ActivateSystem { system, .. } => {
            let key = *system;
            target = Some(key);
            let sys = &state.systems[&key];
            let enemies = other_ship_owners(sys, id);
            kind(&mut f, if enemies.is_empty() { "tactical" } else { "attack" });
            let enemy_fleet: f64 = enemies.iter().map(|&e| worth(state, e, sys.space.get(&e), true)).sum();
            f[num("target_enemy_fleet/10")] = (enemy_fleet / 10.0) as f32;
            let landings = landing_targets(state, id, key);
            f[num("target_landings/4")] = landings.len() as f32 / 4.0;
            let lw: i32 = landings
                .iter()
                .map(|t| {
                    crate::engine::board::planet_resources(state, &t.planet)
                        + crate::engine::board::planet_influence(state, &t.planet)
                })
                .sum();
            f[num("target_landing_worth/10")] = lw as f32 / 10.0;
            f[num("target_custodians")] = landings.iter().any(|t| t.custodians.is_some()) as i32 as f32;
            f[num("target_my_production/4")] =
                production_capacity(state, key, id, CapacityOptions::default()).unwrap_or(0) as f32 / 4.0;
            f[num("target_hops_from_home/4")] = ctx.hops.get(&key).map_or(2.5, |&h| h as f32 / 4.0);
            f[num("target_my_ships/10")] = (worth(state, id, sys.space.get(&id), true) / 10.0) as f32;
            let near = adjacent_systems(state, key, None);
            let adj: f64 = near.iter().map(|k| worth(state, id, state.systems[k].space.get(&id), true)).sum();
            f[num("target_my_ships_adjacent/10")] = (adj / 10.0) as f32;
            f[num("target_enemy_adjacent")] =
                near.iter().any(|k| !other_ship_owners(&state.systems[k], id).is_empty()) as i32 as f32;
            let ground: i32 = sys
                .planets
                .iter()
                .map(|p| {
                    state.planets[p]
                        .units
                        .iter()
                        .filter(|(&o, _)| o != id)
                        .map(|(_, g)| total_units(Some(g), is_ground_force))
                        .sum::<i32>()
                })
                .sum();
            f[num("target_enemy_ground/4")] = ground as f32 / 4.0;
            f[num("target_my_home")] = (state.players[&id].home == key) as i32 as f32;
            f[num("target_mecatol")] = sys.planets.iter().any(|p| p == MECATOL_REX) as i32 as f32;
            f[num("target_planets/3")] = sys.planets.len() as f32 / 3.0;
            f[num("target_uncontrolled_planets/3")] =
                sys.planets.iter().filter(|p| state.planets[*p].controller != Some(id)).count() as f32 / 3.0;
        }
        GameAction::StrategicAction { payload } => match payload {
            StrategicPayload::Leadership { influence, pools } => {
                kind(&mut f, "leadership");
                let spent = influence.as_ref().map_or(0, |p| {
                    crate::engine::economy::payment_value(
                        state,
                        Some(p),
                        crate::engine::economy::Currency::Influence,
                        true,
                        None,
                    )
                });
                f[num("leadership_influence/6")] = spent.min(6) as f32 / 6.0;
                let now = &state.players[&id].pools;
                let gained = (pools.tactic + pools.fleet + pools.strategy) - (now.tactic + now.fleet + now.strategy);
                f[num("leadership_tokens/6")] = gained as f32 / 6.0;
            }
            StrategicPayload::Diplomacy { system, ready } => {
                kind(&mut f, "diplomacy");
                target = *system;
                f[num("diplomacy_readied/4")] = ready.len() as f32 / 4.0;
            }
            StrategicPayload::Politics { speaker } => {
                kind(&mut f, "politics");
                f[num("politics_speaker_me")] = (*speaker == Some(id)) as i32 as f32;
            }
            StrategicPayload::Construction { structures, .. } => {
                kind(&mut f, "construction");
                let docks = structures.iter().filter(|s| s.structure == StructureType::Spacedock).count();
                f[num("construction_docks")] = docks as f32;
                f[num("construction_pds/2")] = (structures.len() - docks) as f32 / 2.0;
                if let Some(s) = structures.first() {
                    target = state.planets.get(&s.planet).map(|p| p.system);
                }
            }
            StrategicPayload::Trade { .. } => kind(&mut f, "trade"),
            StrategicPayload::Warfare { remove_from, .. } => {
                kind(&mut f, "warfare");
                f[num("warfare_remove")] = remove_from.is_some() as i32 as f32;
                target = *remove_from;
            }
            StrategicPayload::Technology { research, second, .. } => {
                kind(&mut f, "technology");
                let mut n = 0;
                for t in research.iter().map(|r| &r.technology).chain(second.iter().map(|s| &s.research.technology)) {
                    n += 1;
                    if let Some(slot) = technology_slot(t) {
                        f[TECH_AT + slot] = 1.0;
                    }
                }
                f[num("technology_research/2")] = n as f32 / 2.0;
            }
            StrategicPayload::Imperial { objective, .. } => {
                kind(&mut f, "imperial");
                if let Some(o) = objective {
                    f[num("imperial_objective")] = 1.0;
                    let points = crate::data::objectives_by_id().get(o.as_str()).map_or(1, |d| d.points);
                    f[num("imperial_points/2")] = points as f32 / 2.0;
                }
            }
        },
        _ => {}
    }
    let row = target.and_then(|k| ctx.rows.get(&k).copied()).map_or(-1, |r| r as i32);
    f[num("has_target")] = (row >= 0) as i32 as f32;
    (f, row)
}

/// One recorded decision: the position (encoded for `me`), each candidate's
/// features, target row and blended value (in VP: score / weights.vp), the
/// candidate taken and the best by value.
pub struct Decision {
    pub encoded: Encoded,
    pub seat: PlayerId,
    pub round: i32,
    pub ply: i32,
    pub features: Vec<Vec<f32>>,
    pub systems: Vec<i32>,
    pub values: Vec<f32>,
    pub chosen: usize,
    pub best: usize,
}

#[derive(Default)]
struct Recorder {
    on: bool,
    ply: i32,
    decisions: Vec<Decision>,
}

thread_local! {
    static RECORDER: RefCell<Recorder> = RefCell::new(Recorder::default());
}

/// Starts recording this thread's scorer decisions (self-play).
pub fn start_recording() {
    RECORDER.with(|r| *r.borrow_mut() = Recorder { on: true, ..Default::default() });
}

/// Stops recording and returns what was recorded.
pub fn take_recorded() -> Vec<Decision> {
    RECORDER.with(|r| std::mem::take(&mut *r.borrow_mut()).decisions)
}

pub fn recording() -> bool {
    RECORDER.with(|r| r.borrow().on)
}

/// The number of moves played so far (recorded with each decision).
pub fn note_ply(ply: usize) {
    RECORDER.with(|r| r.borrow_mut().ply = ply as i32);
}

pub fn record(mut d: Decision) {
    RECORDER.with(|r| {
        let mut r = r.borrow_mut();
        d.ply = r.ply;
        r.decisions.push(d);
    });
}

/// Policy rows: the position tensors and labels of `Batch` (one position per
/// decision; `value_now` is zero) plus the candidate tensors.
#[derive(Default)]
pub struct PolicyBatch {
    pub pos: Batch,
    pub cand: Vec<f32>,
    pub cand_mask: Vec<f32>,
    pub cand_sys: Vec<i32>,
    pub cand_value: Vec<f32>,
    pub chosen: Vec<i32>,
    pub best: Vec<i32>,
    pub n_cand: Vec<i32>,
}

impl PolicyBatch {
    pub fn n(&self) -> usize {
        self.pos.n
    }

    /// Adds a decision with its game labels (`labels.seat` etc. set by the caller).
    pub fn push(&mut self, d: &Decision, labels: &Labels) {
        if self.pos.n == 0 && self.pos.systems.capacity() == 0 {
            self.pos = Batch::with_capacity(64);
        }
        self.pos.push(&d.encoded, labels);
        let f = f_cand();
        let n = d.features.len().min(C_MAX);
        for c in 0..C_MAX {
            if c < n {
                self.cand.extend_from_slice(&d.features[c]);
                self.cand_mask.push(1.0);
                self.cand_sys.push(d.systems[c]);
                self.cand_value.push(d.values[c]);
            } else {
                self.cand.extend(std::iter::repeat_n(0.0, f));
                self.cand_mask.push(0.0);
                self.cand_sys.push(-1);
                self.cand_value.push(0.0);
            }
        }
        self.chosen.push(if d.chosen < n { d.chosen as i32 } else { -1 });
        self.best.push(if d.best < n { d.best as i32 } else { -1 });
        self.n_cand.push(d.features.len() as i32);
    }

    /// Moves rows `0..k` out into a new batch.
    pub fn split_front(&mut self, k: usize) -> PolicyBatch {
        let f = f_cand();
        let mut front = Batch::with_capacity(k);
        front.extend_from(&self.pos, 0, k);
        let mut rest = Batch::with_capacity(self.pos.n - k);
        rest.extend_from(&self.pos, k, self.pos.n);
        self.pos = rest;
        fn cut<T>(v: &mut Vec<T>, at: usize) -> Vec<T> {
            let tail = v.split_off(at);
            std::mem::replace(v, tail)
        }
        PolicyBatch {
            pos: front,
            cand: cut(&mut self.cand, k * C_MAX * f),
            cand_mask: cut(&mut self.cand_mask, k * C_MAX),
            cand_sys: cut(&mut self.cand_sys, k * C_MAX),
            cand_value: cut(&mut self.cand_value, k * C_MAX),
            chosen: cut(&mut self.chosen, k),
            best: cut(&mut self.best, k),
            n_cand: cut(&mut self.n_cand, k),
        }
    }

    pub fn append(&mut self, other: PolicyBatch) {
        if self.pos.n == 0 && self.pos.systems.capacity() == 0 {
            self.pos = Batch::with_capacity(other.pos.n);
        }
        self.pos.extend_from(&other.pos, 0, other.pos.n);
        self.cand.extend(other.cand);
        self.cand_mask.extend(other.cand_mask);
        self.cand_sys.extend(other.cand_sys);
        self.cand_value.extend(other.cand_value);
        self.chosen.extend(other.chosen);
        self.best.extend(other.best);
        self.n_cand.extend(other.n_cand);
    }

    pub fn to_safetensors(&self) -> Vec<u8> {
        let n = self.n();
        let f = f_cand();
        fn bytes<T>(v: &[T]) -> &[u8] {
            unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
        }
        let mut tensors: Vec<(&str, TensorView)> = self.pos.views();
        fn fv(shape: Vec<usize>, v: &[f32]) -> TensorView<'_> {
            TensorView::new(Dtype::F32, shape, bytes(v)).unwrap()
        }
        fn iv(shape: Vec<usize>, v: &[i32]) -> TensorView<'_> {
            TensorView::new(Dtype::I32, shape, bytes(v)).unwrap()
        }
        tensors.push(("cand", fv(vec![n, C_MAX, f], &self.cand)));
        tensors.push(("cand_mask", fv(vec![n, C_MAX], &self.cand_mask)));
        tensors.push(("cand_sys", iv(vec![n, C_MAX], &self.cand_sys)));
        tensors.push(("cand_value", fv(vec![n, C_MAX], &self.cand_value)));
        tensors.push(("chosen", iv(vec![n], &self.chosen)));
        tensors.push(("best", iv(vec![n], &self.best)));
        tensors.push(("n_cand", iv(vec![n], &self.n_cand)));
        let mut metadata = Batch::metadata();
        metadata.insert("policy_version".into(), POLICY_VERSION.to_string());
        metadata.insert("F_cand".into(), f.to_string());
        metadata.insert("C_MAX".into(), C_MAX.to_string());
        safetensors::tensor::serialize(tensors, Some(metadata)).expect("serialize policy shard")
    }

    pub fn write(&self, path: &std::path::Path) -> std::io::Result<u64> {
        crate::learn::shard::write_bytes(path, &self.to_safetensors())
    }

    pub fn from_safetensors(bytes: &[u8]) -> PolicyBatch {
        let st = safetensors::SafeTensors::deserialize(bytes).expect("a policy shard");
        let f = |name: &str| -> Vec<f32> {
            st.tensor(name).unwrap().data().chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
        };
        let i = |name: &str| -> Vec<i32> {
            st.tensor(name).unwrap().data().chunks_exact(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
        };
        PolicyBatch {
            pos: Batch::from_safetensors(bytes),
            cand: f("cand"),
            cand_mask: f("cand_mask"),
            cand_sys: i("cand_sys"),
            cand_value: f("cand_value"),
            chosen: i("chosen"),
            best: i("best"),
            n_cand: i("n_cand"),
        }
    }

    pub fn read(path: &std::path::Path) -> std::io::Result<PolicyBatch> {
        let raw = std::fs::read(path)?;
        let bytes = if path.extension().is_some_and(|e| e == "zst") { zstd::decode_all(&raw[..])? } else { raw };
        Ok(PolicyBatch::from_safetensors(&bytes))
    }
}
