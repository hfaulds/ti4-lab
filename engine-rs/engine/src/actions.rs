//! Player actions, mirroring `GameAction` in app/game/actions.ts so that any
//! action the TypeScript engine records as JSON reads into these types and
//! writes back as the same JSON. String-keyed records keep insertion order
//! (`IndexMap`), as described in `state`.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::state::{
    CommandPools, EffectTargets, LeaderStatus, Payment, PlayerId, SystemKey, TransactionSide,
    UnitCounts, UnitType,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShipMove {
    pub from: SystemKey,
    pub ships: UnitCounts,
    /// Origin to active system. Worked out automatically when omitted.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub path: Option<Vec<SystemKey>>,
    /// Applies Gravity Drive to this move, which must be a single ship.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub gravity_drive: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CargoPickup {
    pub system: SystemKey,
    /// Planet the units are lifted from; omitted for units already in space.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planet: Option<String>,
    pub units: UnitCounts,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProductionOrder {
    #[serde(rename = "type")]
    pub unit: UnitType,
    /// Number of units, so 2 for a full pair of fighters or infantry.
    pub count: i32,
    /// Planet for ground forces; omitted to place the units in space.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Research {
    pub technology: String,
    /// Planets exhausted for their technology specialty.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub skips: Option<Vec<String>>,
    /// Exhaust AI Development Algorithm to ignore a prerequisite.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub use_aida: Option<bool>,
    /// Inheritance Systems: exhaust it and pay 2 resources to ignore every prerequisite.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub inheritance: Option<Payment>,
    /// The Prophet's Tears: exhaust it to ignore 1 prerequisite.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub prophets_tears: Option<bool>,
    /// Riftmeld: return a captured unit of the upgrade's type to ignore every prerequisite.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub riftmeld: Option<bool>,
}

/// `Research & { payment: Payment }`: the Technology card's second research.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaidResearch {
    #[serde(flatten)]
    pub research: Research,
    pub payment: Payment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StructureType {
    Pds,
    Spacedock,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StructurePlacement {
    #[serde(rename = "type")]
    pub structure: StructureType,
    pub planet: String,
    /// Hecatoncheires: place 1 mech and 1 infantry instead of the PDS.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub as_mech: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenPayment {
    pub tactic: i32,
    pub strategy: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectivePayment {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub resources: Option<Payment>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub influence: Option<Payment>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub trade_goods: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub tokens: Option<TokenPayment>,
    /// Cards given up for objectives that ask for them.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub action_cards: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub relic_fragments: Option<Vec<String>>,
}

/// Thunder's Edge Construction: produce at a space dock instead of building.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConstructionProduction {
    pub system: SystemKey,
    pub units: Vec<ProductionOrder>,
    pub payment: Payment,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WarfareProduction {
    pub units: Vec<ProductionOrder>,
    pub payment: Payment,
}

/// A strategy card's primary or secondary ability, tagged by `card`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "card", rename_all = "camelCase")]
pub enum StrategicPayload {
    Leadership {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        influence: Option<Payment>,
        pools: CommandPools,
    },
    Diplomacy {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        system: Option<SystemKey>,
        ready: Vec<String>,
    },
    Politics {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        speaker: Option<PlayerId>,
    },
    Construction {
        structures: Vec<StructurePlacement>,
        /// Secondary only: where the command token goes.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        system: Option<SystemKey>,
        /// Thunder's Edge: produce at a space dock instead of building.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        production: Option<ConstructionProduction>,
    },
    Trade {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        allow: Option<Vec<PlayerId>>,
    },
    #[serde(rename_all = "camelCase")]
    Warfare {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        remove_from: Option<SystemKey>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        pools: Option<CommandPools>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        production: Option<WarfareProduction>,
    },
    Technology {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        research: Option<Research>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        second: Option<PaidResearch>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        payment: Option<Payment>,
    },
    Imperial {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        objective: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        payment: Option<ObjectivePayment>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HitAssignment {
    /// Units that use SUSTAIN DAMAGE, one entry per unit.
    pub sustain: Vec<UnitType>,
    pub destroy: UnitCounts,
}

/// `keyof CommandPools`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pool {
    Tactic,
    Fleet,
    Strategy,
}

/// Hand-applied changes, for card text the engine does not resolve itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Adjustment {
    TradeGoods {
        player: PlayerId,
        amount: i32,
    },
    Commodities {
        player: PlayerId,
        amount: i32,
    },
    CommandTokens {
        player: PlayerId,
        pool: Pool,
        amount: i32,
    },
    VictoryPoints {
        player: PlayerId,
        amount: i32,
    },
    Units {
        player: PlayerId,
        system: SystemKey,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        planet: Option<String>,
        unit: UnitType,
        amount: i32,
    },
    Damage {
        player: PlayerId,
        system: SystemKey,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        planet: Option<String>,
        unit: UnitType,
        damaged: i32,
    },
    PlanetControl {
        planet: String,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        player: Option<PlayerId>,
    },
    PlanetExhausted {
        planet: String,
        exhausted: bool,
    },
    Attachment {
        planet: String,
        attachment: String,
        attached: bool,
    },
    SystemToken {
        player: PlayerId,
        system: SystemKey,
        present: bool,
    },
    Frontier {
        system: SystemKey,
        present: bool,
    },
    Wormhole {
        system: SystemKey,
        wormhole: String,
        present: bool,
    },
    Technology {
        player: PlayerId,
        technology: String,
        owned: bool,
    },
    DrawActionCards {
        player: PlayerId,
        count: i32,
    },
    DiscardActionCard {
        player: PlayerId,
        card: String,
    },
    DrawSecret {
        player: PlayerId,
    },
    Relic {
        player: PlayerId,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        relic: Option<String>,
        owned: bool,
    },
    RelicFragment {
        player: PlayerId,
        fragment: String,
        owned: bool,
    },
    Speaker {
        player: PlayerId,
    },
    Law {
        agenda: String,
        #[serde(rename = "inPlay")]
        in_play: bool,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        outcome: Option<String>,
    },
    Custodians {
        present: bool,
    },
    ScorePublic {
        player: PlayerId,
        objective: String,
        scored: bool,
    },
    Explore {
        player: PlayerId,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        planet: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        system: Option<SystemKey>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        deck: Option<String>,
    },
    Note {
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BombardTarget {
    pub unit: UnitType,
    pub planet: String,
    pub count: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Landing {
    pub planet: String,
    pub units: UnitCounts,
}

/// What a `USE_ABILITY` ability belongs to, when it is not a faction
/// ability, technology, unit or law.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AbilitySource {
    Leader,
    Relic,
    Exploration,
    Planet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExhaustableKind {
    Technology,
    Relic,
    Breakthrough,
}

/// A player's action, tagged by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GameAction {
    // Setup
    ChooseSecret {
        keep: String,
    },
    ChooseStartingTech {
        technologies: Vec<String>,
    },
    PlaceStartingUnits {
        placement: IndexMap<String, UnitCounts>,
    },
    // Strategy phase
    PickStrategyCard {
        card: String,
    },
    // Action phase
    ActivateSystem {
        system: SystemKey,
        /// Artemiris: 2 influence to activate the Keleres flagship's system.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        influence: Option<Payment>,
    },
    MoveShips {
        moves: Vec<ShipMove>,
        cargo: Vec<CargoPickup>,
    },
    #[serde(rename_all = "camelCase")]
    FireSpaceCannon {
        prompt_id: i32,
        fire: bool,
        /// Exhaust Graviton Laser System: hits must go to non-fighter ships.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        graviton_laser: Option<bool>,
    },
    #[serde(rename_all = "camelCase")]
    AssignHits {
        prompt_id: i32,
        assignment: HitAssignment,
    },
    AnnounceRetreat {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        to: Option<SystemKey>,
    },
    Bombard {
        targets: Vec<BombardTarget>,
    },
    CommitGroundForces {
        landings: Vec<Landing>,
        /// Influence spent to remove the custodians token.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        custodians: Option<Payment>,
        /// Omniopiares: 1 influence per planet with a Keleres mech landed on.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        influence: Option<Payment>,
    },
    Produce {
        units: Vec<ProductionOrder>,
        payment: Payment,
    },
    StrategicAction {
        payload: StrategicPayload,
    },
    #[serde(rename_all = "camelCase")]
    ResolveSecondary {
        prompt_id: i32,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        payload: Option<StrategicPayload>,
        /// Jae Mir Kan: spend the active player's command token from this system instead.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        jae_mir_kan: Option<SystemKey>,
    },
    OrderAgendas {
        top: Vec<String>,
        bottom: Vec<String>,
    },
    /// Plays an action card: as a component action on your turn, or in answer
    /// to a window prompt (`promptId`).
    #[serde(rename_all = "camelCase")]
    PlayActionCard {
        card: String,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        targets: Option<EffectTargets>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        prompt_id: Option<i32>,
    },
    /// Uses a faction ability, technology, unit ability or law the player owns.
    #[serde(rename_all = "camelCase")]
    UseAbility {
        ability: String,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        targets: Option<EffectTargets>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        prompt_id: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        source: Option<AbilitySource>,
    },
    /// Answers an effect prompt with the choices it needs.
    #[serde(rename_all = "camelCase")]
    ResolveEffect {
        prompt_id: i32,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        targets: Option<EffectTargets>,
    },
    /// Uses nothing more in a window.
    #[serde(rename_all = "camelCase")]
    PassWindow {
        prompt_id: i32,
    },
    ComponentAction {
        description: String,
    },
    Pass,
    EndTurn,
    // Status phase
    #[serde(rename_all = "camelCase")]
    ScoreObjectives {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        public_objective: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        secret_objective: Option<String>,
        /// Pays the public objective, or the secret when it is scored alone.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        payment: Option<ObjectivePayment>,
        /// Pays the secret objective when a public one is scored too.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        secret_payment: Option<ObjectivePayment>,
    },
    ScoreObjective {
        objective: String,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        payment: Option<ObjectivePayment>,
    },
    Redistribute {
        pools: CommandPools,
    },
    DiscardActionCards {
        cards: Vec<String>,
    },
    ReturnSecret {
        objective: String,
    },
    // Agenda phase
    #[serde(rename_all = "camelCase")]
    CastVotes {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        outcome: Option<String>,
        planets: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        extra_votes: Option<i32>,
        /// Predictive Intelligence: 3 more votes.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        predictive: Option<bool>,
        /// Gila the Silvertongue: trade goods spent for 2 votes each.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        trade_goods: Option<i32>,
    },
    BreakTie {
        outcome: String,
    },
    /// Answers a research prompt; fewer than offered (or none) is fine.
    #[serde(rename_all = "camelCase")]
    Research {
        prompt_id: i32,
        research: Vec<Research>,
    },
    // Any time
    #[serde(rename_all = "camelCase")]
    Resolve {
        prompt_id: i32,
    },
    ProposeTransaction {
        to: PlayerId,
        give: TransactionSide,
        receive: TransactionSide,
    },
    AnswerTransaction {
        transaction: i32,
        accept: bool,
    },
    #[serde(rename_all = "camelCase")]
    PlayPromissoryNote {
        note: String,
        owner: PlayerId,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        targets: Option<EffectTargets>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        prompt_id: Option<i32>,
    },
    ReturnPromissoryNote {
        note: String,
        owner: PlayerId,
    },
    SetLeader {
        leader: String,
        status: LeaderStatus,
    },
    SetExhausted {
        kind: ExhaustableKind,
        id: String,
        exhausted: bool,
    },
    SetBreakthrough {
        unlocked: bool,
    },
    Adjust {
        adjustment: Adjustment,
    },
}
