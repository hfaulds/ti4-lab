//! A Rust port of the Twilight Imperium 4 rules engine in app/game/engine.
//! The TypeScript engine is the reference: engine-rs/scripts/recordTraces.ts
//! records games, and the parity tests replay them here state for state.
pub mod actions;
pub mod canon;
pub mod data;
pub mod engine;
pub mod rng;
pub mod state;
pub mod util;
pub mod arena;
pub mod bots;
pub mod learn;
