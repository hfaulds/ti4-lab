//! Shards of encoded positions with their labels, as safetensors files
//! (format: engine-rs/learn/FORMAT.md).
use std::collections::HashMap;
use std::path::Path;

use safetensors::tensor::{Dtype, SafeTensors, TensorView};

use crate::learn::encode::{schema, Encoded, E_MAX, O_MAX, P_MAX, S_MAX, VERSION};

pub const SHARD_SIZE: usize = 4096;

/// What a position is labelled with. Per-seat arrays are rotated like the
/// player rows: index 0 is the seat the position is encoded for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Labels {
    pub game: i32,
    pub seat: i32,
    pub ply: i32,
    pub round: i32,
    pub final_vp: [f32; P_MAX],
    pub result: [f32; P_MAX],
    pub value_now: [f32; P_MAX],
    pub evaluate: f32,
}

/// Positions and labels, column by column.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Batch {
    pub n: usize,
    pub systems: Vec<f32>,
    pub system_mask: Vec<f32>,
    pub edges: Vec<i32>,
    pub edge_mask: Vec<f32>,
    pub players: Vec<f32>,
    pub objectives: Vec<f32>,
    pub objective_mask: Vec<f32>,
    pub global: Vec<f32>,
    pub game: Vec<i32>,
    pub seat: Vec<i32>,
    pub ply: Vec<i32>,
    pub round: Vec<i32>,
    pub final_vp: Vec<f32>,
    pub result: Vec<f32>,
    pub value_now: Vec<f32>,
    pub evaluate: Vec<f32>,
}

fn bytes_of<T>(v: &[T]) -> &[u8] {
    // f32 and i32 are plain data; safetensors is little-endian, as are the
    // targets this runs on (x86-64, aarch64).
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
}

fn f32s(bytes: &[u8]) -> Vec<f32> {
    bytes.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn i32s(bytes: &[u8]) -> Vec<i32> {
    bytes.chunks_exact(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

impl Batch {
    pub fn with_capacity(n: usize) -> Self {
        let s = schema();
        Batch {
            n: 0,
            systems: Vec::with_capacity(n * S_MAX * s.f_sys),
            system_mask: Vec::with_capacity(n * S_MAX),
            edges: Vec::with_capacity(n * E_MAX * 2),
            edge_mask: Vec::with_capacity(n * E_MAX),
            players: Vec::with_capacity(n * P_MAX * s.f_pl),
            objectives: Vec::with_capacity(n * O_MAX * s.f_obj),
            objective_mask: Vec::with_capacity(n * O_MAX),
            global: Vec::with_capacity(n * s.f_g),
            game: Vec::with_capacity(n),
            seat: Vec::with_capacity(n),
            ply: Vec::with_capacity(n),
            round: Vec::with_capacity(n),
            final_vp: Vec::with_capacity(n * P_MAX),
            result: Vec::with_capacity(n * P_MAX),
            value_now: Vec::with_capacity(n * P_MAX),
            evaluate: Vec::with_capacity(n),
        }
    }

    pub fn push(&mut self, e: &Encoded, l: &Labels) {
        self.systems.extend_from_slice(&e.systems);
        self.system_mask.extend_from_slice(&e.system_mask);
        self.edges.extend_from_slice(&e.edges);
        self.edge_mask.extend_from_slice(&e.edge_mask);
        self.players.extend_from_slice(&e.players);
        self.objectives.extend_from_slice(&e.objectives);
        self.objective_mask.extend_from_slice(&e.objective_mask);
        self.global.extend_from_slice(&e.global);
        self.game.push(l.game);
        self.seat.push(l.seat);
        self.ply.push(l.ply);
        self.round.push(l.round);
        self.final_vp.extend_from_slice(&l.final_vp);
        self.result.extend_from_slice(&l.result);
        self.value_now.extend_from_slice(&l.value_now);
        self.evaluate.push(l.evaluate);
        self.n += 1;
    }

    /// Appends positions `range` of `other`.
    pub fn extend_from(&mut self, other: &Batch, from: usize, to: usize) {
        let s = schema();
        fn take<T: Copy>(dst: &mut Vec<T>, src: &[T], per: usize, from: usize, to: usize) {
            dst.extend_from_slice(&src[from * per..to * per]);
        }
        take(&mut self.systems, &other.systems, S_MAX * s.f_sys, from, to);
        take(&mut self.system_mask, &other.system_mask, S_MAX, from, to);
        take(&mut self.edges, &other.edges, E_MAX * 2, from, to);
        take(&mut self.edge_mask, &other.edge_mask, E_MAX, from, to);
        take(&mut self.players, &other.players, P_MAX * s.f_pl, from, to);
        take(&mut self.objectives, &other.objectives, O_MAX * s.f_obj, from, to);
        take(&mut self.objective_mask, &other.objective_mask, O_MAX, from, to);
        take(&mut self.global, &other.global, s.f_g, from, to);
        take(&mut self.game, &other.game, 1, from, to);
        take(&mut self.seat, &other.seat, 1, from, to);
        take(&mut self.ply, &other.ply, 1, from, to);
        take(&mut self.round, &other.round, 1, from, to);
        take(&mut self.final_vp, &other.final_vp, P_MAX, from, to);
        take(&mut self.result, &other.result, P_MAX, from, to);
        take(&mut self.value_now, &other.value_now, P_MAX, from, to);
        take(&mut self.evaluate, &other.evaluate, 1, from, to);
        self.n += to - from;
    }

    /// The tensors of this batch, by name, borrowing its columns.
    pub fn views(&self) -> Vec<(&'static str, TensorView<'_>)> {
        let s = schema();
        let n = self.n;
        fn f(shape: Vec<usize>, v: &[f32]) -> TensorView<'_> {
            TensorView::new(Dtype::F32, shape, bytes_of(v)).unwrap()
        }
        fn i(shape: Vec<usize>, v: &[i32]) -> TensorView<'_> {
            TensorView::new(Dtype::I32, shape, bytes_of(v)).unwrap()
        }
        vec![
            ("systems", f(vec![n, S_MAX, s.f_sys], &self.systems)),
            ("system_mask", f(vec![n, S_MAX], &self.system_mask)),
            ("edges", i(vec![n, E_MAX, 2], &self.edges)),
            ("edge_mask", f(vec![n, E_MAX], &self.edge_mask)),
            ("players", f(vec![n, P_MAX, s.f_pl], &self.players)),
            ("objectives", f(vec![n, O_MAX, s.f_obj], &self.objectives)),
            ("objective_mask", f(vec![n, O_MAX], &self.objective_mask)),
            ("global", f(vec![n, s.f_g], &self.global)),
            ("game", i(vec![n], &self.game)),
            ("seat", i(vec![n], &self.seat)),
            ("ply", i(vec![n], &self.ply)),
            ("round", i(vec![n], &self.round)),
            ("final_vp", f(vec![n, P_MAX], &self.final_vp)),
            ("result", f(vec![n, P_MAX], &self.result)),
            ("value_now", f(vec![n, P_MAX], &self.value_now)),
            ("evaluate", f(vec![n], &self.evaluate)),
        ]
    }

    /// The safetensors metadata of a shard.
    pub fn metadata() -> HashMap<String, String> {
        let s = schema();
        [
            ("encoding_version".to_string(), VERSION.to_string()),
            ("F_sys".to_string(), s.f_sys.to_string()),
            ("F_pl".to_string(), s.f_pl.to_string()),
            ("F_obj".to_string(), s.f_obj.to_string()),
            ("F_g".to_string(), s.f_g.to_string()),
        ]
        .into_iter()
        .collect()
    }

    /// The safetensors bytes of this batch.
    pub fn to_safetensors(&self) -> Vec<u8> {
        safetensors::tensor::serialize(self.views(), Some(Batch::metadata())).expect("serialize shard")
    }

    /// Writes the shard: plain safetensors, or zstd-compressed safetensors
    /// when the path ends in `.zst`.
    pub fn write(&self, path: &Path) -> std::io::Result<u64> {
        write_bytes(path, &self.to_safetensors())
    }

    pub fn from_safetensors(bytes: &[u8]) -> Batch {
        let st = SafeTensors::deserialize(bytes).expect("a safetensors shard");
        let f = |name: &str| f32s(st.tensor(name).unwrap().data());
        let i = |name: &str| i32s(st.tensor(name).unwrap().data());
        let game = i("game");
        Batch {
            n: game.len(),
            systems: f("systems"),
            system_mask: f("system_mask"),
            edges: i("edges"),
            edge_mask: f("edge_mask"),
            players: f("players"),
            objectives: f("objectives"),
            objective_mask: f("objective_mask"),
            global: f("global"),
            game,
            seat: i("seat"),
            ply: i("ply"),
            round: i("round"),
            final_vp: f("final_vp"),
            result: f("result"),
            value_now: f("value_now"),
            evaluate: f("evaluate"),
        }
    }

    pub fn read(path: &Path) -> std::io::Result<Batch> {
        let raw = std::fs::read(path)?;
        let bytes = if path.extension().is_some_and(|e| e == "zst") { zstd::decode_all(&raw[..])? } else { raw };
        Ok(Batch::from_safetensors(&bytes))
    }
}

/// Writes safetensors bytes to `path` (zstd-compressed when it ends in
/// `.zst`) through a temporary file; returns the bytes written.
pub fn write_bytes(path: &Path, bytes: &[u8]) -> std::io::Result<u64> {
    let tmp = path.with_extension("tmp");
    let written = if path.extension().is_some_and(|e| e == "zst") {
        let compressed = zstd::bulk::compress(bytes, 3)?;
        std::fs::write(&tmp, &compressed)?;
        compressed.len() as u64
    } else {
        std::fs::write(&tmp, bytes)?;
        bytes.len() as u64
    };
    std::fs::rename(&tmp, path)?;
    Ok(written)
}
