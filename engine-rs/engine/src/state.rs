//! The game state, mirroring `GameState` in app/game/types.ts (and the map
//! types from app/types.ts) so that any state the TypeScript engine writes as
//! JSON reads into these types and writes back as the same JSON.
//!
//! Map types follow JavaScript's object iteration order, which the engine's
//! behaviour depends on:
//! - Records keyed by numbers (player ids, system keys) iterate in ascending
//!   numeric order in JS, so they are `BTreeMap<i32, _>`.
//! - Records keyed by strings (planet names, unit types, card ids) iterate in
//!   insertion order in JS, so they are `IndexMap<_, _>`; deserializing keeps
//!   the JSON's order, which is the TypeScript insertion order. Code removing
//!   keys from an `IndexMap` must use `shift_remove` (never `swap_remove`) to
//!   keep that order.

use std::collections::BTreeMap;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::actions::StrategicPayload;

pub type PlayerId = i32;
pub type SystemKey = i32;
pub type SystemId = String;

// ---------------------------------------------------------------------------
// app/types.ts
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Wormhole {
    Alpha,
    Beta,
    Delta,
    Gamma,
    Epsilon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FactionId {
    Sardakk,
    Arborec,
    Barony,
    Saar,
    Muaat,
    Hacan,
    Sol,
    Creuss,
    L1z1x,
    Mentak,
    Naalu,
    Nekro,
    Jolnar,
    Winnu,
    Xxcha,
    Yin,
    Yssaril,
    Argent,
    Empyrean,
    Mahact,
    Naazrokha,
    Nomad,
    Titans,
    Vulraith,
    Keleres,
    Bastion,
    Crimson,
    Ralnel,
    Dws,
    Firmament,
    Axis,
    Bentor,
    Celdauri,
    Cheiran,
    Cymiae,
    Dihmohn,
    Edyn,
    Florzen,
    Freesystems,
    Ghemina,
    Ghoti,
    Gledge,
    Ilyxum,
    Khrask,
    Kjalengard,
    Kollecc,
    Kolume,
    Kortali,
    Kyro,
    Lanefir,
    Lizho,
    Mirveda,
    Mortheus,
    Myko,
    Nivyn,
    Nokar,
    Olradin,
    Rhodun,
    Rohdina,
    Tnelis,
    Vaden,
    Vaylerian,
    Veldyr,
    Zelian,
    Drahn,
    RedKing,
    YellowKing,
    BlueKing,
    OrangeKing,
    PurpleKing,
    PinkKing,
    BlackKing,
    GreenKing,
}

/// Map coordinates. The TS type has only `x` and `y`, but the map data also
/// carries a cube `z` on some tiles, which is kept for the round trip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TilePosition {
    pub x: i32,
    pub y: i32,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub z: Option<i32>,
}

/// A map space: `Tile` in app/types.ts, tagged by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Tile {
    #[serde(rename = "SYSTEM", rename_all = "camelCase")]
    System {
        idx: i32,
        position: TilePosition,
        system_id: SystemId,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        rotation: Option<i32>,
    },
    #[serde(rename = "HOME", rename_all = "camelCase")]
    Home {
        idx: i32,
        position: TilePosition,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        seat: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        player_id: Option<PlayerId>,
    },
    #[serde(rename = "OPEN")]
    Open { idx: i32, position: TilePosition },
    #[serde(rename = "CLOSED")]
    Closed { idx: i32, position: TilePosition },
}

pub type TiMap = Vec<Tile>;

// ---------------------------------------------------------------------------
// app/game/data/types.ts
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Expansion {
    Pok,
    Codex1,
    Codex2,
    Codex3,
    Codex4,
    Te,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnitType {
    Carrier,
    Cruiser,
    Destroyer,
    Dreadnought,
    Fighter,
    Flagship,
    Infantry,
    Mech,
    Pds,
    Spacedock,
    Warsun,
}

/// `Partial<Record<UnitType, number>>`, in insertion order.
pub type UnitCounts = IndexMap<UnitType, i32>;

// ---------------------------------------------------------------------------
// app/game/types.ts
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameOptions {
    pub expansions: Vec<Expansion>,
    pub victory_points: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnitStack {
    pub count: i32,
    pub damaged: i32,
    /// Thunder's Edge: units with a galvanize token, which roll 1 more die.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub galvanized: Option<i32>,
}

/// One player's units in a single space area or on a single planet.
pub type UnitGroup = IndexMap<UnitType, UnitStack>;
/// Units in one location, keyed by owning player.
pub type Forces = BTreeMap<PlayerId, UnitGroup>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemState {
    /// Index into `map` for tiles on the board; 1000+ for off-board systems.
    pub key: SystemKey,
    pub system_id: SystemId,
    pub on_board: bool,
    pub planets: Vec<String>,
    pub space: Forces,
    pub command_tokens: Vec<PlayerId>,
    pub frontier: bool,
    /// Wormholes added during play (gamma tokens, ion storm, Creuss tokens).
    pub added_wormholes: Vec<Wormhole>,
    /// Wormholes printed on the tile that are not yet in effect (nexus).
    pub inactive_wormholes: Vec<Wormhole>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub home_of: Option<PlayerId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanetState {
    pub name: String,
    pub system: SystemKey,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub controller: Option<PlayerId>,
    pub exhausted: bool,
    pub units: Forces,
    pub attachments: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub legendary_exhausted: Option<bool>,
    /// Titans sleeper token.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sleeper: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandPools {
    pub tactic: i32,
    pub fleet: i32,
    pub strategy: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LeaderType {
    Agent,
    Commander,
    Hero,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LeaderStatus {
    Locked,
    Ready,
    Exhausted,
    Purged,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaderState {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: LeaderType,
    pub status: LeaderStatus,
    /// Trade goods waiting on the card (Artuno the Betrayer).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub trade_goods: Option<i32>,
}

/// A unit the Vuil'raith hold on their faction sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapturedUnit {
    pub owner: PlayerId,
    #[serde(rename = "type")]
    pub unit: UnitType,
    pub count: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PromissoryNote {
    /// Card id from the data set.
    pub id: String,
    /// Player the note belongs to; it returns to them when resolved.
    pub owner: PlayerId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeldStrategyCard {
    pub id: String,
    pub exhausted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Breakthrough {
    pub id: String,
    pub unlocked: bool,
    pub exhausted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerState {
    pub id: PlayerId,
    pub name: String,
    pub faction: FactionId,
    /// Council Keleres: the faction whose home system they are using.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub faction_variant: Option<FactionId>,
    pub color: String,
    pub seat: i32,
    pub home: SystemKey,
    pub commodities: i32,
    pub commodity_limit: i32,
    pub trade_goods: i32,
    pub pools: CommandPools,
    pub technologies: Vec<String>,
    pub exhausted_technologies: Vec<String>,
    pub action_cards: Vec<String>,
    pub secret_objectives: Vec<String>,
    pub scored_secrets: Vec<String>,
    pub promissory_notes: Vec<PromissoryNote>,
    pub promissory_notes_in_play: Vec<PromissoryNote>,
    pub strategy_cards: Vec<HeldStrategyCard>,
    pub leaders: Vec<LeaderState>,
    pub relics: Vec<String>,
    pub exhausted_relics: Vec<String>,
    pub relic_fragments: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub breakthrough: Option<Breakthrough>,
    pub passed: bool,
    /// Events this turn that action-phase secret objectives ask for, such as
    /// "dtgs" after destroying a war sun. Cleared when the turn ends.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub achievements: Option<Vec<String>>,
    /// Infantry waiting on the Infantry II card to return at the next turn.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reviving_infantry: Option<i32>,
    /// Abilities used this round or this combat that are limited in use.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub used: Option<Vec<String>>,
    /// Political Stability: keeps strategy cards through the next strategy phase.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub keeps_strategy_cards: Option<bool>,
    /// Exploration cards kept faceup in the play area (Enigmatic Device).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub exploration_cards: Option<Vec<String>>,
    /// Units the Vuil'raith have captured.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub captured: Option<Vec<CapturedUnit>>,
    /// Mahact Edict: other players' command tokens in this player's fleet pool.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub edict_tokens: Option<Vec<PlayerId>>,
    /// Crimson Legionnaire II units waiting to return at the start of the next turn.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reviving_legionnaires: Option<i32>,
    /// The Silver Flame failed: this player can no longer score public objectives.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub no_public_objectives: Option<bool>,
    /// Victory points from sources other than objectives.
    pub bonus_victory_points: i32,
    pub eliminated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Setup,
    Strategy,
    Action,
    Status,
    Agenda,
    Finished,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Deck {
    pub draw: Vec<String>,
    pub discard: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicObjective {
    pub id: String,
    pub revealed: bool,
    pub scored_by: Vec<PlayerId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Law {
    pub id: String,
    /// Elected player, planet or other outcome, as voted.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub owner: Option<PlayerId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Payment {
    pub planets: Vec<String>,
    pub trade_goods: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HitSource {
    SpaceCannonOffense,
    AntiFighterBarrage,
    SpaceCombat,
    Bombardment,
    SpaceCannonDefense,
    GroundCombat,
    /// Ships the player must choose and destroy; SUSTAIN DAMAGE does not help.
    DestroyShips,
    /// As above, but only non-fighter ships (Assault Cannon).
    DestroyNonFighterShips,
    /// Anti-fighter barrage hits that Waylay lets land on any ship.
    BarrageAllShips,
}

/// Moments in the game when players may play cards or use abilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WindowId {
    // Action phase
    TurnStart,
    AfterActivate,
    AfterMove,
    BeforeSpaceCannonHits,
    CombatStart,
    RoundStart,
    AfterRolls,
    BeforeCombatHits,
    AfterSustain,
    AfterShipDestroyed,
    AfterUnitDestroyed,
    RoundEnd,
    AfterRetreat,
    AfterCombat,
    InvasionStart,
    AfterCommit,
    GroundCombatStart,
    AfterGainControl,
    AfterProduce,
    AfterPlaceDock,
    AfterTacticalAction,
    AfterAction,
    AfterGainTradeGoods,
    AfterReplenish,
    AfterStrategicAction,
    AfterResearch,
    ActionCardPlayed,
    TurnEnd,
    AfterExplore,
    BeforeAfb,
    AnnounceRetreats,
    BeforeStrategicAction,
    ProductionStart,
    BeforeHits,
    UnitDestroyedInCombat,
    AfterAgentExhausted,
    AfterActionCardDiscarded,
    BeforeMove,
    AfterSustainAny,
    CombatEnd,
    AfterPillage,
    // Strategy phase
    StrategyStart,
    AfterPickStrategyCard,
    StrategyEnd,
    // Status phase
    StatusStart,
    ReturnStrategyCards,
    GainStatusTokens,
    StatusEnd,
    // Agenda phase
    AgendaStart,
    AgendaRevealed,
    AfterAgendaRevealed,
    AfterSpeakerVotes,
    AfterVote,
    BeforeVote,
    WhenElected,
    WhenOutcomeResolved,
    AfterOutcomeResolved,
    PublicObjectiveRevealed,
}

/// What a window is about. Which fields are set depends on the window.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowContext {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub system: Option<SystemKey>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planet: Option<String>,
    /// The other player involved: the opponent, the active player, the player who played a card.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub player: Option<PlayerId>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub unit: Option<UnitType>,
    /// Action card, agenda, strategy card kind or technology the window is about.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub card: Option<String>,
    /// Prompt (hits to cancel) or pending effect (card to cancel) it refers to.
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none", default)]
    pub reference: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub amount: Option<i32>,
    /// Units involved, such as the structures lost with a planet.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub units: Option<UnitCounts>,
    /// Set when a promissory note is played: the player it belongs to.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub note_owner: Option<PlayerId>,
    /// Cards involved, such as the exploration cards drawn with Distant Suns.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub cards: Option<Vec<String>>,
    /// Everyone involved, such as both sides of a combat.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub players: Option<Vec<PlayerId>>,
}

/// Something a player can use: an action card in hand, an ability, a note.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Reaction {
    ActionCard { id: String },
    /// Faction abilities, technologies, unit abilities and laws the player owns.
    Ability { id: String },
    PromissoryNote { id: String, owner: PlayerId },
    /// Agents, commanders and heroes, by leader id.
    Leader { id: String },
    Relic { id: String },
    /// Exploration cards in the play area, and relic fragments.
    Exploration { id: String },
    /// Legendary planet abilities, by planet name.
    Planet { id: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProductionTarget {
    #[serde(rename = "type")]
    pub unit: UnitType,
    pub count: i32,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransferOrigin {
    pub system: SystemKey,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transfer {
    pub from: TransferOrigin,
    pub to: String,
    pub unit: UnitType,
    pub count: i32,
}

/// Choices made when playing a card or using an ability.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectTargets {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub player: Option<PlayerId>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planet: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planets: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub system: Option<SystemKey>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub unit: Option<UnitType>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub units: Option<UnitCounts>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub technology: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub card: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub cards: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub amount: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub payment: Option<Payment>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub production: Option<Vec<ProductionTarget>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub pools: Option<CommandPools>,
    /// Units moved from one place to a planet (Transit Diodes, Bioplasmosis).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub transfers: Option<Vec<Transfer>>,
    /// A named choice, such as "tradeGood" or "commodity" for Pillage.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub choice: Option<String>,
    /// Relic fragments to purge.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub fragments: Option<Vec<String>>,
    /// Systems chosen together, such as the 2 Riftwalker Meian swaps.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub systems: Option<Vec<SystemKey>>,
    /// Turns down an optional effect that was offered as a prompt.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub decline: Option<bool>,
}

/// A card or ability that has been played and resolves once nobody cancels it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingEffect {
    pub id: i32,
    pub player: PlayerId,
    pub reaction: Reaction,
    pub targets: EffectTargets,
    pub context: WindowContext,
    /// Prompt group (players deciding whether to cancel it) to wait for.
    pub group: i32,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub cancelled: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DiscardReason {
    Scheming,
}

/// A decision a player owes: the common fields plus the kind-specific ones.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prompt {
    pub id: i32,
    pub player: PlayerId,
    pub group: i32,
    #[serde(flatten)]
    pub body: PromptBody,
}

/// The kind-specific part of a `Prompt` (`NewPrompt` without the player).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PromptBody {
    ChooseSecret {
        options: Vec<String>,
    },
    ChooseStartingTech {
        options: Vec<String>,
        count: i32,
    },
    PlaceStartingUnits {
        /// Home planets the units can go on.
        planets: Vec<String>,
        /// Ground forces and structures still to be placed.
        units: UnitCounts,
        /// Where the faction sheet puts them, offered as a starting point.
        suggested: IndexMap<String, UnitCounts>,
    },
    Secondary {
        card: String,
        from: PlayerId,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        free: Option<bool>,
    },
    PoliticsAgenda {
        cards: Vec<String>,
    },
    SpaceCannon {
        system: SystemKey,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        planet: Option<String>,
        target: PlayerId,
    },
    #[serde(rename_all = "camelCase")]
    AssignHits {
        hits: i32,
        source: HitSource,
        system: SystemKey,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        planet: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        from: Option<PlayerId>,
        /// Hits that must go to non-fighter ships if able (Graviton Laser System, L1Z1X flagship).
        #[serde(skip_serializing_if = "Option::is_none", default)]
        non_fighter: Option<i32>,
    },
    AnnounceRetreat {
        system: SystemKey,
        options: Vec<SystemKey>,
        /// Rout: the player must retreat if able.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        required: Option<bool>,
    },
    ScoreObjectives {},
    Redistribute {
        gained: i32,
    },
    /// Discards over the hand limit, or the Yssaril's one after Scheming's extra draw.
    DiscardActionCards {
        count: i32,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        reason: Option<DiscardReason>,
    },
    ReturnSecret {},
    Vote {},
    BreakTie {
        outcomes: Vec<String>,
    },
    /// Research technologies for free, as an agenda or rider allows.
    Research {
        count: i32,
    },
    Window {
        window: WindowId,
        context: WindowContext,
        options: Vec<Reaction>,
        /// Abilities and notes already used in this window; each is used once.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        used: Option<Vec<String>>,
    },
    /// A card or ability that resolves now and needs the player's choices,
    /// such as an exploration card. `optional` ones may be turned down.
    Effect {
        reaction: Reaction,
        context: WindowContext,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        optional: Option<bool>,
    },
    /// A card or ability the table resolves by hand before play continues.
    Resolve {
        title: String,
        text: String,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        card: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatRoll {
    pub player: PlayerId,
    pub unit: UnitType,
    pub target: i32,
    pub dice: Vec<i32>,
    pub hits: i32,
    /// Added to each die before comparing it with the target.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub modifier: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CombatStage {
    /// Start-of-combat abilities (Assault Cannon, Ambush).
    Start,
    /// Anti-fighter barrage, or the start of the invasion combat on the ground.
    Afb,
    /// Start of a combat round (Morale Boost).
    RoundStart,
    Announce,
    Roll,
    /// Dice are counted once rerolls are done.
    Hits,
    Assign,
    /// End of a combat round (Devotion, Harrow).
    RoundEnd,
    Retreat,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Retreat {
    pub player: PlayerId,
    pub to: SystemKey,
}

/// `SpaceCombat` = `CombatEffects & {...}`. The `CombatEffects` fields are
/// written out inline rather than flattened: serde's flatten cannot read
/// number-keyed maps such as `roundModifiers`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceCombat {
    pub attacker: PlayerId,
    pub defender: PlayerId,
    pub round: i32,
    pub stage: CombatStage,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub retreat: Option<Retreat>,
    // CombatEffects
    /// Added to every combat roll of a player this round (Morale Boost).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub round_modifiers: Option<BTreeMap<PlayerId, i32>>,
    /// Added to every combat roll of a player for the whole combat.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub modifiers: Option<BTreeMap<PlayerId, i32>>,
    /// Card and ability flags in force, as "<id>:<player>".
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub flags: Option<Vec<String>>,
    /// Dice rolled this round, kept so they can be rerolled before hits count.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub rolls: Option<Vec<CombatRoll>>,
    /// Unit types destroyed in the combat (Salvage Operations).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub destroyed: Option<Vec<UnitType>>,
    /// Damaged units each player had at the start of the round (Duranium Armor).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub damaged_at_start: Option<BTreeMap<PlayerId, Vec<UnitType>>>,
}

/// `GroundCombat` = `CombatEffects & {...}`, inlined as in `SpaceCombat`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroundCombat {
    pub planet: String,
    pub attacker: PlayerId,
    pub defender: PlayerId,
    pub round: i32,
    pub stage: CombatStage,
    // CombatEffects
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub round_modifiers: Option<BTreeMap<PlayerId, i32>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub modifiers: Option<BTreeMap<PlayerId, i32>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub flags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub rolls: Option<Vec<CombatRoll>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub destroyed: Option<Vec<UnitType>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub damaged_at_start: Option<BTreeMap<PlayerId, Vec<UnitType>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TacticalStep {
    Movement,
    Moved,
    SpaceCannonOffense,
    SpaceCombat,
    Bombardment,
    Commit,
    Committed,
    SpaceCannonDefense,
    GroundCombat,
    Production,
    Done,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TacticalAction {
    pub player: PlayerId,
    pub system: SystemKey,
    pub step: TacticalStep,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub space_combat: Option<SpaceCombat>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ground_combat: Option<GroundCombat>,
    /// Planets ground forces were committed to this action.
    pub invaded: Vec<String>,
    /// Planets already resolved in the ground combat step.
    pub resolved: Vec<String>,
    pub bombarded: bool,
    /// Card and ability flags in force for this tactical action, as "<id>:<player>".
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub flags: Option<Vec<String>>,
    /// Owners of the notes in the active player's play area when it began (Betray a Friend).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub notes_from: Option<Vec<PlayerId>>,
    /// Planets the active player gained control of during this action.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub gained: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StrategicAction {
    pub player: PlayerId,
    pub card: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Vote {
    pub player: PlayerId,
    pub outcome: String,
    pub votes: i32,
}

/// Rider prediction: who predicted which outcome with which card or ability.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prediction {
    pub player: PlayerId,
    pub card: String,
    pub outcome: String,
    /// Where a correct prediction places things, chosen when it was made.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planet: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub system: Option<SystemKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgendaStep {
    Start,
    Revealed,
    Riders,
    Voting,
    Tally,
    Tie,
    Elected,
    Outcome,
    Done,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recombination {
    pub player: PlayerId,
    pub outcome: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgendaState {
    /// 1 or 2: which agenda of the phase this is.
    pub number: i32,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub card: Option<String>,
    pub votes: Vec<Vote>,
    pub voted: Vec<PlayerId>,
    /// Outcome chosen once voting has finished.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub result: Option<String>,
    /// Players who cannot vote on this agenda (Political Secret, Assassinate Representative).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub silenced: Option<Vec<PlayerId>>,
    /// Players who may not vote, but did not lose the use of action cards and abilities.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub barred: Option<Vec<PlayerId>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub predictions: Option<Vec<Prediction>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub step: Option<AgendaStep>,
    /// Genetic Recombination: voters who must vote for an outcome or lose a fleet token.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub recombination: Option<Vec<Recombination>>,
    /// Players who cast Predictive Intelligence votes on this agenda.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub predictive: Option<Vec<PlayerId>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transaction {
    pub id: i32,
    pub from: PlayerId,
    pub to: PlayerId,
    pub give: TransactionSide,
    pub receive: TransactionSide,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransactionSide {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub trade_goods: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub commodities: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub promissory_notes: Option<Vec<PromissoryNote>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub relic_fragments: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub action_cards: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    pub id: i32,
    pub round: i32,
    pub phase: Phase,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub player: Option<PlayerId>,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub rolls: Option<Vec<CombatRoll>>,
    /// Hand-applied change rather than something the rules engine resolved.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub manual: Option<bool>,
    /// Only these players may read the entry.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub visible_to: Option<Vec<PlayerId>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LastPick {
    pub player: PlayerId,
    pub card: String,
    pub bonus: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Disgraced {
    pub player: PlayerId,
    pub card: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueuedStrategic {
    pub player: PlayerId,
    pub payload: StrategicPayload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum IonStormSide {
    Alpha,
    Beta,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IonStorm {
    pub system: SystemKey,
    pub side: IonStormSide,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Duress {
    pub player: PlayerId,
    pub by: PlayerId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BorrowedTechnology {
    pub player: PlayerId,
    pub technology: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NextStrategyEffectKind {
    ExhaustPerTech,
    ExhaustSpecialty,
    ExhaustHome,
    ExhaustCultural,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NextStrategyEffect {
    pub kind: NextStrategyEffectKind,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub players: Option<Vec<PlayerId>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Decks {
    pub action_cards: Deck,
    pub agendas: Deck,
    pub secret_objectives: Deck,
    pub stage1: Deck,
    pub stage2: Deck,
    pub cultural: Deck,
    pub hazardous: Deck,
    pub industrial: Deck,
    pub frontier: Deck,
    pub relics: Deck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StatusStep {
    Score,
    Redistribute,
    Return,
    End,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameState {
    pub version: i32,
    pub options: GameOptions,
    pub round: i32,
    pub phase: Phase,
    /// Player ids clockwise around the table.
    pub seating: Vec<PlayerId>,
    pub players: BTreeMap<PlayerId, PlayerState>,
    pub speaker: PlayerId,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub active_player: Option<PlayerId>,
    /// Actions the active player has taken this turn.
    pub actions_this_turn: i32,
    /// Players the active player has already traded with this turn.
    pub traded_with: Vec<PlayerId>,

    pub map: TiMap,
    pub systems: BTreeMap<SystemKey, SystemState>,
    pub planets: IndexMap<String, PlanetState>,
    pub custodians: bool,

    pub strategy_cards: Vec<String>,
    /// Trade goods sitting on unpicked strategy cards.
    pub strategy_card_bonus: IndexMap<String, i32>,
    /// The pick other players may still object to (Public Disgrace).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub last_pick: Option<LastPick>,
    /// A card a player may not choose again this strategy phase.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub disgraced: Option<Disgraced>,
    /// The strategy phase has ended; waiting on end-of-phase abilities.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub strategy_ending: Option<bool>,
    /// Holder of the Naalu "0" token, first in initiative order this round.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub zero_token: Option<PlayerId>,
    /// The player whose turn is ending, while end-of-turn abilities are offered.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub turn_ending: Option<PlayerId>,
    /// A strategic action waiting while other players decide whether to stop it (Coup d'Etat).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub queued_strategic: Option<QueuedStrategic>,
    /// Checks and Balances (Against): planets each player readies at the end of this agenda phase.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ready_limit: Option<i32>,
    /// The ion storm token: where it is and which wormhole side is faceup.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ion_storm: Option<IonStorm>,
    /// The system most recently activated this turn (Field Marshal Mercer).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub last_activated: Option<SystemKey>,
    /// Thunder's Edge: who claimed each expedition slice (`null` when unclaimed).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub expedition: Option<Vec<Option<PlayerId>>>,
    /// Thunder's Edge: The Fracture has entered play.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub fracture: Option<bool>,
    /// Crisis: the next player's turn is skipped.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub skip_turn: Option<bool>,
    /// Extreme Duress: a player whose next action must be strategic, and who played it.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub duress: Option<Duress>,
    /// Share Knowledge: technologies lent until the end of the status phase.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub borrowed_technologies: Option<Vec<BorrowedTechnology>>,
    /// Sever: systems whose wormholes do nothing during movement.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub severed: Option<Vec<SystemKey>>,
    /// Public Execution: the player who cannot vote for the rest of the agenda phase.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub executed: Option<PlayerId>,
    /// What agendas left to happen at the start of the next strategy phase.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub next_strategy_effects: Option<Vec<NextStrategyEffect>>,

    pub decks: Decks,
    pub public_objectives: Vec<PublicObjective>,
    pub laws: Vec<Law>,

    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub tactical: Option<TacticalAction>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub strategic: Option<StrategicAction>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agenda: Option<AgendaState>,
    /// Step of the status phase that is waiting on players.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub status_step: Option<StatusStep>,
    pub transactions: Vec<Transaction>,

    pub prompts: Vec<Prompt>,
    /// Played cards and abilities waiting to resolve, newest last.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub pending: Option<Vec<PendingEffect>>,
    pub next_id: i32,
    pub rng: i32,
    pub log: Vec<LogEntry>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub winner: Option<PlayerId>,
}
