//! The game-playing part of app/game/arena/arena.ts: schedule, factionsFor,
//! waitingOn, declineOffer and playGame with its per-seat results.
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Instant;

use indexmap::IndexMap;

use crate::actions::GameAction;
use crate::arena::bots::{bot_named, Bot};
use crate::arena::maps::drafted_map;
use crate::data::{faction_setups, objectives_by_id, ContentSource};
use crate::engine::apply_action;
use crate::engine::control::{scored_objectives, victory_points};
use crate::engine::helpers::open_prompts;
use crate::engine::testing::{bot_move, test_game, TestGameOptions, TEST_FACTIONS};
use crate::state::{FactionId, GameState, Phase, PlayerId, TransactionSide};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactionPool {
    Test,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapPool {
    Drafted,
    Fixed,
}

#[derive(Debug, Clone)]
pub struct ArenaOptions {
    pub victory_points: i32,
    pub max_moves: usize,
    pub factions: FactionPool,
    pub maps: MapPool,
}

pub const DEFAULT_OPTIONS: ArenaOptions =
    ArenaOptions { victory_points: 10, max_moves: 20_000, factions: FactionPool::Test, maps: MapPool::Drafted };

#[derive(Debug, Clone)]
pub struct GameJob {
    pub seed: i32,
    pub rotation: usize,
    pub lineup: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct PointSources {
    pub publics: i32,
    pub secrets: i32,
    pub support: i32,
    pub other: i32,
}

#[derive(Debug, Clone)]
pub struct SeatResult {
    pub seat: PlayerId,
    pub bot: String,
    pub faction: FactionId,
    pub vp: i32,
    pub won: bool,
    pub vp_by_round: Vec<i32>,
    pub objectives: i32,
    pub sources: PointSources,
    pub support_round: Option<i32>,
    pub planets: usize,
    pub decisions: usize,
    pub fallbacks: usize,
    pub decide_ms: f64,
    pub actions: IndexMap<String, usize>,
    /// Transactions this seat proposed, and those of them accepted, by `trade_kind`.
    pub trades: TradeStats,
}

#[derive(Debug, Clone, Default)]
pub struct TradeStats {
    pub proposed: IndexMap<String, usize>,
    pub accepted: IndexMap<String, usize>,
}

/// A transaction's kind, for the arena's counts: "support" (Support for the
/// Throne changes hands), "note" (another promissory note), "tg" (trade
/// goods on either side), "swap" (commodities both ways), "gift" (one side
/// gives nothing), "other".
pub fn trade_kind(give: &TransactionSide, receive: &TransactionSide) -> &'static str {
    let notes = |s: &TransactionSide| s.promissory_notes.clone().unwrap_or_default();
    let all: Vec<_> = notes(give).into_iter().chain(notes(receive)).collect();
    let n = |v: Option<i32>| v.unwrap_or(0);
    let empty = |s: &TransactionSide| {
        n(s.trade_goods) == 0
            && n(s.commodities) == 0
            && notes(s).is_empty()
            && s.relic_fragments.as_ref().is_none_or(Vec::is_empty)
            && s.action_cards.as_ref().is_none_or(Vec::is_empty)
    };
    if all.iter().any(|x| x.id == "sftt") {
        "support"
    } else if !all.is_empty() {
        "note"
    } else if empty(give) || empty(receive) {
        "gift"
    } else if n(give.trade_goods) > 0 || n(receive.trade_goods) > 0 {
        "tg"
    } else if n(give.commodities) > 0 && n(receive.commodities) > 0 {
        "swap"
    } else {
        "other"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    Victory,
    Objectives,
    MoveLimit,
    Stalled,
}

impl EndReason {
    pub fn as_str(self) -> &'static str {
        match self {
            EndReason::Victory => "victory",
            EndReason::Objectives => "objectives",
            EndReason::MoveLimit => "moveLimit",
            EndReason::Stalled => "stalled",
        }
    }
}

#[derive(Debug, Clone)]
pub struct GameResult {
    pub job: GameJob,
    pub end_reason: EndReason,
    pub rounds: i32,
    pub moves: usize,
    pub winner: Option<PlayerId>,
    pub ms: f64,
    pub seats: Vec<SeatResult>,
    pub errors: Vec<String>,
}

const SEATS: usize = TEST_FACTIONS.len();
const MAX_ERRORS: usize = 10;

pub fn point_sources(state: &GameState, id: PlayerId) -> PointSources {
    let publics = state
        .public_objectives
        .iter()
        .filter(|o| o.scored_by.contains(&id))
        .map(|o| objectives_by_id().get(o.id.as_str()).map_or(0, |d| d.points))
        .sum();
    let secrets = state.players[&id]
        .scored_secrets
        .iter()
        .map(|s| objectives_by_id().get(s.as_str()).map_or(1, |d| d.points))
        .sum();
    let support = held_support(state, id);
    PointSources { publics, secrets, support, other: victory_points(state, id) - publics - secrets - support }
}

fn held_support(state: &GameState, id: PlayerId) -> i32 {
    state.players[&id].promissory_notes_in_play.iter().filter(|n| n.id == "sftt").count() as i32
}

/// Every game to play: each seed once per rotation of the bots around the table.
pub fn schedule(bot_names: &[String], seeds: &[i32]) -> Vec<GameJob> {
    let rotations = bot_names.len();
    seeds
        .iter()
        .flat_map(|&seed| {
            (0..rotations).map(move |rotation| GameJob {
                seed,
                rotation,
                lineup: (0..SEATS).map(|seat| bot_names[(seat + rotation) % bot_names.len()].clone()).collect(),
            })
        })
        .collect()
}

/// Every faction in the base game, in faction-setup order.
pub fn base_factions() -> Vec<FactionId> {
    let mut out: Vec<FactionId> = Vec::new();
    for s in faction_setups() {
        if s.source == ContentSource::Base && !out.contains(&s.faction) {
            out.push(s.faction);
        }
    }
    out
}

pub fn factions_for(seed: i32, pool: FactionPool) -> Vec<FactionId> {
    if pool == FactionPool::All {
        let mut s = (seed as i64).wrapping_mul(2654435761) as i32;
        if s == 0 {
            s = 1;
        }
        let mut random = || {
            s ^= s << 13;
            s ^= ((s as u32) >> 17) as i32;
            s ^= s << 5;
            (s as u32) as f64 / 4294967296.0
        };
        let mut factions = base_factions();
        for i in (1..factions.len()).rev() {
            let j = (random() * (i as f64 + 1.0)).floor() as usize;
            factions.swap(i, j);
        }
        factions.truncate(SEATS);
        return factions;
    }
    let shift = seed.rem_euclid(SEATS as i32) as usize;
    let shift = if seed < 0 && seed % SEATS as i32 != 0 { shift } else { shift };
    let mut out = TEST_FACTIONS[shift..].to_vec();
    out.extend_from_slice(&TEST_FACTIONS[..shift]);
    out
}

/// The starting state for a job, as playGame and recordTraces build it.
pub fn initial_state(job: &GameJob, options: &ArenaOptions) -> GameState {
    test_game(TestGameOptions {
        seed: Some(job.seed),
        factions: Some(factions_for(job.seed, options.factions)),
        victory_points: Some(options.victory_points),
        map: if options.maps == MapPool::Fixed { None } else { Some(drafted_map(job.seed)) },
        expansions: None,
    })
}

fn counts(action: &GameAction) -> bool {
    !matches!(action, GameAction::AnnounceRetreat { to: None })
        && !matches!(action, GameAction::CommitGroundForces { landings, .. } if landings.is_empty())
        && !matches!(action, GameAction::AnswerTransaction { accept: false, .. })
}

/// The player the game is waiting on, if any.
pub fn waiting_on(state: &GameState) -> Option<PlayerId> {
    if state.phase == Phase::Finished {
        return None;
    }
    open_prompts(state)
        .first()
        .map(|p| p.player)
        .or_else(|| state.transactions.first().map(|t| t.to))
        .or(state.active_player)
}

/// Turning down the open offer to a player, for bots that do not answer offers.
pub fn decline_offer(state: &GameState, seat: PlayerId) -> Option<GameAction> {
    if !open_prompts(state).is_empty() {
        return None;
    }
    let offer = state.transactions.iter().find(|t| t.to == seat)?;
    Some(GameAction::AnswerTransaction { transaction: offer.id, accept: false })
}

/// `type` of an action, as in the TypeScript.
pub fn action_type(action: &GameAction) -> String {
    serde_json::to_value(action).ok().and_then(|v| v["type"].as_str().map(String::from)).unwrap_or_default()
}

/// What the arena plays for a seat in one step: the bot's move, else
/// declining an offer, else the engine's baseline move.
pub struct Step {
    pub player: PlayerId,
    pub action: GameAction,
    pub next: GameState,
    pub fallback: bool,
    pub error: Option<String>,
}

/// One turn of the arena loop: asks the bot, applies its move, declines or
/// falls back as playGame does. None when no move can be made (stalled).
pub fn arena_step(state: &GameState, seat: PlayerId, bot: &mut dyn Bot) -> (Option<Step>, f64) {
    let before = Instant::now();
    let mut error = None;
    let decided = catch_unwind(AssertUnwindSafe(|| bot.decide(state, seat)));
    let ms = before.elapsed().as_secs_f64() * 1000.0;
    let mut action = match decided {
        Ok(a) => a,
        Err(payload) => {
            let msg = payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "panic".into());
            error = Some(format!("{} (seat {seat}) threw: {msg}", bot.name()));
            None
        }
    };
    let mut player = seat;
    let mut result = action.as_ref().map(|a| apply_action(state, seat, a));
    let ok = |r: &Option<crate::engine::Result<GameState>>| matches!(r, Some(Ok(_)));
    if !ok(&result) {
        if let Some(decline) = decline_offer(state, seat) {
            result = Some(apply_action(state, seat, &decline));
            action = Some(decline);
        }
    }
    let mut fallback = false;
    if !ok(&result) {
        fallback = true;
        if error.is_none() {
            error = Some(match (&result, &action) {
                (Some(Err(e)), Some(a)) => format!("{} (seat {seat}) {} rejected: {e}", bot.name(), action_type(a)),
                _ => format!("{} (seat {seat}) had no move in {:?}", bot.name(), state.phase),
            });
        }
        if let Some(m) = bot_move(state) {
            player = m.player;
            result = Some(apply_action(state, player, &m.action));
            action = Some(m.action);
        }
    }
    match result {
        Some(Ok(next)) => (Some(Step { player, action: action.unwrap(), next, fallback, error }), ms),
        _ => (None, ms),
    }
}

/// Plays one game. `observe` sees every position reached, with the move made.
pub fn play_game(
    job: &GameJob,
    options: &ArenaOptions,
    mut observe: Option<&mut dyn FnMut(&GameState, usize, PlayerId, &GameAction)>,
) -> GameResult {
    let started = Instant::now();
    let factions = factions_for(job.seed, options.factions);
    let mut state = initial_state(job, options);
    let mut lineup: Vec<Box<dyn Bot>> = job.lineup.iter().map(|n| bot_named(n)).collect();
    let n = lineup.len();
    let mut decisions = vec![0usize; n];
    let mut fallbacks = vec![0usize; n];
    let mut decide_ms = vec![0f64; n];
    let mut actions: Vec<IndexMap<String, usize>> = vec![IndexMap::new(); n];
    let mut trades: Vec<TradeStats> = vec![TradeStats::default(); n];
    let mut vp_by_round: Vec<BTreeMap<usize, i32>> = vec![BTreeMap::new(); n];
    let mut support_round: Vec<Option<i32>> = vec![None; n];
    let mut errors: Vec<String> = Vec::new();
    let mut moves = 0;
    let mut end_reason = None;

    while state.phase != Phase::Finished {
        if moves >= options.max_moves {
            end_reason = Some(EndReason::MoveLimit);
            break;
        }
        let Some(seat) = waiting_on(&state) else {
            end_reason = Some(EndReason::Stalled);
            break;
        };
        let s = seat as usize;
        decisions[s] += 1;
        let (step, ms) = arena_step(&state, seat, lineup[s].as_mut());
        decide_ms[s] += ms;
        let Some(step) = step else {
            fallbacks[s] += 1;
            end_reason = Some(EndReason::Stalled);
            break;
        };
        if step.fallback {
            fallbacks[s] += 1;
        }
        if let Some(e) = step.error {
            if errors.len() < MAX_ERRORS {
                errors.push(e);
            }
        }
        match &step.action {
            GameAction::ProposeTransaction { give, receive, .. } => {
                *trades[step.player as usize].proposed.entry(trade_kind(give, receive).into()).or_insert(0) += 1;
            }
            GameAction::AnswerTransaction { transaction, accept: true } => {
                if let Some(t) = state.transactions.iter().find(|t| t.id == *transaction) {
                    *trades[t.from as usize].accepted.entry(trade_kind(&t.give, &t.receive).into()).or_insert(0) += 1;
                }
            }
            _ => {}
        }
        state = step.next;
        if counts(&step.action) {
            *actions[step.player as usize].entry(action_type(&step.action)).or_insert(0) += 1;
        }
        moves += 1;
        if let Some(f) = observe.as_mut() {
            f(&state, moves, step.player, &step.action);
        }
        if state.round >= 1 {
            for &id in &state.seating {
                vp_by_round[id as usize].insert((state.round - 1) as usize, victory_points(&state, id));
                if support_round[id as usize].is_none() && held_support(&state, id) > 0 {
                    support_round[id as usize] = Some(state.round);
                }
            }
        }
    }

    let winner = state.winner;
    let end_reason = end_reason.unwrap_or_else(|| {
        if winner.is_some_and(|w| victory_points(&state, w) >= options.victory_points) {
            EndReason::Victory
        } else {
            EndReason::Objectives
        }
    });
    let seats = job
        .lineup
        .iter()
        .enumerate()
        .map(|(id, bot)| {
            let pid = id as PlayerId;
            SeatResult {
                seat: pid,
                bot: bot.clone(),
                faction: factions[id],
                vp: victory_points(&state, pid),
                won: winner == Some(pid),
                vp_by_round: fill_gaps(&vp_by_round[id]),
                objectives: scored_objectives(&state, pid),
                sources: point_sources(&state, pid),
                support_round: support_round[id],
                planets: state.planets.values().filter(|p| p.controller == Some(pid)).count(),
                decisions: decisions[id],
                fallbacks: fallbacks[id],
                decide_ms: decide_ms[id],
                actions: actions[id].clone(),
                trades: trades[id].clone(),
            }
        })
        .collect();
    GameResult {
        job: job.clone(),
        end_reason,
        rounds: state.round,
        moves,
        winner,
        ms: started.elapsed().as_secs_f64() * 1000.0,
        seats,
        errors,
    }
}

/// Rounds in which no move was made keep the score from the round before.
fn fill_gaps(values: &BTreeMap<usize, i32>) -> Vec<i32> {
    let len = values.keys().next_back().map_or(0, |&k| k + 1);
    let mut last = 0;
    (0..len)
        .map(|i| {
            if let Some(&v) = values.get(&i) {
                last = v;
            }
            last
        })
        .collect()
}
