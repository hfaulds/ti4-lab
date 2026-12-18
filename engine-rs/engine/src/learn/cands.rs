//! Candidate rows (engine-rs/learn/FORMAT.md, "Candidate shards"): for a
//! sample of a learned scorer seat's action choices, the position each
//! candidate leads to (one row per simulated end, so several for a tactical
//! action with combat samples), encoded for the deciding seat, with the
//! bot's blended score and its parts. They teach a network to tell one
//! decision's candidates apart, and to stand in for the blend with
//! `evaluate`.
//!
//! The recorder is thread-local, like the policy recorder (policy.rs). It
//! samples decisions with its own generator, never the game's, so recording
//! does not change the game.
use std::cell::RefCell;

use safetensors::tensor::{Dtype, TensorView};

use crate::learn::encode::{Encoded, P_MAX};
use crate::learn::shard::{Batch, Labels};
use crate::state::PlayerId;

/// Version of the candidate shard layout; bump when it changes.
pub const CANDS_VERSION: u32 = 1;
pub const CANDS_SHARD_SIZE: usize = 4096;

/// One simulated end of one candidate.
pub struct Row {
    pub encoded: Encoded,
    /// Candidate index in the decision (0 is Pass when Pass was a candidate).
    pub cand: i32,
    /// The network's result shares for every seat, rotated (index 0 = me).
    pub value: [f32; P_MAX],
    /// `evaluate(end, me, the bot's weights)`, raw scorer units.
    pub evaluate: f32,
    /// This end's blended score (the bot's `values`), in VP: score / weights.vp.
    pub score: f32,
}

/// One recorded action choice.
pub struct Decision {
    pub seat: PlayerId,
    pub round: i32,
    pub ply: i32,
    pub rows: Vec<Row>,
    /// Each candidate's score as the bot compared them (the mean over its
    /// ends, plus any follow-up terms), in VP.
    pub cand_scores: Vec<f32>,
    pub chosen: i32,
    pub best: i32,
}

#[derive(Default)]
struct Recorder {
    on: bool,
    p: f64,
    rng: u64,
    ply: i32,
    /// Extra decisions recorded at this ply so far (`record_extra`).
    extra: i32,
    decisions: Vec<Decision>,
}

thread_local! {
    static RECORDER: RefCell<Recorder> = RefCell::new(Recorder::default());
}

/// Starts recording this thread's decisions, each with probability `p`,
/// sampled by a generator seeded with `seed` (the game's seed).
pub fn start_recording(p: f64, seed: u64) {
    RECORDER.with(|r| {
        *r.borrow_mut() =
            Recorder { on: true, p, rng: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xC0FF_EE, ..Default::default() }
    });
}

pub fn take_recorded() -> Vec<Decision> {
    RECORDER.with(|r| std::mem::take(&mut *r.borrow_mut()).decisions)
}

/// The number of moves played so far (recorded with each decision).
pub fn note_ply(ply: usize) {
    RECORDER.with(|r| {
        let mut r = r.borrow_mut();
        if r.ply != ply as i32 {
            r.extra = 0;
        }
        r.ply = ply as i32;
    });
}

/// Whether to record the decision being made now: false when not
/// recording, else true with probability `p`. Call once per decision.
pub fn sample() -> bool {
    RECORDER.with(|r| {
        let mut r = r.borrow_mut();
        if !r.on {
            return false;
        }
        // splitmix64
        r.rng = r.rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = r.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        ((z >> 11) as f64 / (1u64 << 53) as f64) < r.p
    })
}

pub fn record(mut d: Decision) {
    RECORDER.with(|r| {
        let mut r = r.borrow_mut();
        d.ply = r.ply;
        r.decisions.push(d);
    });
}

/// Flag on the `ply` of an extra decision (`record_extra`).
pub const EXTRA_PLY: i32 = 1 << 20;

/// Records a decision made inside another at the same ply (the turn
/// search's fleets, scorer/turn.rs). Its `ply` is
/// `EXTRA_PLY | (n << 14) | ply` for the n-th such decision at this ply
/// (n < 64, ply < 16384), so that (game, ply, seat) still names one
/// decision (learn/cand_data.py `decision_keys`).
pub fn record_extra(mut d: Decision) {
    RECORDER.with(|r| {
        let mut r = r.borrow_mut();
        if r.extra >= 64 || r.ply >= 1 << 14 {
            return;
        }
        d.ply = EXTRA_PLY | (r.extra << 14) | r.ply;
        r.extra += 1;
        r.decisions.push(d);
    });
}

/// Candidate rows: the position tensors and labels of `Batch` (one row per
/// end; `value_now` holds the network's shares of the end and `evaluate`
/// its evaluate) plus the decision columns.
#[derive(Default)]
pub struct CandBatch {
    pub pos: Batch,
    pub cand: Vec<i32>,
    pub score: Vec<f32>,
    pub cand_score: Vec<f32>,
    pub chosen: Vec<i32>,
    pub best: Vec<i32>,
}

impl CandBatch {
    pub fn n(&self) -> usize {
        self.pos.n
    }

    /// Adds a decision's rows; `labels` carries the game's labels for the
    /// deciding seat (game, seat, ply, round, final_vp, result).
    pub fn push(&mut self, d: &Decision, labels: &Labels) {
        if self.pos.n == 0 && self.pos.systems.capacity() == 0 {
            self.pos = Batch::with_capacity(64);
        }
        for row in &d.rows {
            let l = Labels { value_now: row.value, evaluate: row.evaluate, ..labels.clone() };
            self.pos.push(&row.encoded, &l);
            self.cand.push(row.cand);
            self.score.push(row.score);
            self.cand_score.push(d.cand_scores.get(row.cand as usize).copied().unwrap_or(row.score));
            self.chosen.push((row.cand == d.chosen) as i32);
            self.best.push((row.cand == d.best) as i32);
        }
    }

    /// Moves rows `0..k` out into a new batch.
    pub fn split_front(&mut self, k: usize) -> CandBatch {
        let mut front = Batch::with_capacity(k);
        front.extend_from(&self.pos, 0, k);
        let mut rest = Batch::with_capacity(self.pos.n - k);
        rest.extend_from(&self.pos, k, self.pos.n);
        self.pos = rest;
        fn cut<T>(v: &mut Vec<T>, at: usize) -> Vec<T> {
            let tail = v.split_off(at);
            std::mem::replace(v, tail)
        }
        CandBatch {
            pos: front,
            cand: cut(&mut self.cand, k),
            score: cut(&mut self.score, k),
            cand_score: cut(&mut self.cand_score, k),
            chosen: cut(&mut self.chosen, k),
            best: cut(&mut self.best, k),
        }
    }

    pub fn append(&mut self, other: CandBatch) {
        if self.pos.n == 0 && self.pos.systems.capacity() == 0 {
            self.pos = Batch::with_capacity(other.pos.n);
        }
        self.pos.extend_from(&other.pos, 0, other.pos.n);
        self.cand.extend(other.cand);
        self.score.extend(other.score);
        self.cand_score.extend(other.cand_score);
        self.chosen.extend(other.chosen);
        self.best.extend(other.best);
    }

    pub fn to_safetensors(&self) -> Vec<u8> {
        let n = self.n();
        fn bytes<T>(v: &[T]) -> &[u8] {
            unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
        }
        let mut tensors: Vec<(&str, TensorView)> = self.pos.views();
        fn fv(n: usize, v: &[f32]) -> TensorView<'_> {
            TensorView::new(Dtype::F32, vec![n], bytes(v)).unwrap()
        }
        fn iv(n: usize, v: &[i32]) -> TensorView<'_> {
            TensorView::new(Dtype::I32, vec![n], bytes(v)).unwrap()
        }
        tensors.push(("cand", iv(n, &self.cand)));
        tensors.push(("score", fv(n, &self.score)));
        tensors.push(("cand_score", fv(n, &self.cand_score)));
        tensors.push(("chosen", iv(n, &self.chosen)));
        tensors.push(("best", iv(n, &self.best)));
        let mut metadata = Batch::metadata();
        metadata.insert("cands_version".into(), CANDS_VERSION.to_string());
        safetensors::tensor::serialize(tensors, Some(metadata)).expect("serialize candidate shard")
    }

    pub fn write(&self, path: &std::path::Path) -> std::io::Result<u64> {
        crate::learn::shard::write_bytes(path, &self.to_safetensors())
    }
}
