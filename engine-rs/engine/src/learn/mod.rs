//! Self-play training data: the encoder (TRAINING.md, "Encoding"), the
//! shard writer (engine-rs/learn/FORMAT.md) and inference for the trained
//! value network (engine-rs/learn/ARCH.md).
pub mod cands;
pub mod encode;
pub mod net;
pub mod policy;
pub mod shard;
