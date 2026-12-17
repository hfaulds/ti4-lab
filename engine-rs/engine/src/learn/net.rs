//! Inference for the value network trained in engine-rs/learn (version 1):
//! the forward pass of engine-rs/learn/ARCH.md, in f32 with `matrixmultiply`
//! for the dense layers.
//!
//! A model is `learn/models/<name>.safetensors` (exported weights) plus the
//! `<name>.json` sidecar (`dims`, `schema_version`). Positions are batched:
//! every real system row of every position is stacked into one matrix, so a
//! batch costs a few large matrix products. Padding (masked-out systems,
//! edges and objectives) is dropped before any arithmetic.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use safetensors::tensor::{Dtype, SafeTensors};

use crate::learn::encode::{schema, Encoded, E_MAX, O_MAX, P_MAX, S_MAX, VERSION};
use crate::learn::shard::Batch;

/// Embedding width.
/// Default sizes, for sidecars that don't give `dims.d`, `rounds`, `h1`, `h2`.
const DEFAULT_D: usize = 64;
const SEATS: usize = 6;
const DEFAULT_ROUNDS: usize = 3;
const DEFAULT_H1: usize = 256;
const DEFAULT_H2: usize = 128;

/// Where train.py exports models, relative to this crate.
pub const MODELS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../learn/models");

/// The network's output for one position. Seats are relative to the encoded
/// seat `me` (index 0), clockwise, as in the encoding.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Output {
    /// Each seat's expected share of the result (softmax; sums to 1).
    pub value: [f32; SEATS],
    /// Each seat's predicted final VP divided by 10.
    pub vp: [f32; SEATS],
    /// The move-score head's score of this position for `me`, in VP
    /// (learn/ARCH.md, "Move score head"); 0 for a model without one.
    pub score: f32,
}

/// One position's input tensors, borrowed (layout as in `Encoded`).
#[derive(Clone, Copy)]
pub struct Inputs<'a> {
    pub systems: &'a [f32],
    pub system_mask: &'a [f32],
    pub edges: &'a [i32],
    pub edge_mask: &'a [f32],
    pub players: &'a [f32],
    pub objectives: &'a [f32],
    pub objective_mask: &'a [f32],
    pub global: &'a [f32],
}

impl<'a> From<&'a Encoded> for Inputs<'a> {
    fn from(e: &'a Encoded) -> Self {
        Inputs {
            systems: &e.systems,
            system_mask: &e.system_mask,
            edges: &e.edges,
            edge_mask: &e.edge_mask,
            players: &e.players,
            objectives: &e.objectives,
            objective_mask: &e.objective_mask,
            global: &e.global,
        }
    }
}

impl<'a> Inputs<'a> {
    /// Row `i` of a shard.
    pub fn of_batch(b: &'a Batch, i: usize) -> Self {
        let s = schema();
        let at = |v: &'a [f32], per: usize| &v[i * per..(i + 1) * per];
        Inputs {
            systems: at(&b.systems, S_MAX * s.f_sys),
            system_mask: at(&b.system_mask, S_MAX),
            edges: &b.edges[i * E_MAX * 2..(i + 1) * E_MAX * 2],
            edge_mask: at(&b.edge_mask, E_MAX),
            players: at(&b.players, P_MAX * s.f_pl),
            objectives: at(&b.objectives, O_MAX * s.f_obj),
            objective_mask: at(&b.objective_mask, O_MAX),
            global: at(&b.global, s.f_g),
        }
    }
}

/// A linear layer, PyTorch layout: `w` is `[out, inp]`, `y = x w^T + b`.
struct Linear {
    w: Vec<f32>,
    b: Vec<f32>,
    out: usize,
    inp: usize,
}

impl Linear {
    /// `y[r] = x[r] w^T + b` for `rows` rows; `x` has row stride `ldx`
    /// (≥ inp), `y` row stride `ldy` (≥ out). Overwrites `y`'s columns.
    fn apply(&self, rows: usize, x: &[f32], ldx: usize, y: &mut [f32], ldy: usize) {
        if rows == 0 {
            return;
        }
        assert!(x.len() >= (rows - 1) * ldx + self.inp && y.len() >= (rows - 1) * ldy + self.out);
        for r in 0..rows {
            y[r * ldy..r * ldy + self.out].copy_from_slice(&self.b);
        }
        // SAFETY: bounds asserted above; matrices don't alias.
        unsafe {
            matrixmultiply::sgemm(
                rows,
                self.inp,
                self.out,
                1.0,
                x.as_ptr(),
                ldx as isize,
                1,
                self.w.as_ptr(),
                1,
                self.inp as isize,
                1.0,
                y.as_mut_ptr(),
                ldy as isize,
                1,
            );
        }
    }
}

fn relu(v: &mut [f32]) {
    for x in v {
        if *x < 0.0 {
            *x = 0.0;
        }
    }
}

/// Per-column `(x - shift) * scale`.
struct Norm {
    shift: Vec<f32>,
    scale: Vec<f32>,
}

impl Norm {
    fn apply(&self, x: &[f32], out: &mut [f32]) {
        for ((o, &v), (&s, &k)) in out.iter_mut().zip(x).zip(self.shift.iter().zip(&self.scale)) {
            *o = (v - s) * k;
        }
    }
}

impl std::fmt::Debug for ValueNet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ValueNet({})", self.name)
    }
}

pub struct ValueNet {
    pub name: String,
    pub f_sys: usize,
    pub f_pl: usize,
    pub f_obj: usize,
    pub f_g: usize,
    /// Embedding width, message-passing rounds, trunk widths.
    d: usize,
    rounds: usize,
    h1: usize,
    h2: usize,
    norm_sys: Norm,
    norm_pl: Norm,
    norm_obj: Norm,
    norm_g: Norm,
    /// Non-zero entries of `own_proj [F_sys, 6]`: (column, seat, weight).
    own_proj: Vec<(usize, usize, f32)>,
    sys_embed: Linear,
    pl_embed: Linear,
    obj_embed: Linear,
    mp1: Vec<Linear>,
    mp2: Vec<Linear>,
    trunk1: Linear,
    trunk2: Linear,
    value_head: Linear,
    vp_head: Linear,
    policy: Option<PolicyHead>,
    /// The move-score head, `[H2 -> move_hidden -> 1]`, if the model has one.
    move_head: Option<(Linear, Linear)>,
}

fn path_of(name: &str) -> PathBuf {
    if name.ends_with(".safetensors") {
        PathBuf::from(name)
    } else {
        PathBuf::from(format!("{MODELS_DIR}/{name}.safetensors"))
    }
}

/// A model by name (`learn/models/<name>.safetensors`) or by a path ending
/// in `.safetensors`, loaded once per process.
pub fn value_net_named(name: &str) -> Arc<ValueNet> {
    static LOADED: OnceLock<Mutex<HashMap<String, Arc<ValueNet>>>> = OnceLock::new();
    let loaded = LOADED.get_or_init(Default::default);
    if let Some(n) = loaded.lock().unwrap().get(name) {
        return n.clone();
    }
    let net = Arc::new(ValueNet::load(&path_of(name)).unwrap_or_else(|e| panic!("Cannot load value net {name}: {e}")));
    loaded.lock().unwrap().insert(name.to_string(), net.clone());
    net
}

impl ValueNet {
    /// Loads `<path>` (.safetensors) and its `.json` sidecar, checking the
    /// dimensions against this build's encoder.
    pub fn load(path: &Path) -> Result<ValueNet, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let st = SafeTensors::deserialize(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        let side = path.with_extension("json");
        let meta: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&side).map_err(|e| format!("{}: {e}", side.display()))?,
        )
        .map_err(|e| format!("{}: {e}", side.display()))?;
        let dim = |k: &str| meta["dims"][k].as_u64().map(|v| v as usize).ok_or(format!("sidecar lacks dims.{k}"));
        let (f_sys, f_pl, f_obj, f_g) = (dim("f_sys")?, dim("f_pl")?, dim("f_obj")?, dim("f_g")?);
        if meta["schema_version"].as_u64() != Some(VERSION as u64) {
            return Err(format!("schema_version {} is not the encoder's {VERSION}", meta["schema_version"]));
        }
        let s = schema();
        if (f_sys, f_pl, f_obj, f_g) != (s.f_sys, s.f_pl, s.f_obj, s.f_g) {
            return Err(format!(
                "dims ({f_sys}, {f_pl}, {f_obj}, {f_g}) differ from the encoder's ({}, {}, {}, {})",
                s.f_sys, s.f_pl, s.f_obj, s.f_g
            ));
        }
        let tensor = |n: &str, shape: &[usize]| -> Result<Vec<f32>, String> {
            let t = st.tensor(n).map_err(|e| format!("tensor {n}: {e}"))?;
            if t.dtype() != Dtype::F32 || t.shape() != shape {
                return Err(format!("tensor {n}: {:?} {:?}, expected F32 {shape:?}", t.dtype(), t.shape()));
            }
            Ok(t.data().chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
        };
        let lin = |n: &str, out: usize, inp: usize| -> Result<Linear, String> {
            Ok(Linear { w: tensor(&format!("{n}.weight"), &[out, inp])?, b: tensor(&format!("{n}.bias"), &[out])?, out, inp })
        };
        let norm = |k: &str, f: usize| -> Result<Norm, String> {
            Ok(Norm { shift: tensor(&format!("norm_{k}_shift"), &[f])?, scale: tensor(&format!("norm_{k}_scale"), &[f])? })
        };
        let own = tensor("own_proj", &[f_sys, SEATS])?;
        let own_proj = (0..f_sys)
            .flat_map(|c| (0..SEATS).map(move |k| (c, k)))
            .filter(|&(c, k)| own[c * SEATS + k] != 0.0)
            .map(|(c, k)| (c, k, own[c * SEATS + k]))
            .collect();
        let size = |k: &str, default: usize| meta["dims"][k].as_u64().map_or(default, |v| v as usize);
        #[allow(non_snake_case)]
        let (D, ROUNDS, H1, H2) =
            (size("d", DEFAULT_D), size("rounds", DEFAULT_ROUNDS), size("h1", DEFAULT_H1), size("h2", DEFAULT_H2));
        let trunk_in = D + SEATS * D + SEATS * D + D + f_g;
        Ok(ValueNet {
            d: D,
            rounds: ROUNDS,
            h1: H1,
            h2: H2,
            name: path.file_stem().unwrap().to_string_lossy().trim_end_matches(".safetensors").to_string(),
            f_sys,
            f_pl,
            f_obj,
            f_g,
            norm_sys: norm("sys", f_sys)?,
            norm_pl: norm("pl", f_pl)?,
            norm_obj: norm("obj", f_obj)?,
            norm_g: norm("g", f_g)?,
            own_proj,
            sys_embed: lin("sys_embed", D, f_sys)?,
            pl_embed: lin("pl_embed", D, f_pl)?,
            obj_embed: lin("obj_embed", D, f_obj)?,
            mp1: (0..ROUNDS).map(|r| lin(&format!("mp.{r}.l1"), D, 2 * D)).collect::<Result<_, _>>()?,
            mp2: (0..ROUNDS).map(|r| lin(&format!("mp.{r}.l2"), D, D)).collect::<Result<_, _>>()?,
            trunk1: lin("trunk.l1", H1, trunk_in)?,
            trunk2: lin("trunk.l2", H2, H1)?,
            value_head: lin("value_head", SEATS, H2)?,
            vp_head: lin("vp_head", SEATS, H2)?,
            move_head: match meta["dims"]["move_hidden"].as_u64() {
                None => None,
                Some(m) => Some((lin("move.l1", m as usize, H2)?, lin("move.l2", 1, m as usize)?)),
            },
            policy: match meta["dims"]["f_cand"].as_u64() {
                None => None,
                Some(f_cand) => {
                    let f_cand = f_cand as usize;
                    if f_cand != crate::learn::policy::f_cand() {
                        return Err(format!(
                            "policy f_cand {f_cand} differs from policy.rs's {}",
                            crate::learn::policy::f_cand()
                        ));
                    }
                    let shape = |n: &str| st.tensor(n).map(|t| t.shape().to_vec()).map_err(|e| format!("tensor {n}: {e}"));
                    let p1 = shape("policy.l1.weight")?[0];
                    let p2 = shape("policy.l2.weight")?[0];
                    Some(PolicyHead {
                        f_cand,
                        norm: Norm {
                            shift: tensor("norm_cand_shift", &[f_cand])?,
                            scale: tensor("norm_cand_scale", &[f_cand])?,
                        },
                        l1: lin("policy.l1", p1, H2 + D + f_cand)?,
                        l2: lin("policy.l2", p2, p1)?,
                        l3: lin("policy.l3", 1, p2)?,
                    })
                }
            },
        })
    }

    pub fn evaluate(&self, e: &Encoded) -> Output {
        self.evaluate_batch(&[Inputs::from(e)])[0]
    }

    /// The forward pass of ARCH.md for every position.
    pub fn evaluate_batch(&self, xs: &[Inputs]) -> Vec<Output> {
        self.forward(xs).outputs
    }

    /// The forward pass, keeping the trunk's output and the system
    /// embeddings for the policy head.
    fn forward(&self, xs: &[Inputs]) -> Forward {
        #[allow(non_snake_case)]
        let (D, ROUNDS, H1, H2) = (self.d, self.rounds, self.h1, self.h2);
        let n = xs.len();
        if n == 0 {
            return Forward::default();
        }
        let (fs, fp, fo, fg) = (self.f_sys, self.f_pl, self.f_obj, self.f_g);
        let trunk_in = self.trunk1.inp;

        // Real system rows of every position, stacked: raw rows normalised,
        // ownership from the raw rows, and their mask weights.
        let mut first = Vec::with_capacity(n + 1); // first stacked row of each position
        let mut local: Vec<[i32; S_MAX]> = Vec::with_capacity(n); // system index -> stacked row, or -1
        let mut weight: Vec<f32> = Vec::new();
        let mut xs_norm: Vec<f32> = Vec::new();
        let mut own: Vec<[f32; SEATS]> = Vec::new();
        for x in xs {
            first.push(weight.len());
            let mut map = [-1i32; S_MAX];
            for (s, &m) in x.system_mask.iter().enumerate() {
                if m == 0.0 {
                    continue;
                }
                map[s] = weight.len() as i32;
                weight.push(m);
                let raw = &x.systems[s * fs..(s + 1) * fs];
                let at = xs_norm.len();
                xs_norm.resize(at + fs, 0.0);
                self.norm_sys.apply(raw, &mut xs_norm[at..]);
                let mut o = [0f32; SEATS];
                for &(c, k, w) in &self.own_proj {
                    o[k] += raw[c] * w;
                }
                for v in &mut o {
                    *v = v.min(1.0) * m;
                }
                own.push(o);
            }
            local.push(map);
        }
        first.push(weight.len());
        let rows = weight.len();

        // Adjacency (deduplicated, both directions, masked) as neighbour
        // lists over stacked rows, with each entry's weight m[i] * m[j].
        let mut nbr_start = vec![0usize; rows + 1];
        let mut nbrs: Vec<(u32, f32)> = Vec::new();
        let mut deg = vec![1f32; rows];
        {
            let mut lists: Vec<Vec<u32>> = vec![Vec::new(); rows];
            for (x, map) in xs.iter().zip(&local) {
                for e in 0..E_MAX {
                    if x.edge_mask[e] == 0.0 {
                        continue;
                    }
                    let (i, j) = (x.edges[2 * e] as usize, x.edges[2 * e + 1] as usize);
                    let (Some(&a), Some(&b)) = (map.get(i), map.get(j)) else { continue };
                    if a < 0 || b < 0 {
                        continue;
                    }
                    lists[a as usize].push(b as u32);
                    lists[b as usize].push(a as u32);
                }
            }
            for (i, list) in lists.iter_mut().enumerate() {
                list.sort_unstable();
                list.dedup();
                let mut d = 0f32;
                for &j in list.iter() {
                    let w = weight[i] * weight[j as usize];
                    d += w;
                    nbrs.push((j, w));
                }
                deg[i] = d.max(1.0);
                nbr_start[i + 1] = nbrs.len();
            }
        }

        // Embed and message passing.
        let mut h = vec![0f32; rows * D];
        self.sys_embed.apply(rows, &xs_norm, fs, &mut h, D);
        relu(&mut h);
        let mut cat = vec![0f32; rows * 2 * D];
        let mut u = vec![0f32; rows * D];
        let mut dh = vec![0f32; rows * D];
        for r in 0..ROUNDS {
            for i in 0..rows {
                let (left, right) = cat[i * 2 * D..(i + 1) * 2 * D].split_at_mut(D);
                left.copy_from_slice(&h[i * D..(i + 1) * D]);
                right.fill(0.0);
                for &(j, w) in &nbrs[nbr_start[i]..nbr_start[i + 1]] {
                    let hj = &h[j as usize * D..(j as usize + 1) * D];
                    for (o, &v) in right.iter_mut().zip(hj) {
                        *o += w * v;
                    }
                }
                let inv = deg[i];
                for o in right.iter_mut() {
                    *o /= inv;
                }
            }
            self.mp1[r].apply(rows, &cat, 2 * D, &mut u, D);
            relu(&mut u);
            self.mp2[r].apply(rows, &u, D, &mut dh, D);
            for (a, &b) in h.iter_mut().zip(&dh) {
                *a += b;
            }
        }

        // The trunk input z, one row per position.
        let mut z = vec![0f32; n * trunk_in];
        let own_at = D;
        let pl_at = D + SEATS * D;
        let obj_at = pl_at + SEATS * D;
        let g_at = obj_at + D;
        // Players: embed every row (padding rows included, as in PyTorch).
        let mut pl_norm = vec![0f32; n * SEATS * fp];
        for (b, x) in xs.iter().enumerate() {
            for k in 0..SEATS {
                let at = (b * SEATS + k) * fp;
                self.norm_pl.apply(&x.players[k * fp..(k + 1) * fp], &mut pl_norm[at..at + fp]);
            }
        }
        let mut p = vec![0f32; n * SEATS * D];
        self.pl_embed.apply(n * SEATS, &pl_norm, fp, &mut p, D);
        relu(&mut p);
        // Objectives: only masked-in rows contribute.
        let mut obj_rows: Vec<(usize, f32)> = Vec::new();
        let mut obj_norm: Vec<f32> = Vec::new();
        for (b, x) in xs.iter().enumerate() {
            for j in 0..O_MAX {
                let m = x.objective_mask[j];
                if m == 0.0 {
                    continue;
                }
                obj_rows.push((b, m));
                let at = obj_norm.len();
                obj_norm.resize(at + fo, 0.0);
                self.norm_obj.apply(&x.objectives[j * fo..(j + 1) * fo], &mut obj_norm[at..]);
            }
        }
        let mut o = vec![0f32; obj_rows.len() * D];
        self.obj_embed.apply(obj_rows.len(), &obj_norm, fo, &mut o, D);
        relu(&mut o);
        let mut om_sum = vec![0f32; n];
        for (r, &(b, m)) in obj_rows.iter().enumerate() {
            om_sum[b] += m;
            let zb = &mut z[b * trunk_in + obj_at..b * trunk_in + obj_at + D];
            for (a, &v) in zb.iter_mut().zip(&o[r * D..(r + 1) * D]) {
                *a += m * v;
            }
        }
        for (b, x) in xs.iter().enumerate() {
            let zb = &mut z[b * trunk_in..(b + 1) * trunk_in];
            let (r0, r1) = (first[b], first[b + 1]);
            // sys_mean
            let msum: f32 = weight[r0..r1].iter().sum();
            for i in r0..r1 {
                let w = weight[i];
                for (a, &v) in zb[..D].iter_mut().zip(&h[i * D..(i + 1) * D]) {
                    *a += w * v;
                }
            }
            let msum = msum.max(1.0);
            for a in &mut zb[..D] {
                *a /= msum;
            }
            // own_pool
            for k in 0..SEATS {
                let seg = &mut zb[own_at + k * D..own_at + (k + 1) * D];
                let mut wsum = 0f32;
                for i in r0..r1 {
                    let w = own[i][k];
                    if w == 0.0 {
                        continue;
                    }
                    wsum += w;
                    for (a, &v) in seg.iter_mut().zip(&h[i * D..(i + 1) * D]) {
                        *a += w * v;
                    }
                }
                let wsum = wsum.max(1.0);
                for a in seg.iter_mut() {
                    *a /= wsum;
                }
            }
            zb[pl_at..obj_at].copy_from_slice(&p[b * SEATS * D..(b + 1) * SEATS * D]);
            let osum = om_sum[b].max(1.0);
            for a in &mut zb[obj_at..g_at] {
                *a /= osum;
            }
            self.norm_g.apply(&x.global[..fg], &mut zb[g_at..g_at + fg]);
        }

        // Trunk and heads.
        let mut t1 = vec![0f32; n * H1];
        self.trunk1.apply(n, &z, trunk_in, &mut t1, H1);
        relu(&mut t1);
        let mut t2 = vec![0f32; n * H2];
        self.trunk2.apply(n, &t1, H1, &mut t2, H2);
        relu(&mut t2);
        let mut lv = vec![0f32; n * SEATS];
        self.value_head.apply(n, &t2, H2, &mut lv, SEATS);
        let mut vp = vec![0f32; n * SEATS];
        self.vp_head.apply(n, &t2, H2, &mut vp, SEATS);
        let mut score = vec![0f32; n];
        if let Some((l1, l2)) = &self.move_head {
            let mut a = vec![0f32; n * l1.out];
            l1.apply(n, &t2, H2, &mut a, l1.out);
            relu(&mut a);
            l2.apply(n, &a, l1.out, &mut score, 1);
        }
        let outputs = (0..n)
            .map(|b| {
                let l = &lv[b * SEATS..(b + 1) * SEATS];
                let top = l.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                let mut value = [0f32; SEATS];
                let mut sum = 0f32;
                for k in 0..SEATS {
                    value[k] = (l[k] - top).exp();
                    sum += value[k];
                }
                for v in &mut value {
                    *v /= sum;
                }
                let mut out = Output { value, vp: [0.0; SEATS], score: score[b] };
                out.vp.copy_from_slice(&vp[b * SEATS..(b + 1) * SEATS]);
                out
            })
            .collect();
        Forward { outputs, trunk: t2, h, local }
    }

    /// Whether the model has a move-score head (learn/ARCH.md, "Move score head").
    pub fn has_move_head(&self) -> bool {
        self.move_head.is_some()
    }

    /// Whether the model has a policy head (learn/ARCH.md, "Policy head").
    pub fn has_policy(&self) -> bool {
        self.policy.is_some()
    }

    /// The policy head's logits for one position's candidates: `cands` is
    /// `[C, F_cand]` row-major (raw features, policy.rs), `systems` each
    /// candidate's target row in the encoding (-1 for none).
    pub fn policy_logits(&self, x: Inputs, cands: &[f32], systems: &[i32]) -> Vec<f32> {
        let p = self.policy.as_ref().expect("a model with a policy head");
        let c = systems.len();
        assert_eq!(cands.len(), c * p.f_cand);
        if c == 0 {
            return Vec::new();
        }
        let fw = self.forward(&[x]);
        #[allow(non_snake_case)]
        let (D, H2) = (self.d, self.h2);
        let width = H2 + D + p.f_cand;
        let mut inp = vec![0f32; c * width];
        for (i, &sys) in systems.iter().enumerate() {
            let row = &mut inp[i * width..(i + 1) * width];
            row[..H2].copy_from_slice(&fw.trunk[..H2]);
            if sys >= 0 && (sys as usize) < S_MAX {
                let r = fw.local[0][sys as usize];
                if r >= 0 {
                    row[H2..H2 + D].copy_from_slice(&fw.h[r as usize * D..(r as usize + 1) * D]);
                }
            }
            p.norm.apply(&cands[i * p.f_cand..(i + 1) * p.f_cand], &mut row[H2 + D..]);
        }
        let mut a = vec![0f32; c * p.l1.out];
        p.l1.apply(c, &inp, width, &mut a, p.l1.out);
        relu(&mut a);
        let mut b = vec![0f32; c * p.l2.out];
        p.l2.apply(c, &a, p.l1.out, &mut b, p.l2.out);
        relu(&mut b);
        let mut out = vec![0f32; c];
        p.l3.apply(c, &b, p.l2.out, &mut out, 1);
        out
    }
}

#[derive(Default)]
struct Forward {
    outputs: Vec<Output>,
    /// `[n, 128]`: the trunk's output.
    trunk: Vec<f32>,
    /// `[rows, 64]`: the final system embeddings of every real system row.
    h: Vec<f32>,
    /// Per position: system index -> row of `h`, or -1.
    local: Vec<[i32; S_MAX]>,
}

/// The policy head: an MLP over [trunk output, target system's embedding,
/// normalised candidate features] giving one logit per candidate.
struct PolicyHead {
    f_cand: usize,
    norm: Norm,
    l1: Linear,
    l2: Linear,
    l3: Linear,
}
