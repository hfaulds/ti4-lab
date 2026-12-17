//! The value network's forward pass (src/learn/net.rs) against PyTorch:
//! learn/models/dev.check.safetensors holds train.py's outputs for the first
//! rows of a shard (export_check.py). Skipped when the model or shard is
//! missing (they are not in git).
use std::path::{Path, PathBuf};

use safetensors::SafeTensors;
use ti4_engine::actions::GameAction;
use ti4_engine::arena::arena::{play_game, ArenaOptions, FactionPool, GameJob, MapPool};
use ti4_engine::learn::encode::encode;
use ti4_engine::learn::net::{Inputs, ValueNet, MODELS_DIR};
use ti4_engine::learn::shard::{Batch, Labels};
use ti4_engine::state::{GameState, PlayerId};

fn f32s(st: &SafeTensors, name: &str) -> Vec<f32> {
    st.tensor(name).unwrap().data().chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn model(name: &str) -> Option<ValueNet> {
    let path = PathBuf::from(format!("{MODELS_DIR}/{name}.safetensors"));
    if !path.exists() {
        eprintln!("skipped: no {}", path.display());
        return None;
    }
    Some(ValueNet::load(&path).unwrap())
}

/// The model is `$VALUE_MODEL`, default `dev`.
#[test]
fn matches_pytorch() {
    let name = std::env::var("VALUE_MODEL").unwrap_or_else(|_| "dev".into());
    let Some(net) = model(&name) else { return };
    let check_path = format!("{MODELS_DIR}/{name}.check.safetensors");
    let Ok(bytes) = std::fs::read(&check_path) else {
        eprintln!("skipped: no {check_path}");
        return;
    };
    let (_, meta) = SafeTensors::read_metadata(&bytes).unwrap();
    let st = SafeTensors::deserialize(&bytes).unwrap();
    let shard = meta.metadata().as_ref().unwrap()["shard"].clone();
    if !Path::new(&shard).exists() {
        eprintln!("skipped: no {shard}");
        return;
    }
    let value = f32s(&st, "value");
    let vp = f32s(&st, "vp");
    let score = st.tensor("score").is_ok().then(|| f32s(&st, "score"));
    assert_eq!(score.is_some(), net.has_move_head());
    let count = value.len() / 6;
    let batch = Batch::read(Path::new(&shard)).unwrap();
    let inputs: Vec<Inputs> = (0..count).map(|i| Inputs::of_batch(&batch, i)).collect();
    let mut worst = (0f32, 0f32, 0f32);
    // In batches of different sizes, and one by one.
    for chunk in [count, 37, 1] {
        let mut out = Vec::new();
        for c in inputs.chunks(chunk) {
            out.extend(net.evaluate_batch(c));
        }
        for (i, o) in out.iter().enumerate() {
            for k in 0..6 {
                worst.0 = worst.0.max((o.value[k] - value[i * 6 + k]).abs());
                worst.1 = worst.1.max((o.vp[k] - vp[i * 6 + k]).abs());
            }
            if let Some(score) = &score {
                worst.2 = worst.2.max((o.score - score[i]).abs());
            }
        }
    }
    println!("{count} rows: max abs diff value {:.2e}, vp {:.2e}, move score {:.2e}", worst.0, worst.1, worst.2);
    assert!(worst.0 <= 1e-4 && worst.1 <= 1e-4 && worst.2 <= 1e-4, "max abs diff {worst:?}");
}

/// Encoding a live state and evaluating it gives the same as evaluating the
/// shard row written from it.
#[test]
fn encode_then_net_matches_shard_rows() {
    let Some(net) = model("dev") else { return };
    let options = ArenaOptions { victory_points: 10, max_moves: 300, factions: FactionPool::All, maps: MapPool::Drafted };
    let job = GameJob { seed: 21, rotation: 0, lineup: vec!["scorer".to_string(); 6] };
    let mut states: Vec<(GameState, PlayerId)> = Vec::new();
    let mut observe = |state: &GameState, n: usize, _: PlayerId, _: &GameAction| {
        if n % 25 == 0 {
            for &p in &state.seating {
                states.push((state.clone(), p));
            }
        }
    };
    play_game(&job, &options, Some(&mut observe));
    let encoded: Vec<_> = states.iter().map(|(s, p)| encode(s, *p)).collect();
    let mut batch = Batch::with_capacity(encoded.len());
    for e in &encoded {
        batch.push(e, &Labels::default());
    }
    let batch = Batch::from_safetensors(&batch.to_safetensors());
    let live = net.evaluate_batch(&encoded.iter().map(Inputs::from).collect::<Vec<_>>());
    let rows = net.evaluate_batch(&(0..batch.n).map(|i| Inputs::of_batch(&batch, i)).collect::<Vec<_>>());
    let single: Vec<_> = encoded.iter().map(|e| net.evaluate(e)).collect();
    let mut worst = 0f32;
    for i in 0..live.len() {
        for k in 0..6 {
            worst = worst.max((live[i].value[k] - rows[i].value[k]).abs()).max((live[i].vp[k] - rows[i].vp[k]).abs());
            worst = worst.max((live[i].value[k] - single[i].value[k]).abs());
        }
        assert!((live[i].value.iter().sum::<f32>() - 1.0).abs() < 1e-5);
    }
    println!("{} positions: live vs shard row max abs diff {worst:.2e}", live.len());
    assert!(worst <= 1e-6);
}

/// The policy head (ValueNet::policy_logits) against PyTorch:
/// learn/models/<model>.policy-check.safetensors (export_check.py
/// --policy-shard) holds the logits for the first rows of a policy shard.
/// The model is `$POLICY_MODEL`, default `pol-020`; skipped when missing.
#[test]
fn policy_matches_pytorch() {
    use ti4_engine::learn::policy::{f_cand, PolicyBatch, C_MAX};
    let name = std::env::var("POLICY_MODEL").unwrap_or_else(|_| "pol-020".to_string());
    let Some(net) = model(&name) else { return };
    let check_path = format!("{MODELS_DIR}/{name}.policy-check.safetensors");
    let Ok(bytes) = std::fs::read(&check_path) else {
        eprintln!("skipped: no {check_path}");
        return;
    };
    let (_, meta) = SafeTensors::read_metadata(&bytes).unwrap();
    let st = SafeTensors::deserialize(&bytes).unwrap();
    let shard = meta.metadata().as_ref().unwrap()["shard"].clone();
    if !Path::new(&shard).exists() {
        eprintln!("skipped: no {shard}");
        return;
    }
    let logits = f32s(&st, "logits");
    let count = logits.len() / C_MAX;
    let batch = PolicyBatch::read(Path::new(&shard)).unwrap();
    let f = f_cand();
    let mut worst = 0f32;
    let mut compared = 0;
    for i in 0..count {
        let n = (0..C_MAX).filter(|&c| batch.cand_mask[i * C_MAX + c] > 0.0).count();
        let cands = &batch.cand[i * C_MAX * f..(i * C_MAX + n) * f];
        let systems = &batch.cand_sys[i * C_MAX..i * C_MAX + n];
        let out = net.policy_logits(Inputs::of_batch(&batch.pos, i), cands, systems);
        for c in 0..n {
            worst = worst.max((out[c] - logits[i * C_MAX + c]).abs());
            compared += 1;
        }
    }
    println!("{count} decisions, {compared} candidates: max abs diff {worst:.2e}");
    assert!(worst <= 1e-4, "max abs diff {worst}");
}
