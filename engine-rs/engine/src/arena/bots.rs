//! Port of app/game/arena/bots.ts: the players the arena can seat.
use crate::actions::GameAction;
use crate::bots::cards::models::card_model_named;
use crate::bots::net::models::network_named;
use crate::learn::net::value_net_named;
use crate::bots::plans::CARD_KINDS;
use crate::bots::scorer::{default_scorer, ScorerBot};
use crate::bots::value::{HAND_WEIGHTS, WEIGHT_KEYS};
use crate::engine::apply_action;
use crate::engine::testing::bot_move;
use crate::state::{GameState, PlayerId};

/// A player the arena can seat. `decide` is asked for a move whenever the
/// game is waiting on `seat`; nothing, or a move the rules reject, makes the
/// arena play the engine's baseline move instead. Synchronous here.
pub trait Bot: Send {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn decide(&mut self, state: &GameState, seat: PlayerId) -> Option<GameAction>;
    /// The bot's own value of a position for `seat`, if it has one (Rust
    /// only, for self-play labels).
    fn value_estimate(&self, _state: &GameState, _seat: PlayerId) -> Option<f64> {
        None
    }
    /// The learned value network the bot plays with, if any (self-play
    /// records its outputs as `value_now`).
    fn learned_net(&self) -> Option<std::sync::Arc<crate::learn::net::ValueNet>> {
        None
    }
}

/// The engine's own test bot.
pub struct Baseline;

impl Bot for Baseline {
    fn name(&self) -> &str {
        "baseline"
    }
    fn description(&self) -> &str {
        "The engine's test bot (botMove): random targets, never builds."
    }
    fn decide(&mut self, state: &GameState, seat: PlayerId) -> Option<GameAction> {
        bot_move(state).filter(|m| m.player == seat).map(|m| m.action)
    }
}

/// Baseline, but passes instead of activating systems whenever it may.
pub struct Passive;

impl Bot for Passive {
    fn name(&self) -> &str {
        "passive"
    }
    fn description(&self) -> &str {
        "Baseline, but passes instead of activating systems whenever it may."
    }
    fn decide(&mut self, state: &GameState, seat: PlayerId) -> Option<GameAction> {
        let action = Baseline.decide(state, seat);
        if !matches!(action, Some(GameAction::ActivateSystem { .. })) {
            return action;
        }
        if apply_action(state, seat, &GameAction::Pass).is_ok() {
            Some(GameAction::Pass)
        } else {
            action
        }
    }
}

/// JavaScript's `String(number)` for the weights in the presets.
fn js_number(v: f64) -> String {
    format!("{v}")
}

/// `PRESETS[name]`.
pub fn preset(name: &str) -> Option<String> {
    let hand = || {
        let mut parts = vec![
            "net=none,netShare=1,attackOdds=0.6,fleet=4,strategy=1,planCards=0,supportRound=99,supportVp=99,aim=0"
                .to_string(),
        ];
        for key in WEIGHT_KEYS {
            parts.push(format!("{key}={}", js_number(HAND_WEIGHTS.get(key).unwrap())));
        }
        parts.join(",")
    };
    match name {
        "hand" => Some(hand()),
        "v4" => Some(format!("{},net=v4-td-large,netShare=0.5", hand())),
        // Rust only: the strongest bot, the learned network alone with the
        // turn search. Its model is the one committed in learn/models
        // (TRAINING.md, "The committed model"); a new best replaces both.
        "best" => Some(
            "learned=mvf-003,netShare=0.527,learnedScale=18.30,netOnly=1,netCards=1,tradeNet=1,tradeNotes=0,tradeMargin=0,turnSearch=20"
                .to_string(),
        ),
        _ => None,
    }
}

/// JavaScript's `Number(string)`, for the forms settings use.
fn js_number_of(raw: Option<&str>) -> f64 {
    let Some(raw) = raw else { return f64::NAN };
    let t = raw.trim();
    if t.is_empty() {
        return 0.0;
    }
    if t.chars().any(|c| c.is_ascii_alphabetic() && c != 'e' && c != 'E') {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

const NUMERIC_OPTIONS: [&str; 25] = [
    "targets",
    "attacks",
    "attackOdds",
    "followUp",
    "netShare",
    "explorePicks",
    "plan",
    "planCards",
    "replies",
    "supportRound",
    "supportVp",
    "supportLead",
    "aim",
    "closingCards",
    "temperature",
    "learnedScale",
    "tradeMargin",
    "search",
    "searchC",
    "lookahead",
    "lookaheadTop",
    "replyK",
    "turnSearch",
    "turnFleets",
    "turnSamples",
];

/// A bot by name, as `botNamed`: "baseline", "passive", "scorer", a preset
/// ("hand", "v4", Rust-only "best", optionally ":<settings>"), or
/// "scorer:<key>=<value>,...".
/// Rust only: `learned=<model>` (engine-rs/learn/models/<model>.safetensors)
/// values positions with the learned network instead of `net`, blended by
/// `netShare`, scaled by `learnedScale` (ScorerOptions::learned);
/// `policyTopK=k` with `policy=<model>` simulates only the policy head's top
/// k candidates of the action choice (ScorerOptions::policy_top_k).
/// Unknown names and bad settings panic with the TypeScript's message.
/// The scorer bot a name describes (`scorer`, `scorer:<settings>`, or a
/// preset), if it is one.
pub fn scorer_bot(name: &str) -> Option<ScorerBot> {
    let mut name = name.to_string();
    let parts: Vec<&str> = name.split(':').collect();
    if let Some(p) = preset(parts[0]) {
        let extra = parts.get(1).filter(|e| !e.is_empty()).map(|e| format!(",{e}")).unwrap_or_default();
        name = format!("scorer:{p}{extra}");
    }
    let parts: Vec<&str> = name.split(':').collect();
    let (base, overrides) = (parts[0], parts.get(1).copied().unwrap_or(""));
    if base == "scorer" && !overrides.is_empty() {
        let mut options = default_scorer();
        let mut weights = crate::bots::value::DEFAULT_WEIGHTS;
        for pair in overrides.split(',') {
            let kv: Vec<&str> = pair.split('=').collect();
            let (key, raw) = (kv[0], kv.get(1).copied());
            if key == "net" {
                options.network = match raw {
                    Some("none") => None,
                    _ => Some(network_named(raw.unwrap_or("undefined"))),
                };
                continue;
            }
            if key == "learned" {
                options.learned = match raw {
                    Some("none") => None,
                    _ => Some(value_net_named(raw.unwrap_or("undefined"))),
                };
                continue;
            }
            if key == "policy" {
                options.policy = match raw {
                    Some("none") => None,
                    _ => {
                        let net = value_net_named(raw.unwrap_or("undefined"));
                        assert!(net.has_policy(), "Model {} has no policy head.", net.name);
                        Some(net)
                    }
                };
                continue;
            }
            if key == "policyTopK" {
                let k = js_number_of(raw);
                if !(k.is_finite() && k >= 0.0) {
                    panic!("Bad scorer setting \"{pair}\".");
                }
                options.policy_top_k = k as usize;
                continue;
            }
            if key == "cards" {
                options.card_model = Some(card_model_named(raw.unwrap_or("undefined")));
                continue;
            }
            let value = js_number_of(raw);
            if !value.is_finite() {
                panic!("Bad scorer setting \"{pair}\".");
            }
            if let Some(w) = weights.get_mut(key) {
                *w = value;
            } else if NUMERIC_OPTIONS.contains(&key) {
                let o = &mut options;
                match key {
                    "targets" => o.targets = value as i32,
                    "attacks" => o.attacks = value as i32,
                    "attackOdds" => o.attack_odds = value,
                    "followUp" => o.follow_up = value,
                    "netShare" => o.net_share = value,
                    "explorePicks" => o.explore_picks = value,
                    "plan" => o.plan = value,
                    "planCards" => o.plan_cards = value,
                    "replies" => o.replies = value,
                    "supportRound" => o.support_round = value,
                    "supportVp" => o.support_vp = value,
                    "supportLead" => o.support_lead = value,
                    "aim" => o.aim = value,
                    "closingCards" => o.closing_cards = value,
                    "temperature" => o.temperature = value,
                    "learnedScale" => o.learned_scale = value,
                    "tradeMargin" => o.trade_margin = value,
                    "search" => o.search = Some(value.max(0.0) as usize),
                    "searchC" => o.search_c = value,
                    "lookahead" => o.lookahead = Some(value.max(0.0) as usize),
                    "lookaheadTop" => o.lookahead_top = value.max(1.0) as usize,
                    "replyK" => o.reply_k = value.max(0.0) as usize,
                    "turnSearch" => o.turn_search = value.max(0.0) as usize,
                    "turnFleets" => o.turn_fleets = value.max(1.0) as usize,
                    "turnSamples" => o.turn_samples = value.max(1.0) as i32,
                    _ => unreachable!(),
                }
            } else if matches!(key, "retreat" | "vote" | "trade" | "tradeNet" | "tradeNotes" | "netCards" | "moveHead" | "netOnly" | "turnSingle" | "planCosts" | "planResearch") {
                let on = value != 0.0;
                match key {
                    "retreat" => options.retreat = on,
                    "vote" => options.vote = on,
                    "trade" => options.trade = on,
                    "tradeNet" => options.trade_net = on,
                    "tradeNotes" => options.trade_notes = on,
                    "netCards" => options.net_cards = on,
                    "moveHead" => options.move_head = on,
                    "netOnly" => options.net_only = on,
                    "turnSingle" => options.turn_single = on,
                    "planCosts" => options.plan_costs = on,
                    _ => options.plan_research = on,
                }
            } else if CARD_KINDS.contains(&key) {
                options.cards.0.insert(key.to_string(), value);
            } else if key == "fleet" {
                options.tokens.fleet = value;
            } else if key == "strategy" {
                options.tokens.strategy = value;
            } else {
                panic!("Unknown scorer setting \"{key}\".");
            }
        }
        options.weights = weights;
        if options.policy_top_k > 0
            && options.policy.is_none()
            && !options.learned.as_ref().is_some_and(|n| n.has_policy())
        {
            panic!("policyTopK needs policy=<model>, or a learned model with a policy head.");
        }
        return Some(ScorerBot::new(&name, &format!("The scorer with {overrides}."), options));
    }
    (name == "scorer").then(|| {
        ScorerBot::new(
            "scorer",
            "Simulates each candidate action one step ahead and takes the best by a weighted value function.",
            default_scorer(),
        )
    })
}

pub fn bot_named(name: &str) -> Box<dyn Bot> {
    if let Some(bot) = scorer_bot(name) {
        return Box::new(bot);
    }
    match name {
        "baseline" => Box::new(Baseline),
        "passive" => Box::new(Passive),
        _ => panic!("Unknown bot \"{name}\". Known bots: baseline, passive, scorer, or scorer:<setting>=<value>,..."),
    }
}
