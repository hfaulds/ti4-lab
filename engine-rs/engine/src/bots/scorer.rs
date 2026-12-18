//! Port of app/game/bots/scorer.ts: a bot that simulates candidate moves
//! through the engine and takes the one whose result scores highest.
//! Synchronous here; `decide` is async in TypeScript only by signature.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::actions::{GameAction, Research};
use crate::arena::bots::Bot;
use crate::bots::cards::model::{card_value, context_of, CardModel};
use crate::bots::cards::picks::exploration_pick;
use crate::bots::net::features::features;
use crate::bots::net::mlp::{predict_raw, Network};
use crate::bots::net::models::network_named;
use crate::bots::planner::{plan_card_bonus, plan_progress, plan_round, plan_stands, sign, RoundPlan};
use crate::bots::plans::{
    card_preference, card_values, landing_for, movement_for, pools_after_gaining, production_actions, scoring_actions,
    secondary_actions, strategic_actions, tactical_targets, technology_choices, CardValues, TokenTargets,
};
use crate::bots::value::{closing_card_bonus, evaluate, unit_worth, Weights, DEFAULT_WEIGHTS};
use crate::learn::encode::{encode_with, Encoded, Shared};
use crate::learn::net::{Inputs, ValueNet};
use crate::learn::cands;
use crate::learn::policy;
use crate::data::{is_ship, objectives_by_id, ObjectivePhase};
use crate::engine::agenda::agenda_outcomes;
use crate::engine::apply_action;
use crate::engine::board::{controlled_planets, other_ship_owners, planet_influence, planet_resources};
use crate::engine::control::victory_points;
use crate::engine::economy::{payment_value, Currency};
use crate::engine::helpers::{count_of, open_prompts, total_units, unit_types};
use crate::engine::objectives::objective_progress;
use crate::engine::odds::{space_combat_odds, OddsOptions, OddsSide};
use crate::engine::phases::available_strategy_cards;
use crate::engine::strategic::strategy_kind;
use crate::engine::testing::bot_move;
use crate::rng;
use crate::state::{
    GameState, Phase, PlayerId, PromissoryNote, PromptBody, SystemKey, TacticalStep, TransactionSide, UnitCounts,
};

#[derive(Debug, Clone)]
pub struct ScorerOptions {
    pub weights: Weights,
    pub targets: i32,
    pub attacks: i32,
    pub retreat: bool,
    pub vote: bool,
    pub tokens: TokenTargets,
    pub trade: bool,
    pub cards: CardValues,
    pub attack_odds: f64,
    pub follow_up: f64,
    pub network: Option<Arc<Network>>,
    pub net_share: f64,
    /// The value network of engine-rs/learn (Rust only; `learned=<name>`).
    /// When set it replaces `network` in the blend: its learned term is
    /// `weights.vp × learned_scale × value[me]` (value[me] is `me`'s predicted
    /// share of the result, in [0, 1]), plus the same win/loss bonus.
    pub learned: Option<Arc<ValueNet>>,
    /// VP per unit of predicted result share (`learnedScale`).
    pub learned_scale: f64,
    pub explore_picks: f64,
    pub card_model: Option<Arc<CardModel>>,
    pub plan: f64,
    pub plan_costs: bool,
    pub plan_cards: f64,
    pub plan_research: bool,
    pub replies: f64,
    pub support_round: f64,
    pub support_vp: f64,
    pub support_lead: f64,
    pub aim: f64,
    pub closing_cards: f64,
    /// Self-play exploration (Rust only; engine-rs/TRAINING.md): above 0,
    /// real decisions among simulated candidates (the action choice, and
    /// `best` outside simulations) sample from softmax(value / (temperature
    /// × weights.vp)) instead of taking the best: temperature is in VP.
    /// 0, the default, is the TypeScript bot's greedy choice exactly.
    pub temperature: f64,
    /// Rust only (engine-rs/TRAINING.md, "Policy head"): the network whose
    /// policy head ranks the action choice's candidates (`policy=<model>`;
    /// defaults to `learned` when that has a policy head).
    pub policy: Option<Arc<ValueNet>>,
    /// Above 0 (`policyTopK=k`), only the policy's top k strategic and
    /// tactical candidates are simulated and valued (passing always is).
    /// 0, the default, evaluates every candidate.
    pub policy_top_k: usize,
    /// Rust only (engine-rs/TRAINING.md, "Trading"; `tradeNet=1`): with a
    /// learned model, propose and answer transactions by the network's
    /// result shares instead of the TypeScript bot's rules. Ignored without one.
    pub trade_net: bool,
    /// Share of the result a trade must gain, for each side, under
    /// `trade_net` (`tradeMargin`).
    pub trade_margin: f64,
    /// Whether `trade_net` offers promissory notes (`tradeNotes`).
    pub trade_notes: bool,
    /// Rust only (engine-rs/TRAINING.md, "Strategy cards through the
    /// network"; `netCards=1`): with a learned model, pick the strategy card
    /// whose resulting position `values` rates highest (sampled under
    /// `temperature`), instead of the card preferences. Ignored without one.
    pub net_cards: bool,
    /// Rust only (engine-rs/TRAINING.md, "Move score head"; `moveHead=1`):
    /// with a learned model that has a move-score head, the action choice
    /// values each candidate's ends by that head alone (in VP, plus the
    /// win/loss bonus and any plan term), instead of blending the value
    /// head with `evaluate`. Other decisions are unchanged.
    pub move_head: bool,
    /// Rust only (engine-rs/TRAINING.md, "The network alone"; `netOnly=1`):
    /// with a learned model that has a move-score head, every valuation
    /// (`value`, `values`, the action choice) uses that head in place of the
    /// blend, so `evaluate` is consulted only for eliminated seats.
    pub net_only: bool,
    /// Rust only (engine-rs/TRAINING.md, "Search"; `search=<simulations>`):
    /// when set, with a learned model, the action-phase choice is a tree
    /// search over turns (search.rs) with this many simulations beyond the
    /// 1-ply evaluation of every candidate. Priors from `policy`, else uniform.
    pub search: Option<usize>,
    /// The search's exploration constant, in VP (`searchC`).
    pub search_c: f64,
    /// Rust only (engine-rs/TRAINING.md, "Lookahead"; `lookahead=<turns>`):
    /// when set, with a learned model, the top `lookahead_top` candidates
    /// are played forward over that many turns of the other players
    /// (search.rs `look_ahead`), each choosing among the policy's top
    /// `reply_k` moves, or with `reply_k` 0 making the full 1-ply choice.
    pub lookahead: Option<usize>,
    pub lookahead_top: usize,
    pub reply_k: usize,
    /// Rust only (engine-rs/TRAINING.md, "Search within the turn";
    /// `turnSearch=<candidates>`): with a learned model, the top this many
    /// tactical candidates are valued with their movement searched (turn.rs),
    /// and real play's movement step searches the same way. 0 is off.
    pub turn_search: usize,
    /// How many of the turn search's fleets to try, in order: `movement_for`'s,
    /// `movement_all`'s, none, the nearest system's all (`turnFleets`, default 3).
    pub turn_fleets: usize,
    /// Whether the turn search also re-scores a candidate with only one fleet
    /// to try (`turnSingle`, default off, which keeps its 1-ply score: on,
    /// which only replays it with the network's production, was 0.09 VP
    /// per seat worse, TRAINING.md).
    pub turn_single: bool,
    /// Combat samples the turn search plays each fleet over in a contested
    /// system (`turnSamples`, default `COMBAT_SAMPLES`, 4).
    pub turn_samples: i32,
}

pub const DEFAULT_NETWORK: &str = "v4-td-large";

/// `learnedScale`'s default: VP per unit of the learned network's result
/// share. Chosen so that, across the candidates of a decision, the learned
/// term spreads about as widely as `evaluate` (`cargo run --bin learned -- scale`, model `dev`).
pub const DEFAULT_LEARNED_SCALE: f64 = 25.0;

pub fn default_scorer() -> ScorerOptions {
    ScorerOptions {
        weights: DEFAULT_WEIGHTS,
        targets: 8,
        attacks: 3,
        retreat: true,
        vote: true,
        tokens: TokenTargets { fleet: 3.0, strategy: 2.0 },
        trade: true,
        cards: card_values(),
        attack_odds: 0.442,
        follow_up: 0.0,
        network: Some(network_named(DEFAULT_NETWORK)),
        net_share: 0.227,
        learned: None,
        learned_scale: DEFAULT_LEARNED_SCALE,
        explore_picks: 0.0,
        card_model: None,
        plan: 0.0,
        plan_costs: true,
        plan_cards: 3.82,
        plan_research: false,
        replies: 0.0,
        support_round: 5.0,
        support_vp: 7.0,
        support_lead: 1.0,
        aim: 0.904,
        closing_cards: 10.0,
        temperature: 0.0,
        policy: None,
        policy_top_k: 0,
        trade_net: false,
        trade_margin: 0.002,
        trade_notes: true,
        net_cards: false,
        move_head: false,
        net_only: false,
        search: None,
        search_c: 1.0,
        lookahead: None,
        lookahead_top: 4,
        reply_k: 2,
        turn_search: 0,
        turn_fleets: 3,
        turn_single: false,
        turn_samples: COMBAT_SAMPLES,
    }
}

const MAX_SIMULATED_STEPS: usize = 80;
const FOLLOW_UP_CANDIDATES: usize = 3;
const MAX_VOTE_OUTCOMES: usize = 8;
const COMBAT_SAMPLES: i32 = 4;
const REPLY_CANDIDATES: usize = 4;
const REPLY_SCAN: i32 = 8;
const RESEARCH_CANDIDATES: usize = 6;
const RETREAT_ODDS: f64 = 0.25;

fn contested(state: &GameState, id: PlayerId, key: SystemKey) -> bool {
    let system = &state.systems[&key];
    !other_ship_owners(system, id).is_empty()
        || system.planets.iter().any(|name| {
            state.seating.iter().any(|&o| o != id && total_units(state.planets[name].units.get(&o), |_| true) > 0)
        })
}

fn holds_units_of(state: &GameState, id: PlayerId, key: SystemKey) -> bool {
    let system = &state.systems[&key];
    total_units(system.space.get(&id), |_| true) > 0
        || system.planets.iter().any(|name| {
            state.planets[name].controller == Some(id) || total_units(state.planets[name].units.get(&id), |_| true) > 0
        })
}

fn should_retreat(state: &GameState, id: PlayerId, key: SystemKey) -> bool {
    let system = &state.systems[&key];
    let Some(&enemy) = other_ship_owners(system, id).first() else { return false };
    let side = |owner: PlayerId| {
        let group = system.space.get(&owner);
        let mut units = UnitCounts::new();
        let mut damaged = UnitCounts::new();
        for kind in unit_types(group).into_iter().filter(|&t| is_ship(t)) {
            units.insert(kind, count_of(group, kind));
            let d = group.and_then(|g| g.get(&kind)).map_or(0, |s| s.damaged);
            if d != 0 {
                damaged.insert(kind, d);
            }
        }
        let player = &state.players[&owner];
        OddsSide {
            faction: player.faction,
            technologies: Some(player.technologies.clone()),
            units,
            damaged: Some(damaged),
            support: None,
        }
    };
    let odds = space_combat_odds(
        &side(id),
        &side(enemy),
        &OddsOptions { expansions: Some(state.options.expansions.clone()), nebula: None },
    );
    odds.attacker_wins < RETREAT_ODDS
}

include!("without_log.rs");

mod search;
mod turn;

/// A copy of the state to simulate on: reseeded dice, reshuffled decks, no log.
pub fn reseeded(state: &GameState, salt: i32) -> GameState {
    let mut r = state.rng ^ salt.wrapping_add(1).wrapping_mul(0x9e3779b1u32 as i32);
    r = (r ^ ((r as u32) >> 16) as i32).wrapping_mul(0x85ebca6bu32 as i32);
    let mut copy = without_log(state);
    copy.rng = r;
    let d = &state.decks;
    let c = &mut copy.decks;
    c.action_cards.draw = rng::shuffle(&mut copy.rng, &d.action_cards.draw);
    c.agendas.draw = rng::shuffle(&mut copy.rng, &d.agendas.draw);
    c.secret_objectives.draw = rng::shuffle(&mut copy.rng, &d.secret_objectives.draw);
    c.stage1.draw = rng::shuffle(&mut copy.rng, &d.stage1.draw);
    c.stage2.draw = rng::shuffle(&mut copy.rng, &d.stage2.draw);
    c.cultural.draw = rng::shuffle(&mut copy.rng, &d.cultural.draw);
    c.hazardous.draw = rng::shuffle(&mut copy.rng, &d.hazardous.draw);
    c.industrial.draw = rng::shuffle(&mut copy.rng, &d.industrial.draw);
    c.frontier.draw = rng::shuffle(&mut copy.rng, &d.frontier.draw);
    c.relics.draw = rng::shuffle(&mut copy.rng, &d.relics.draw);
    copy
}

fn baseline_for(state: &GameState, seat: PlayerId) -> Option<GameAction> {
    bot_move(state).filter(|m| m.player == seat).map(|m| m.action)
}

/// A fresh turn for `id` (the immer draft in followUpGain and replyLoss).
fn turn_for(end: &GameState, id: PlayerId) -> GameState {
    let mut next = end.clone();
    next.active_player = Some(id);
    next.actions_this_turn = 0;
    next.prompts = vec![];
    next.pending = None;
    next.tactical = None;
    next.strategic = None;
    next.transactions = vec![];
    next
}

#[derive(Default)]
struct OfferRecord {
    round: i32,
    partners: HashSet<PlayerId>,
}

pub struct ScorerBot {
    name: String,
    description: String,
    o: ScorerOptions,
    planning: bool,
    plans: HashMap<PlayerId, RoundPlan>,
    offered: HashMap<PlayerId, OfferRecord>,
    support_offered: HashMap<PlayerId, OfferRecord>,
    /// `trade_net`: (me, partner) -> `trade_key` when no offer to them was
    /// worth making; not valued again until the key changes.
    no_deal: HashMap<(PlayerId, PlayerId), [i32; 5]>,
    /// Draws made for exploration, mixed into its random numbers.
    draws: std::cell::Cell<u64>,
}

struct Candidate {
    action: GameAction,
    score: f64,
    end: Option<GameState>,
}

impl ScorerBot {
    pub fn new(name: &str, description: &str, options: ScorerOptions) -> Self {
        let planning = options.plan > 0.0 || options.plan_cards > 0.0 || options.plan_research;
        ScorerBot {
            name: name.to_string(),
            description: description.to_string(),
            o: options,
            planning,
            plans: HashMap::new(),
            offered: HashMap::new(),
            support_offered: HashMap::new(),
            no_deal: HashMap::new(),
            draws: std::cell::Cell::new(0),
        }
    }

    fn update_plan(&mut self, state: &GameState, id: PlayerId) {
        if !self.planning {
            return;
        }
        let stands = self.plans.get(&id).is_some_and(|p| plan_stands(state, id, p));
        if !stands {
            self.plans.insert(id, plan_round(state, id));
        }
    }

    pub fn options(&self) -> &ScorerOptions {
        &self.o
    }

    pub fn value(&self, state: &GameState, id: PlayerId) -> f64 {
        let plan = if self.o.plan != 0.0 { self.plans.get(&id) } else { None };
        let planned = match plan {
            Some(plan) if !state.players[&id].eliminated => {
                self.o.plan * plan_progress(state, id, plan, self.o.plan_costs)
            }
            _ => 0.0,
        };
        planned + self.base_value(state, id)
    }

    /// `value` for many positions of the same seat: one batched pass of the
    /// learned network when there is one, else `value` one by one.
    pub fn values(&self, states: &[&GameState], id: PlayerId) -> Vec<f64> {
        if self.o.net_only && self.score_net().is_some() {
            return self.scored_values(states, id);
        }
        let Some(net) = self.o.learned.as_ref() else {
            return states.iter().map(|s| self.value(s, id)).collect();
        };
        let plan = if self.o.plan != 0.0 { self.plans.get(&id) } else { None };
        let live: Vec<usize> = (0..states.len()).filter(|&i| !states[i].players[&id].eliminated).collect();
        let encoded: Vec<Encoded> = live
            .iter()
            .map(|&i| {
                let mut e = Encoded::new();
                encode_with(states[i], id, &Shared::new(states[i]), &mut e);
                e
            })
            .collect();
        let outputs = net.evaluate_batch(&encoded.iter().map(Inputs::from).collect::<Vec<_>>());
        let mut shares: Vec<Option<f32>> = vec![None; states.len()];
        for (k, &i) in live.iter().enumerate() {
            shares[i] = Some(outputs[k].value[0]);
        }
        states
            .iter()
            .zip(shares)
            .map(|(state, share)| {
                let planned = match (plan, share) {
                    (Some(plan), Some(_)) => self.o.plan * plan_progress(state, id, plan, self.o.plan_costs),
                    _ => 0.0,
                };
                let base = match share {
                    Some(share) => self.blend_learned(state, id, share),
                    None => evaluate(state, id, &self.o.weights),
                };
                planned + base
            })
            .collect()
    }

    /// `values` for the action choice's candidate ends: under `move_head`,
    /// the move-score head's score (VP) scaled to `evaluate`'s units, with
    /// the win/loss bonus and any plan term.
    fn action_values(&self, states: &[&GameState], id: PlayerId) -> Vec<f64> {
        if (self.o.move_head || self.o.net_only) && self.score_net().is_some() {
            return self.scored_values(states, id);
        }
        self.values(states, id)
    }

    /// The learned model, if it has a move-score head.
    fn score_net(&self) -> Option<&Arc<ValueNet>> {
        self.o.learned.as_ref().filter(|n| n.has_move_head())
    }

    /// The move-score head's value of each position (VP in `evaluate`'s
    /// units, with the win/loss bonus and any plan term).
    fn scored_values(&self, states: &[&GameState], id: PlayerId) -> Vec<f64> {
        let net = self.score_net().expect("a move-score head");
        let plan = if self.o.plan != 0.0 { self.plans.get(&id) } else { None };
        let encoded: Vec<Encoded> = states
            .iter()
            .map(|s| {
                let mut e = Encoded::new();
                encode_with(s, id, &Shared::new(s), &mut e);
                e
            })
            .collect();
        let outputs = net.evaluate_batch(&encoded.iter().map(Inputs::from).collect::<Vec<_>>());
        states
            .iter()
            .zip(outputs)
            .map(|(state, out)| {
                if state.players[&id].eliminated {
                    return evaluate(state, id, &self.o.weights);
                }
                let mut v = self.o.weights.vp * out.score as f64;
                if let Some(winner) = state.winner {
                    v += if winner == id { 1000.0 } else { -100.0 };
                }
                if let Some(plan) = plan {
                    v += self.o.plan * plan_progress(state, id, plan, self.o.plan_costs);
                }
                v
            })
            .collect()
    }

    /// The learned network's term for `me`'s result share, blended with
    /// `evaluate` by `net_share` as the v4 network is.
    fn blend_learned(&self, state: &GameState, id: PlayerId, share: f32) -> f64 {
        let weights = &self.o.weights;
        let mut learned = weights.vp * self.o.learned_scale * share as f64;
        if let Some(winner) = state.winner {
            learned += if winner == id { 1000.0 } else { -100.0 };
        }
        if self.o.net_share == 1.0 {
            return learned;
        }
        self.o.net_share * learned + (1.0 - self.o.net_share) * evaluate(state, id, weights)
    }

    /// The learned network's outputs for `me` in `state` (seats rotated as
    /// in the encoding), if the bot has one.
    pub fn learned_output(&self, state: &GameState, id: PlayerId) -> Option<crate::learn::net::Output> {
        let net = self.o.learned.as_ref()?;
        let mut e = Encoded::new();
        encode_with(state, id, &Shared::new(state), &mut e);
        Some(net.evaluate(&e))
    }

    fn base_value(&self, state: &GameState, id: PlayerId) -> f64 {
        let weights = &self.o.weights;
        if self.o.net_only && !state.players[&id].eliminated {
            if let Some(net) = self.score_net() {
                let mut e = Encoded::new();
                encode_with(state, id, &Shared::new(state), &mut e);
                let mut v = weights.vp * net.evaluate(&e).score as f64;
                if let Some(winner) = state.winner {
                    v += if winner == id { 1000.0 } else { -100.0 };
                }
                return v;
            }
        }
        if self.o.learned.is_some() && !state.players[&id].eliminated {
            let share = self.learned_output(state, id).unwrap().value[0];
            return self.blend_learned(state, id, share);
        }
        let Some(network) = self.o.network.as_ref().filter(|_| !state.players[&id].eliminated) else {
            return evaluate(state, id, weights);
        };
        let mut learned = weights.vp * predict_raw(network, &features(state, id));
        if let Some(winner) = state.winner {
            learned += if winner == id { 1000.0 } else { -100.0 };
        }
        if self.o.net_share == 1.0 {
            return learned;
        }
        self.o.net_share * learned + (1.0 - self.o.net_share) * evaluate(state, id, weights)
    }

    fn best(&self, state: &GameState, id: PlayerId, actions: Vec<GameAction>, explore: bool) -> Option<GameAction> {
        if explore && self.o.temperature > 0.0 {
            let (mut legal, scores) = self.scored(state, id, actions);
            let pick = self.sample(state, &scores)?;
            return Some(legal.swap_remove(pick));
        }
        let (legal, scores) = self.scored(state, id, actions);
        let mut chosen = None;
        let mut top = f64::NEG_INFINITY;
        for (action, score) in legal.into_iter().zip(scores) {
            if score > top {
                top = score;
                chosen = Some(action);
            }
        }
        chosen
    }

    /// The legal actions among `actions` with the values of their results
    /// (each simulated from a reseeded state), evaluated in one batch.
    fn scored(&self, state: &GameState, id: PlayerId, actions: Vec<GameAction>) -> (Vec<GameAction>, Vec<f64>) {
        let mut legal = Vec::new();
        let mut results = Vec::new();
        for (i, action) in actions.into_iter().enumerate() {
            let Ok(result) = apply_action(&reseeded(state, i as i32), id, &action) else { continue };
            legal.push(action);
            results.push(result);
        }
        let scores = self.values(&results.iter().collect::<Vec<_>>(), id);
        (legal, scores)
    }

    /// Exploration: an index drawn from softmax(scores / (temperature × vp)).
    /// Its own random numbers, from the state's generator mixed with a draw
    /// counter, so the game's dice are untouched and games stay reproducible.
    fn sample(&self, state: &GameState, scores: &[f64]) -> Option<usize> {
        if scores.is_empty() {
            return None;
        }
        let top = scores.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let scale = self.o.temperature * self.o.weights.vp.abs().max(1e-9);
        let weights: Vec<f64> = scores.iter().map(|&s| ((s - top) / scale).exp()).collect();
        let total: f64 = weights.iter().sum();
        let n = self.draws.get();
        self.draws.set(n + 1);
        let mut x = (state.rng as u32 as u64) ^ n.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ ((state.next_id as u64) << 32);
        x ^= x >> 33;
        x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
        x ^= x >> 33;
        x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
        x ^= x >> 33;
        let mut u = (x >> 11) as f64 / (1u64 << 53) as f64 * total;
        for (i, w) in weights.iter().enumerate() {
            if u < *w {
                return Some(i);
            }
            u -= w;
        }
        Some(scores.len() - 1)
    }

    fn estimate_best(&self, state: &GameState, id: PlayerId, actions: Vec<GameAction>) -> Option<GameAction> {
        let w = &self.o.weights;
        let mut chosen = None;
        let mut top = f64::NEG_INFINITY;
        for action in actions {
            let GameAction::Produce { units, payment } = &action else { continue };
            let worth = units.iter().fold(0.0, |sum, order| sum + unit_worth(state, id, order.unit) * order.count as f64);
            let spent = payment_value(state, Some(payment), Currency::Resources, true, None) as f64;
            let score = w.units * worth - w.ready * spent - w.trade_good * payment.trade_goods as f64;
            if score > top {
                top = score;
                chosen = Some(action);
            }
        }
        chosen
    }

    fn answer(&self, state: &GameState, id: PlayerId, prompt_id: i32, body: &PromptBody, simulated: bool) -> Option<GameAction> {
        match body {
            PromptBody::Vote {} => {
                (if simulated || !self.o.vote { None } else { self.choose_vote(state, id) })
                    .or_else(|| baseline_for(state, id))
            }
            PromptBody::ChooseSecret { options } => {
                Some(GameAction::ChooseSecret { keep: choose_secret(state, id, options)? })
            }
            PromptBody::ReturnSecret {} => {
                let mut secrets = state.players[&id].secret_objectives.clone();
                secrets.sort_by(|a, b| sign(secret_score(state, id, a) - secret_score(state, id, b)));
                match secrets.into_iter().next() {
                    Some(worst) => Some(GameAction::ReturnSecret { objective: worst }),
                    None => baseline_for(state, id),
                }
            }
            PromptBody::ScoreObjectives {} => {
                scoring_actions(state, id).into_iter().find(|a| apply_action(state, id, a).is_ok())
            }
            PromptBody::Redistribute { gained } => {
                Some(GameAction::Redistribute { pools: pools_after_gaining(state, id, *gained, self.o.tokens) })
            }
            PromptBody::Secondary { card, .. } => {
                self.best(state, id, secondary_actions(state, id, prompt_id, card, self.o.tokens, self.o.aim), !simulated)
            }
            PromptBody::AnnounceRetreat { system, options, required } => {
                if self.o.retreat && required != &Some(true) && !options.is_empty() && should_retreat(state, id, *system)
                {
                    return Some(GameAction::AnnounceRetreat { to: Some(options[0]) });
                }
                baseline_for(state, id)
            }
            PromptBody::Research { count } => {
                let research = |t: String| Research {
                    technology: t,
                    skips: None,
                    use_aida: None,
                    inheritance: None,
                    prophets_tears: None,
                    riftmeld: None,
                };
                if self.o.plan_research && *count == 1 && !simulated {
                    let candidates = technology_choices(state, id, self.o.aim)
                        .into_iter()
                        .take(RESEARCH_CANDIDATES)
                        .map(|t| GameAction::Research { prompt_id, research: vec![research(t)] })
                        .collect();
                    if let Some(chosen) = self.best(state, id, candidates, true) {
                        return Some(chosen);
                    }
                }
                Some(GameAction::Research {
                    prompt_id,
                    research: technology_choices(state, id, self.o.aim)
                        .into_iter()
                        .take((*count).max(0) as usize)
                        .map(research)
                        .collect(),
                })
            }
            _ => baseline_for(state, id),
        }
    }

    fn tactical_step(&self, state: &GameState, id: PlayerId, simulated: bool) -> Option<GameAction> {
        match state.tactical.as_ref().unwrap().step {
            TacticalStep::Movement => {
                let searched = (!simulated && self.o.turn_search > 0 && self.o.learned.is_some())
                    .then(|| self.searched_movement(state, id))
                    .flatten();
                Some(searched.unwrap_or_else(|| movement_for(state, id, self.o.attack_odds)))
            }
            TacticalStep::Bombardment => Some(GameAction::Bombard { targets: vec![] }),
            TacticalStep::Commit => Some(landing_for(state, id)),
            TacticalStep::Production => {
                if simulated {
                    self.estimate_best(state, id, production_actions(state, id))
                } else {
                    self.best(state, id, production_actions(state, id), true)
                }
            }
            _ => baseline_for(state, id),
        }
    }

    fn choose_vote(&self, state: &GameState, id: PlayerId) -> Option<GameAction> {
        let card = state.agenda.as_ref()?.card.clone()?;
        let planets: Vec<String> = controlled_planets(state, id)
            .into_iter()
            .filter(|p| !p.exhausted && planet_influence(state, &p.name) > 0)
            .map(|p| p.name.clone())
            .collect();
        let vote = |outcome: Option<String>, planets: Vec<String>| GameAction::CastVotes {
            outcome,
            planets,
            extra_votes: None,
            predictive: None,
            trade_goods: None,
        };
        let abstain = vote(None, vec![]);
        if planets.is_empty() {
            return Some(abstain);
        }
        let mut candidates = vec![abstain.clone()];
        candidates.extend(vote_outcomes(state, id, &card).into_iter().map(|o| vote(Some(o), planets.clone())));
        let mut chosen = abstain;
        let mut top = f64::NEG_INFINITY;
        for (i, action) in candidates.into_iter().enumerate() {
            if let Some(score) = self.play_out_agenda(state, id, &action, i as i32) {
                if score > top {
                    top = score;
                    chosen = action;
                }
            }
        }
        Some(chosen)
    }

    fn play_out_agenda(&self, state: &GameState, id: PlayerId, vote: &GameAction, salt: i32) -> Option<f64> {
        let number = state.agenda.as_ref().unwrap().number;
        let mut current = apply_action(&reseeded(state, salt), id, vote).ok()?;
        for _ in 0..MAX_SIMULATED_STEPS {
            let Some(agenda) = current.agenda.as_ref().filter(|a| current.phase == Phase::Agenda && a.number == number)
            else {
                break;
            };
            if agenda.result.is_some() && open_prompts(&current).is_empty() {
                break;
            }
            let who = open_prompts(&current).first().map(|p| p.player).or(current.active_player);
            let Some(who) = who else { break };
            let mut action = if who == id { self.react(&current, id, true) } else { None };
            if action.is_none() {
                action = bot_move(&current).map(|m| m.action);
            }
            let Some(action) = action else { break };
            current = apply_action(&current, who, &action).ok()?;
        }
        Some(self.value(&current, id))
    }

    fn react(&self, state: &GameState, id: PlayerId, simulated: bool) -> Option<GameAction> {
        if let Some(prompt) = open_prompts(state).first() {
            return if prompt.player == id { self.answer(state, id, prompt.id, &prompt.body, simulated) } else { None };
        }
        if state.active_player != Some(id) {
            return None;
        }
        if state.phase == Phase::Action && state.tactical.is_some() {
            return self.tactical_step(state, id, simulated);
        }
        None
    }

    fn simulate_tactical(&self, state: &GameState, id: PlayerId, target: SystemKey) -> Option<(f64, GameState)> {
        let mut ends = self.tactical_ends(state, id, target)?;
        let scores = self.values(&ends.iter().collect::<Vec<_>>(), id);
        Some((mean_score(&scores), ends.swap_remove(0)))
    }

    /// The end of each combat sample of activating `target` (one when
    /// uncontested); none if any sample fails.
    fn tactical_ends(&self, state: &GameState, id: PlayerId, target: SystemKey) -> Option<Vec<GameState>> {
        let samples = if contested(state, id, target) { COMBAT_SAMPLES } else { 1 };
        (0..samples).map(|sample| self.play_out_end(state, id, target, target.wrapping_mul(31).wrapping_add(sample))).collect()
    }

    fn follow_up_gain(&self, end: &GameState, id: PlayerId) -> f64 {
        if end.phase != Phase::Action || end.players[&id].pools.tactic <= 0 {
            return 0.0;
        }
        let next = turn_for(end, id);
        let base = self.value(&next, id);
        let mut best = base;
        for target in tactical_targets(&next, id, self.o.targets, self.o.attacks, self.o.attack_odds, self.o.aim) {
            if let Some((score, _)) = self.simulate_tactical(&next, id, target) {
                if score > best {
                    best = score;
                }
            }
        }
        best - base
    }

    fn reply_loss(&self, end: &GameState, id: PlayerId, salt: i32) -> f64 {
        if end.phase != Phase::Action {
            return 0.0;
        }
        let base = self.value(end, id);
        let mut worst = base;
        for &opponent in &end.seating {
            if opponent == id {
                continue;
            }
            let player = &end.players[&opponent];
            if player.passed || player.eliminated || player.pools.tactic <= 0 {
                continue;
            }
            let turn = turn_for(end, opponent);
            let target = tactical_targets(&turn, opponent, REPLY_SCAN, self.o.attacks, self.o.attack_odds, self.o.aim)
                .into_iter()
                .find(|&key| holds_units_of(&turn, id, key));
            let Some(target) = target else { continue };
            if let Some(s) = self.play_out_end(&turn, opponent, target, salt + opponent * 101) {
                worst = crate::bots::value::js_min(worst, self.value(&s, id));
            }
        }
        base - worst
    }

    fn play_out_end(&self, state: &GameState, id: PlayerId, target: SystemKey, salt: i32) -> Option<GameState> {
        let current = reseeded(state, salt);
        let mut current =
            apply_action(&current, id, &GameAction::ActivateSystem { system: target, influence: None }).ok()?;
        for _ in 0..MAX_SIMULATED_STEPS {
            if current.phase == Phase::Finished {
                break;
            }
            if current.tactical.is_none() {
                break;
            }
            let who = open_prompts(&current).first().map(|p| p.player).or(current.active_player);
            let Some(who) = who else { break };
            let mut action = if who == id { self.react(&current, id, true) } else { None };
            if action.is_none() {
                action = bot_move(&current).map(|m| m.action);
            }
            let Some(action) = action else { break };
            current = match apply_action(&current, who, &action) {
                Ok(next) => next,
                Err(_) => {
                    let fallback = bot_move(&current)?;
                    apply_action(&current, fallback.player, &fallback.action).ok()?
                }
            };
        }
        Some(current)
    }

    fn trade_offer(&mut self, state: &GameState, id: PlayerId) -> Option<GameAction> {
        let mut record = self.offered.remove(&id).unwrap_or_default();
        if record.round != state.round {
            record = OfferRecord { round: state.round, partners: HashSet::new() };
        }
        let mine = state.players[&id].commodities;
        let mut chosen: Option<(PlayerId, GameAction)> = None;
        let mut top = 0.0;
        let mut own_value: Option<f64> = None;
        for &partner in &state.seating {
            if partner == id || record.partners.contains(&partner) {
                continue;
            }
            if state.traded_with.contains(&partner) {
                continue;
            }
            let theirs = state.players[&partner].commodities;
            if mine == 0 && theirs == 0 {
                continue;
            }
            let offer = GameAction::ProposeTransaction {
                to: partner,
                give: side_with_commodities(mine),
                receive: side_with_commodities(theirs),
            };
            let Ok(proposed) = apply_action(state, id, &offer) else { continue };
            let transaction = proposed.transactions.last().unwrap().id;
            let Ok(accepted) =
                apply_action(&proposed, partner, &GameAction::AnswerTransaction { transaction, accept: true })
            else {
                continue;
            };
            let before = *own_value.get_or_insert_with(|| self.value(state, id));
            let gain = self.value(&accepted, id) - before;
            let w = &self.o.weights;
            let their_gain = w.trade_good * mine as f64 - w.commodity * theirs as f64;
            if gain > top && their_gain > 0.0 {
                top = gain;
                chosen = Some((partner, offer));
            }
        }
        if let Some((partner, _)) = &chosen {
            record.partners.insert(*partner);
        }
        self.offered.insert(id, record);
        chosen.map(|c| c.1)
    }

    fn swaps_support_with(&self, state: &GameState, id: PlayerId, partner: PlayerId) -> bool {
        let vp = victory_points(state, id);
        let theirs = victory_points(state, partner);
        let holds = |who: PlayerId| state.players[&who].promissory_notes.iter().any(|n| n.id == "sftt" && n.owner == who);
        (state.round as f64 >= self.o.support_round || vp as f64 >= self.o.support_vp)
            && holds(id)
            && holds(partner)
            && theirs + 1 < state.options.victory_points
            && theirs as f64 <= vp as f64 + self.o.support_lead
    }

    fn support_offer(&mut self, state: &GameState, id: PlayerId) -> Option<GameAction> {
        let mut record = self.support_offered.remove(&id).unwrap_or_default();
        if record.round != state.round {
            record = OfferRecord { round: state.round, partners: HashSet::new() };
        }
        let mut chosen: Option<(PlayerId, GameAction)> = None;
        let mut lowest = i32::MAX;
        for &partner in &state.seating {
            if partner == id || record.partners.contains(&partner) {
                continue;
            }
            if state.players[&partner].eliminated || state.traded_with.contains(&partner) {
                continue;
            }
            if !self.swaps_support_with(state, id, partner) {
                continue;
            }
            let note = |owner: PlayerId| TransactionSide {
                trade_goods: None,
                commodities: None,
                promissory_notes: Some(vec![PromissoryNote { id: "sftt".into(), owner }]),
                relic_fragments: None,
                action_cards: None,
            };
            let offer = GameAction::ProposeTransaction { to: partner, give: note(id), receive: note(partner) };
            if apply_action(state, id, &offer).is_err() {
                continue;
            }
            let theirs = victory_points(state, partner);
            if theirs < lowest {
                lowest = theirs;
                chosen = Some((partner, offer));
            }
        }
        if let Some((partner, _)) = &chosen {
            record.partners.insert(*partner);
        }
        self.support_offered.insert(id, record);
        chosen.map(|c| c.1)
    }

    fn answer_offer(&self, state: &GameState, id: PlayerId) -> Option<GameAction> {
        let offer = state.transactions.iter().find(|t| t.to == id)?;
        let answer = |accept: bool| GameAction::AnswerTransaction { transaction: offer.id, accept };
        let gives_support = offer
            .receive
            .promissory_notes
            .as_ref()
            .is_some_and(|notes| notes.iter().any(|n| n.id == "sftt" && n.owner == id));
        if gives_support && !self.swaps_support_with(state, id, offer.from) {
            return Some(answer(false));
        }
        if !self.o.trade && !gives_support {
            return Some(answer(false));
        }
        let accepted = apply_action(state, id, &answer(true));
        if let Some(net) = self.trade_net() {
            return Some(answer(match accepted {
                Ok(next) => {
                    let shares = trade_shares(&net, &[(state, id), (&next, id)]);
                    (shares[1] - shares[0]) as f64 > self.o.trade_margin
                }
                Err(_) => false,
            }));
        }
        Some(answer(match accepted {
            Ok(next) => self.value(&next, id) > self.value(state, id),
            Err(_) => false,
        }))
    }

    /// The learned network to trade by, under `trade_net`.
    fn trade_net(&self) -> Option<Arc<ValueNet>> {
        if self.o.trade_net {
            self.o.learned.clone()
        } else {
            None
        }
    }

    /// `trade_net`'s proposal (engine-rs/TRAINING.md, "Trading"): every
    /// offer of `trade_sides` to each partner the bot may still trade with
    /// this turn, simulated as accepted. My gain is the change in my network
    /// share; the partner's, the change in theirs, valued from their seat on
    /// `public_view`s (what the bot can know of them). Offers the bot takes
    /// the one with the largest product of gains, both above `trade_margin`.
    fn net_trade_offer(&mut self, state: &GameState, id: PlayerId, net: &ValueNet) -> Option<GameAction> {
        let mut record = self.offered.remove(&id).unwrap_or_default();
        if record.round != state.round {
            record = OfferRecord { round: state.round, partners: HashSet::new() };
        }
        let mut partners: Vec<PlayerId> = Vec::new();
        let mut offers: Vec<(usize, GameAction, GameState)> = Vec::new();
        for &partner in &state.seating {
            if partner == id
                || record.partners.contains(&partner)
                || state.players[&partner].eliminated
                || state.traded_with.contains(&partner)
                || self.no_deal.get(&(id, partner)) == Some(&trade_key(state, id, partner))
            {
                continue;
            }
            let k = partners.len();
            for (give, receive) in trade_sides(state, id, partner, self.o.trade_notes) {
                let offer = GameAction::ProposeTransaction { to: partner, give, receive };
                let Ok(proposed) = apply_action(state, id, &offer) else { continue };
                let transaction = proposed.transactions.last().unwrap().id;
                let answer = GameAction::AnswerTransaction { transaction, accept: true };
                let Ok(accepted) = apply_action(&proposed, partner, &answer) else { continue };
                if accepted.players[&id].eliminated || accepted.players[&partner].eliminated {
                    continue;
                }
                offers.push((k, offer, accepted));
            }
            if offers.last().is_some_and(|o| o.0 == k) {
                partners.push(partner);
            }
        }
        let mut chosen: Option<(PlayerId, GameAction)> = None;
        if !offers.is_empty() {
            let margin = self.o.trade_margin;
            // My gains first; only offers that gain me enough are valued for the partner.
            let mut items: Vec<(&GameState, PlayerId)> = vec![(state, id)];
            items.extend(offers.iter().map(|(_, _, end)| (end, id)));
            let shares = trade_shares(net, &items);
            let mine: Vec<f64> = shares[1..].iter().map(|&s| (s - shares[0]) as f64).collect();
            let kept: Vec<usize> = (0..offers.len()).filter(|&i| mine[i] > margin).collect();
            let mut used: Vec<usize> = kept.iter().map(|&i| offers[i].0).collect();
            used.sort_unstable();
            used.dedup();
            if !kept.is_empty() {
                let befores: Vec<GameState> = used.iter().map(|&k| public_view(state, partners[k], id)).collect();
                let afters: Vec<GameState> =
                    kept.iter().map(|&i| public_view(&offers[i].2, partners[offers[i].0], id)).collect();
                let mut items: Vec<(&GameState, PlayerId)> =
                    befores.iter().zip(&used).map(|(s, &k)| (s, partners[k])).collect();
                items.extend(afters.iter().zip(&kept).map(|(s, &i)| (s, partners[offers[i].0])));
                let theirs = trade_shares(net, &items);
                let mut top = 0.0;
                for (j, &i) in kept.iter().enumerate() {
                    let (k, offer, _) = &offers[i];
                    let before = theirs[used.iter().position(|u| u == k).unwrap()];
                    let gain = (theirs[used.len() + j] - before) as f64;
                    if gain > margin && mine[i] * gain > top {
                        top = mine[i] * gain;
                        chosen = Some((partners[*k], offer.clone()));
                    }
                }
            }
        }
        for &partner in &partners {
            if chosen.as_ref().is_none_or(|c| c.0 != partner) {
                self.no_deal.insert((id, partner), trade_key(state, id, partner));
            }
        }
        if let Some((partner, _)) = &chosen {
            record.partners.insert(*partner);
        }
        self.offered.insert(id, record);
        chosen.map(|c| c.1)
    }

    /// The strategic and tactical moves of an action-phase turn, before
    /// simulation, with what `simulate_move` needs: the strategic list index
    /// (its reseed salt) or nothing for a tactical target.
    fn action_moves(&self, state: &GameState, id: PlayerId) -> Vec<(GameAction, Option<usize>)> {
        let mut moves: Vec<(GameAction, Option<usize>)> = strategic_actions(state, id, self.o.tokens, self.o.aim)
            .into_iter()
            .enumerate()
            .map(|(i, a)| (a, Some(i)))
            .collect();
        if state.players[&id].pools.tactic > 0 {
            for target in tactical_targets(state, id, self.o.targets, self.o.attacks, self.o.attack_odds, self.o.aim) {
                moves.push((GameAction::ActivateSystem { system: target, influence: None }, None));
            }
        }
        moves
    }

    /// A move's simulated end positions (one per combat sample), if legal.
    fn simulate_move(&self, state: &GameState, id: PlayerId, action: &GameAction, salt: Option<usize>) -> Option<Vec<GameState>> {
        match (action, salt) {
            (_, Some(i)) => apply_action(&reseeded(state, i as i32), id, action).ok().map(|r| vec![r]),
            (GameAction::ActivateSystem { system, .. }, None) => self.tactical_ends(state, id, *system),
            _ => None,
        }
    }

    /// The strategic and tactical candidates of an action-phase turn, each
    /// with its simulated end positions (one per combat sample).
    fn action_candidates(&self, state: &GameState, id: PlayerId) -> Vec<(GameAction, Vec<GameState>)> {
        self.action_moves(state, id)
            .into_iter()
            .filter_map(|(action, salt)| self.simulate_move(state, id, &action, salt).map(|ends| (action, ends)))
            .collect()
    }

    /// The policy network, if pruning is on.
    fn policy_net(&self) -> Option<&Arc<ValueNet>> {
        if self.o.policy_top_k == 0 {
            return None;
        }
        self.o.policy.as_ref().or(self.o.learned.as_ref().filter(|n| n.has_policy()))
    }

    /// Feature rows (policy.rs) for `actions`, the position encoded for `id`.
    fn policy_inputs(&self, state: &GameState, id: PlayerId, actions: &[(&GameAction, usize)]) -> (Encoded, Vec<f32>, Vec<i32>) {
        let ctx = policy::Context::new(state, id);
        let mut feats = Vec::with_capacity(actions.len() * policy::f_cand());
        let mut systems = Vec::with_capacity(actions.len());
        for &(a, rank) in actions {
            let (f, sys) = policy::features(&ctx, state, id, a, rank);
            feats.extend(f);
            systems.push(sys);
        }
        let mut e = Encoded::new();
        encode_with(state, id, &Shared::new(state), &mut e);
        (e, feats, systems)
    }

    /// `action_candidates`, but only the policy's top k moves that are legal
    /// (simulated in the policy's order, kept in the generators' order).
    fn pruned_candidates(&self, state: &GameState, id: PlayerId, net: &ValueNet) -> Vec<(GameAction, Vec<GameState>)> {
        let moves = self.action_moves(state, id);
        if moves.len() <= self.o.policy_top_k {
            return moves
                .into_iter()
                .filter_map(|(action, salt)| self.simulate_move(state, id, &action, salt).map(|ends| (action, ends)))
                .collect();
        }
        let ranks = move_ranks(&moves);
        let refs: Vec<(&GameAction, usize)> = moves.iter().zip(&ranks).map(|((a, _), &r)| (a, r)).collect();
        let (e, feats, systems) = self.policy_inputs(state, id, &refs);
        let logits = net.policy_logits(Inputs::from(&e), &feats, &systems);
        let mut order: Vec<usize> = (0..moves.len()).collect();
        order.sort_by(|&a, &b| logits[b].partial_cmp(&logits[a]).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(&b)));
        let mut kept: Vec<(usize, Vec<GameState>)> = Vec::new();
        for i in order {
            if kept.len() >= self.o.policy_top_k {
                break;
            }
            let (action, salt) = &moves[i];
            if let Some(ends) = self.simulate_move(state, id, action, *salt) {
                kept.push((i, ends));
            }
        }
        kept.sort_by_key(|k| k.0);
        let mut moves: Vec<Option<GameAction>> = moves.into_iter().map(|m| Some(m.0)).collect();
        kept.into_iter().map(|(i, ends)| (moves[i].take().unwrap(), ends)).collect()
    }

    /// For measurement (bin/learned): the end positions of every candidate
    /// of an action-phase turn, the current position standing for passing.
    pub fn candidate_positions(&self, state: &GameState, id: PlayerId) -> Vec<Vec<GameState>> {
        let mut out = vec![vec![state.clone()]];
        out.extend(self.action_candidates(state, id).into_iter().map(|(_, ends)| ends));
        out
    }

    fn choose_action(&mut self, state: &GameState, id: PlayerId) -> GameAction {
        if state.actions_this_turn > 0 {
            return GameAction::EndTurn;
        }
        if let Some(swap) = self.support_offer(state, id) {
            return swap;
        }
        if self.o.trade {
            let offer = match self.trade_net() {
                Some(net) => self.net_trade_offer(state, id, &net),
                None => self.trade_offer(state, id),
            };
            if let Some(offer) = offer {
                return offer;
            }
        }
        if self.o.search.is_some() && self.o.learned.is_some() {
            if let Some(action) = self.search_action(state, id) {
                return action;
            }
        }
        let must_use_card = state.players[&id].strategy_cards.iter().any(|c| !c.exhausted);
        // Every candidate's end positions (several for a tactical action
        // with combat samples), valued in one batch.
        let pending = match self.policy_net() {
            Some(net) => self.pruned_candidates(state, id, net),
            None => self.action_candidates(state, id),
        };
        let mut all: Vec<&GameState> = Vec::new();
        if !must_use_card {
            all.push(state);
        }
        all.extend(pending.iter().flat_map(|(_, ends)| ends.iter()));
        let all_scores = self.action_values(&all, id);
        // Self-play: a sample of decisions records every candidate's ends (cands.rs).
        let cand_rows = (self.o.learned.is_some() && self.o.policy_top_k == 0 && cands::sample()).then(|| {
            let mut owner: Vec<i32> = Vec::with_capacity(all.len());
            if !must_use_card {
                owner.push(0);
            }
            let first = owner.len() as i32;
            for (i, (_, ends)) in pending.iter().enumerate() {
                owner.extend(std::iter::repeat_n(first + i as i32, ends.len()));
            }
            self.candidate_rows(&all, &all_scores, &owner, id)
        });
        let mut scores = all_scores.into_iter();
        let mut candidates: Vec<Candidate> = Vec::new();
        if !must_use_card {
            candidates.push(Candidate { action: GameAction::Pass, score: scores.next().unwrap(), end: None });
        }
        for (action, mut ends) in pending {
            let own: Vec<f64> = scores.by_ref().take(ends.len()).collect();
            candidates.push(Candidate { action, score: mean_score(&own), end: Some(ends.swap_remove(0)) });
        }
        if self.o.turn_search > 0 && self.o.learned.is_some() {
            self.search_turns(state, id, &mut candidates);
        }
        if self.o.follow_up > 0.0 {
            let mut leaders: Vec<usize> = (0..candidates.len()).filter(|&i| candidates[i].end.is_some()).collect();
            leaders.sort_by(|&a, &b| sign(candidates[b].score - candidates[a].score));
            for i in leaders.into_iter().take(FOLLOW_UP_CANDIDATES) {
                let gain = self.follow_up_gain(candidates[i].end.as_ref().unwrap(), id);
                candidates[i].score += self.o.follow_up * gain;
            }
        }
        if self.o.replies > 0.0 {
            let mut leaders: Vec<usize> = (0..candidates.len()).collect();
            leaders.sort_by(|&a, &b| sign(candidates[b].score - candidates[a].score));
            for (n, i) in leaders.into_iter().take(REPLY_CANDIDATES).enumerate() {
                let loss = self.reply_loss(candidates[i].end.as_ref().unwrap_or(state), id, 7919 * (n as i32 + 1));
                candidates[i].score -= self.o.replies * loss;
            }
        }
        if let Some(turns) = self.o.lookahead.filter(|_| self.o.learned.is_some()) {
            self.look_ahead(state, id, &mut candidates, turns);
        }
        let mut best: Option<usize> = None;
        for (i, c) in candidates.iter().enumerate() {
            if best.is_none_or(|b| c.score > candidates[b].score) {
                best = Some(i);
            }
        }
        let mut chosen = best;
        if self.o.temperature > 0.0 && !candidates.is_empty() {
            let scores: Vec<f64> = candidates.iter().map(|c| c.score).collect();
            if let Some(i) = self.sample(state, &scores) {
                chosen = Some(i);
            }
        }
        if let (Some(chosen), Some(best)) = (chosen, best) {
            if candidates.len() >= 2 && self.o.learned.is_some() && self.o.policy_top_k == 0 && policy::recording() {
                self.record_decision(state, id, &candidates, chosen, best);
            }
            if let Some(rows) = cand_rows.filter(|_| candidates.len() >= 2) {
                let vp = self.o.weights.vp.abs().max(1e-9);
                cands::record(cands::Decision {
                    seat: id,
                    round: state.round,
                    ply: 0,
                    rows,
                    cand_scores: candidates.iter().map(|c| (c.score / vp) as f32).collect(),
                    chosen: chosen as i32,
                    best: best as i32,
                });
            }
        }
        chosen.map(|i| candidates.swap_remove(i).action).or_else(|| baseline_for(state, id)).unwrap_or(GameAction::Pass)
    }

    /// Candidate rows for `cands.rs`: each end position encoded for `id`,
    /// with the network's shares, `evaluate` and the blended score (in VP).
    /// `owner[k]` is the candidate index of `ends[k]`.
    fn candidate_rows(&self, ends: &[&GameState], scores: &[f64], owner: &[i32], id: PlayerId) -> Vec<cands::Row> {
        let net = self.o.learned.as_ref().expect("a learned network");
        let encoded: Vec<Encoded> = ends
            .iter()
            .map(|s| {
                let mut e = Encoded::new();
                encode_with(s, id, &Shared::new(s), &mut e);
                e
            })
            .collect();
        let outputs = net.evaluate_batch(&encoded.iter().map(Inputs::from).collect::<Vec<_>>());
        let vp = self.o.weights.vp.abs().max(1e-9);
        encoded
            .into_iter()
            .zip(outputs)
            .enumerate()
            .map(|(k, (encoded, out))| cands::Row {
                encoded,
                cand: owner[k],
                value: out.value,
                evaluate: evaluate(ends[k], id, &self.o.weights) as f32,
                score: (scores[k] / vp) as f32,
            })
            .collect()
    }

    /// Self-play: records an action choice for the policy head (policy.rs).
    fn record_decision(&self, state: &GameState, id: PlayerId, candidates: &[Candidate], chosen: usize, best: usize) {
        // Ranks as the pruned bot sees them: over every generated move, legal or not.
        let moves = self.action_moves(state, id);
        let all_ranks = move_ranks(&moves);
        let ranks: Vec<usize> = candidates
            .iter()
            .map(|c| moves.iter().position(|(a, _)| *a == c.action).map_or(0, |i| all_ranks[i]))
            .collect();
        let refs: Vec<(&GameAction, usize)> = candidates.iter().zip(&ranks).map(|(c, &r)| (&c.action, r)).collect();
        let (encoded, feats, systems) = self.policy_inputs(state, id, &refs);
        let f = policy::f_cand();
        let vp = self.o.weights.vp.abs().max(1e-9);
        policy::record(policy::Decision {
            encoded,
            seat: id,
            round: state.round,
            ply: 0,
            features: feats.chunks(f).map(|c| c.to_vec()).collect(),
            systems,
            values: candidates.iter().map(|c| (c.score / vp) as f32).collect(),
            chosen,
            best,
        });
    }

    fn pick_card(&self, state: &GameState, seat: PlayerId) -> GameAction {
        if let Some(explored) = exploration_pick(state, seat, self.o.explore_picks) {
            return GameAction::PickStrategyCard { card: explored };
        }
        let cards = available_strategy_cards(state);
        if self.o.net_cards && self.o.learned.is_some() {
            let picks = cards.into_iter().map(|card| GameAction::PickStrategyCard { card }).collect();
            return self.best(state, seat, picks, true).expect("a strategy card");
        }
        let context = self.o.card_model.as_ref().map(|m| context_of(m, &features(state, seat)));
        let faction = serde_json::to_value(state.players[&seat].faction).unwrap();
        let faction = faction.as_str().unwrap_or_default().to_string();
        let plan = if self.o.plan_cards != 0.0 { self.plans.get(&seat) } else { None };
        let mut scored: Vec<(String, f64)> = cards
            .into_iter()
            .map(|card| {
                let base = match (&self.o.card_model, &context) {
                    (Some(model), Some(context)) => card_value(
                        model,
                        context,
                        &faction,
                        &strategy_kind(&card),
                        state.strategy_card_bonus.get(&card).copied().unwrap_or(0) as f64,
                    ),
                    _ => card_preference(state, seat, &card, &self.o.cards),
                };
                let planned = match plan {
                    Some(plan) => self.o.plan_cards * plan_card_bonus(state, seat, plan, &strategy_kind(&card)),
                    None => 0.0,
                };
                let closing = if self.o.closing_cards != 0.0 {
                    self.o.closing_cards * closing_card_bonus(state, seat, &card)
                } else {
                    0.0
                };
                let score = base + planned + closing;
                (card, score)
            })
            .collect();
        scored.sort_by(|a, b| sign(b.1 - a.1));
        GameAction::PickStrategyCard { card: scored.into_iter().next().expect("a strategy card").0 }
    }
}

/// Each move's index within its generator's list: strategic moves among
/// strategic moves, tactical targets among tactical targets; 0 for passing.
fn move_ranks(moves: &[(GameAction, Option<usize>)]) -> Vec<usize> {
    let (mut strategic, mut tactical) = (0, 0);
    moves
        .iter()
        .map(|(a, _)| match a {
            GameAction::StrategicAction { .. } => {
                strategic += 1;
                strategic - 1
            }
            GameAction::ActivateSystem { .. } => {
                tactical += 1;
                tactical - 1
            }
            _ => 0,
        })
        .collect()
}

fn side_with_commodities(n: i32) -> TransactionSide {
    TransactionSide { trade_goods: None, commodities: Some(n), promissory_notes: None, relic_fragments: None, action_cards: None }
}

/// The offers `trade_net` considers from `id` to `partner`: (what `id`
/// gives, what it asks for). Commodity swaps (all or half of each side's,
/// either side possibly nothing), commodities for 1-3 trade goods and back,
/// and a Ceasefire, Political Secret or Trade Agreement of either side's own
/// colour (still held by its owner) for commodities, 1-2 trade goods, or the
/// same note of the other side. Illegal ones are dropped by the caller.
pub fn trade_sides(state: &GameState, id: PlayerId, partner: PlayerId, notes: bool) -> Vec<(TransactionSide, TransactionSide)> {
    let empty = TransactionSide { trade_goods: None, commodities: None, promissory_notes: None, relic_fragments: None, action_cards: None };
    let goods = |n: i32| TransactionSide { trade_goods: Some(n), ..empty.clone() };
    let note = |kind: &str, owner: PlayerId| TransactionSide {
        promissory_notes: Some(vec![PromissoryNote { id: kind.into(), owner }]),
        ..empty.clone()
    };
    let amounts = |n: i32| -> Vec<i32> {
        let mut v = vec![n, (n + 1) / 2];
        v.dedup();
        v.retain(|&a| a > 0);
        v
    };
    let (me, them) = (&state.players[&id], &state.players[&partner]);
    let (mine, theirs) = (amounts(me.commodities), amounts(them.commodities));
    let mut out: Vec<(TransactionSide, TransactionSide)> = Vec::new();
    let with_none = |v: &[i32]| std::iter::once(0).chain(v.iter().copied()).collect::<Vec<i32>>();
    for &a in &with_none(&mine) {
        for &b in &with_none(&theirs) {
            if a > 0 || b > 0 {
                let side = |n: i32| if n > 0 { side_with_commodities(n) } else { empty.clone() };
                out.push((side(a), side(b)));
            }
        }
    }
    for &a in &mine {
        for t in 1..=them.trade_goods.min(3) {
            out.push((side_with_commodities(a), goods(t)));
        }
    }
    for t in 1..=me.trade_goods.min(3) {
        for &b in &theirs {
            out.push((goods(t), side_with_commodities(b)));
        }
    }
    let holds_own = |who: PlayerId, kind: &str| state.players[&who].promissory_notes.iter().any(|n| n.id == kind && n.owner == who);
    for kind in TRADE_NOTES.iter().filter(|_| notes) {
        if holds_own(id, kind) {
            if let Some(&b) = theirs.first() {
                out.push((note(kind, id), side_with_commodities(b)));
            }
            for t in 1..=them.trade_goods.min(2) {
                out.push((note(kind, id), goods(t)));
            }
            if holds_own(partner, kind) {
                out.push((note(kind, id), note(kind, partner)));
            }
        }
        if holds_own(partner, kind) {
            if let Some(&a) = mine.first() {
                out.push((side_with_commodities(a), note(kind, partner)));
            }
            for t in 1..=me.trade_goods.min(2) {
                out.push((goods(t), note(kind, partner)));
            }
        }
    }
    out
}

/// What `trade_sides` depends on, with the round: while it stands, a
/// partner found not worth an offer is not valued again.
fn trade_key(state: &GameState, id: PlayerId, partner: PlayerId) -> [i32; 5] {
    let (me, them) = (&state.players[&id], &state.players[&partner]);
    [state.round, me.commodities, them.commodities, me.trade_goods.min(3), them.trade_goods.min(3)]
}

/// The promissory notes `trade_sides` offers.
const TRADE_NOTES: [&str; 3] = ["cf", "ps", "ta"];

/// `state` with what `viewer` cannot know of `seat` hidden, for valuing it
/// from `seat`'s side: `seat`'s unscored secret objectives and action cards
/// become unknown placeholders (their counts, which are public, stay), and so
/// do the promissory notes it holds of a third player's colour. The encoding
/// skips unknown objectives and cards, and counts an unknown note only in
/// its "other notes" column.
pub fn public_view(state: &GameState, seat: PlayerId, viewer: PlayerId) -> GameState {
    let mut view = state.clone();
    let player = view.players.get_mut(&seat).expect("seat exists");
    for secret in player.secret_objectives.iter_mut() {
        *secret = "hidden".into();
    }
    for card in player.action_cards.iter_mut() {
        *card = "hidden".into();
    }
    for note in player.promissory_notes.iter_mut() {
        if note.owner != seat && note.owner != viewer {
            note.id = "hidden".into();
        }
    }
    view
}

/// The learned network's result share for each (position, seat), seen from that seat.
/// Every position must be on the first one's board (a transaction changes no board).
pub fn trade_shares(net: &ValueNet, items: &[(&GameState, PlayerId)]) -> Vec<f32> {
    let Some(&(first, _)) = items.first() else { return Vec::new() };
    let board = Shared::new(first);
    let encoded: Vec<Encoded> = items
        .iter()
        .map(|&(s, seat)| {
            let mut e = Encoded::new();
            encode_with(s, seat, &Shared::on_board_of(&board, s), &mut e);
            e
        })
        .collect();
    net.evaluate_batch(&encoded.iter().map(Inputs::from).collect::<Vec<_>>()).iter().map(|o| o.value[0]).collect()
}

impl Bot for ScorerBot {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn value_estimate(&self, state: &GameState, seat: PlayerId) -> Option<f64> {
        Some(self.value(state, seat))
    }
    fn learned_net(&self) -> Option<Arc<ValueNet>> {
        self.o.learned.clone()
    }

    fn decide(&mut self, state: &GameState, seat: PlayerId) -> Option<GameAction> {
        self.update_plan(state, seat);
        let has_prompt = !open_prompts(state).is_empty();
        if !has_prompt && state.transactions.iter().any(|t| t.to == seat) {
            return self.answer_offer(state, seat);
        }
        if has_prompt || state.tactical.is_some() {
            return self.react(state, seat, false).or_else(|| baseline_for(state, seat));
        }
        if state.active_player != Some(seat) {
            return None;
        }
        if state.phase == Phase::Strategy {
            return Some(self.pick_card(state, seat));
        }
        if state.phase == Phase::Action {
            return Some(self.choose_action(state, seat));
        }
        baseline_for(state, seat)
    }
}

/// The mean of a candidate's sample scores, summed in order as the
/// TypeScript bot does.
fn mean_score(scores: &[f64]) -> f64 {
    let mut total = 0.0;
    for &s in scores {
        total += s;
    }
    total / scores.len() as f64
}

fn vote_outcomes(state: &GameState, id: PlayerId, card: &str) -> Vec<String> {
    let outcomes = agenda_outcomes(state, card);
    if outcomes.len() <= MAX_VOTE_OUTCOMES {
        return outcomes;
    }
    let worth = |name: &str| planet_resources(state, name) + planet_influence(state, name);
    let planets: Vec<&String> = outcomes.iter().filter(|o| state.planets.contains_key(o.as_str())).collect();
    let mut mine: Vec<&String> = planets.iter().copied().filter(|n| state.planets[n.as_str()].controller == Some(id)).collect();
    mine.sort_by(|a, b| worth(b).cmp(&worth(a)));
    let mut theirs: Vec<&String> =
        planets.iter().copied().filter(|n| state.planets[n.as_str()].controller != Some(id)).collect();
    theirs.sort_by(|a, b| worth(b).cmp(&worth(a)));
    mine.into_iter()
        .take(MAX_VOTE_OUTCOMES / 2)
        .chain(theirs.into_iter().take(MAX_VOTE_OUTCOMES / 2))
        .cloned()
        .collect()
}

fn choose_secret(state: &GameState, id: PlayerId, options: &[String]) -> Option<String> {
    let mut sorted = options.to_vec();
    sorted.sort_by(|a, b| sign(secret_score(state, id, b) - secret_score(state, id, a)));
    sorted.into_iter().next()
}

fn secret_score(state: &GameState, id: PlayerId, objective: &str) -> f64 {
    let progress = objective_progress(state, id, objective);
    (if objectives_by_id().get(objective).is_some_and(|d| d.phase == ObjectivePhase::Status) { 1.0 } else { 0.0 })
        + progress.map_or(0.0, |p| crate::bots::value::js_min(1.0, p.have as f64 / p.need as f64))
}
