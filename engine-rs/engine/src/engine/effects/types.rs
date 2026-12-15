//! Port of app/game/engine/effects/types.ts and the merging in effects/index.ts.
use indexmap::IndexMap;

use crate::engine::Result;
use crate::state::{EffectTargets, GameState, WindowContext, WindowId};

pub type PlayerId = i32;
pub type Usable = Box<dyn Fn(&GameState, PlayerId, &WindowContext) -> bool + Send + Sync>;
pub type Play = Box<dyn Fn(&mut GameState, PlayerId, &EffectTargets, &WindowContext) -> Result<()> + Send + Sync>;
pub type Bot = Box<dyn Fn(&GameState, PlayerId, &WindowContext) -> Option<EffectTargets> + Send + Sync>;

/// The rules for one action card, faction ability, technology, unit ability,
/// law or promissory note that a player chooses to use. Fields as in the
/// TypeScript `Effect`; `targets` are `keyof EffectTargets`, by their JSON names.
#[derive(Default)]
pub struct Effect {
    pub windows: Option<Vec<WindowId>>,
    pub action: bool,
    pub targets: Option<Vec<&'static str>>,
    pub usable: Option<Usable>,
    pub play: Option<Play>,
    pub keep: bool,
    pub bot: Option<Bot>,
    /// Carries the effect out once nobody has cancelled it.
    pub resolve: Option<Play>,
}

/// Effects by id, in the TypeScript tables' insertion order.
pub type EffectTable = IndexMap<&'static str, Effect>;

/// One module's effects, as `EffectArea`.
#[derive(Default)]
pub struct EffectArea {
    pub action_cards: EffectTable,
    pub abilities: EffectTable,
    pub notes: EffectTable,
    pub leaders: EffectTable,
    pub relics: EffectTable,
    pub explorations: EffectTable,
    pub planets: EffectTable,
}

// --- Builders ------------------------------------------------------------------
// Box a closure as an effect field, so the tables read like the TypeScript:
// `usable: usable(|state, id, context| ...)`.

/// `usable`. TypeScript `usable` functions that throw count as false
/// (`isUsable` catches): return false where the TypeScript would throw.
pub fn usable(f: impl Fn(&GameState, PlayerId, &WindowContext) -> bool + Send + Sync + 'static) -> Option<Usable> {
    Some(Box::new(f))
}

/// `play` or `resolve`.
pub fn play(
    f: impl Fn(&mut GameState, PlayerId, &EffectTargets, &WindowContext) -> Result<()> + Send + Sync + 'static,
) -> Option<Play> {
    Some(Box::new(f))
}

/// `bot`.
pub fn bot(
    f: impl Fn(&GameState, PlayerId, &WindowContext) -> Option<EffectTargets> + Send + Sync + 'static,
) -> Option<Bot> {
    Some(Box::new(f))
}

/// `usable` written with `?`: an error counts as false, as `isUsable`
/// treats a `usable` that throws.
pub fn try_usable(
    f: impl Fn(&GameState, PlayerId, &WindowContext) -> Result<bool> + Send + Sync + 'static,
) -> Option<Usable> {
    Some(Box::new(move |state, id, context| f(state, id, context).unwrap_or(false)))
}
