//! The rules engine, one module per file of app/game/engine (see PORTING.md).
pub mod adjust;
pub mod agenda;
pub mod board;
pub mod combat;
pub mod control;
pub mod economy;
pub mod effects;
pub mod events;
pub mod helpers;
pub mod index;
pub mod leaders;
pub mod objectives;
pub mod odds;
pub mod payment;
pub mod phases;
pub mod reactions;
pub mod relics;
pub mod setup;
pub mod strategic;
pub mod tactical;
pub mod technology;
pub mod testing;
pub mod thunders_edge;
pub mod transactions;
pub mod units;

pub use index::apply_action;

/// A move the rules do not allow: `GameError` in types.ts, same message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameError(pub String);

impl GameError {
    pub fn new(message: impl Into<String>) -> Self {
        GameError(message.into())
    }
}

impl std::fmt::Display for GameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GameError {}

pub type Result<T> = std::result::Result<T, GameError>;
