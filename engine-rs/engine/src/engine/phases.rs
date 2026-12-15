//! Port of app/game/engine/phases.ts.
use crate::actions::ObjectivePayment;
use crate::data::{strategy_cards_by_id, ObjectivePhase};
use crate::engine::agenda::apply_next_strategy_effects;
use crate::engine::control::{finish_game, victory_points};
use crate::engine::effects::helpers::achieve;
use crate::engine::events::{after_gaining_trade_goods, start_turn, status_end_effects};
use crate::engine::helpers::{
    active_players, ask, clockwise_from, draw_action_cards, ensure, has_tech, initiative_order, log, player_name,
    player_of, plural, LogExtra, NewPrompt,
};
use crate::engine::leaders::{ready_leader, unlock_commander};
use crate::engine::objectives::{require_objective_phase, score_objective};
use crate::engine::reactions::{open_window, owns_ability};
use crate::engine::strategic::set_pools;
use crate::engine::Result;
use crate::state::{
    CommandPools, Disgraced, FactionId, GameState, HeldStrategyCard, LastPick, Phase, PlayerId, PromptBody,
    StatusStep, WindowContext, WindowId,
};

pub use crate::engine::agenda::{cast_votes, continue_agenda_phase, resolve_agenda, start_agenda_phase};

/// Extreme Duress: a player whose next action is not strategic discards their
/// action cards and hands over their trade goods. `strategic` is false in the
/// usual call.
pub fn break_duress(state: &mut GameState, id: PlayerId, strategic: bool) {
    let Some(duress) = state.duress.clone() else { return };
    if duress.player != id {
        return;
    }
    state.duress = None;
    if strategic {
        return;
    }
    let player = state.players.get_mut(&id).expect("player exists");
    let cards = std::mem::take(&mut player.action_cards);
    let trade_goods = player.trade_goods;
    let name = player.name.clone();
    state.decks.action_cards.discard.extend(cards);
    state.players.get_mut(&duress.by).expect("player exists").trade_goods += trade_goods;
    log(
        state,
        format!("Extreme Duress: {name} discarded their action cards and gave up {trade_goods} trade goods."),
        LogExtra::player(id),
    );
    state.players.get_mut(&id).expect("player exists").trade_goods = 0;
}

// --- Strategy phase ---------------------------------------------------------

/// Three- and four-player games give everyone two strategy cards.
pub fn cards_per_player(state: &GameState) -> i32 {
    if state.seating.len() <= 4 {
        2
    } else {
        1
    }
}

pub fn start_strategy_phase(state: &mut GameState) -> Result<()> {
    state.phase = Phase::Strategy;
    state.tactical = None;
    state.strategic = None;
    state.agenda = None;
    state.status_step = None;
    state.zero_token = None;
    state.last_pick = None;
    state.disgraced = None;
    state.strategy_ending = Some(false);
    for id in state.seating.clone() {
        let player = state.players.get_mut(&id).expect("seated player");
        // Political Stability keeps last round's cards, ready to use again.
        if player.keeps_strategy_cards == Some(true) {
            for card in &mut player.strategy_cards {
                card.exhausted = false;
            }
        } else {
            player.strategy_cards = Vec::new();
        }
        player.passed = player.eliminated;
        player.used = Some(Vec::new());
    }
    let text = format!("Round {}: strategy phase.", state.round);
    log(state, text, LogExtra::default());
    apply_next_strategy_effects(state);
    // Council Patronage
    for id in active_players(state) {
        if !owns_ability(state, id, "council_patronage") {
            continue;
        }
        let player = state.players.get_mut(&id).expect("seated player");
        player.commodities = player.commodity_limit;
        player.trade_goods += 1;
        let name = player.name.clone();
        log(
            state,
            format!("Council Patronage: {name} replenished commodities and gained 1 trade good."),
            LogExtra::player(id),
        );
    }
    let Some(first) = next_picker(state) else {
        return end_strategy_phase(state);
    };
    state.active_player = Some(first);
    let players = clockwise_from(state, state.speaker);
    open_window(state, WindowId::StrategyStart, WindowContext::default(), Some(players), None);
    Ok(())
}

pub fn available_strategy_cards(state: &GameState) -> Vec<String> {
    let taken: Vec<&String> =
        state.seating.iter().flat_map(|id| state.players[id].strategy_cards.iter().map(|c| &c.id)).collect();
    state.strategy_cards.iter().filter(|card| !taken.contains(card)).cloned().collect()
}

/// The next player to choose a strategy card, in speaker order.
fn next_picker(state: &GameState) -> Option<PlayerId> {
    let order = clockwise_from(state, state.speaker);
    let per_player = cards_per_player(state);
    (1..=per_player)
        .flat_map(|round| {
            order.iter().copied().filter(move |p| {
                let player = &state.players[p];
                player.keeps_strategy_cards != Some(true) && (player.strategy_cards.len() as i32) < round
            })
        })
        .next()
}

pub fn pick_strategy_card(state: &mut GameState, id: PlayerId, card: &str) -> Result<()> {
    ensure(state.phase == Phase::Strategy, "It is not the strategy phase.")?;
    ensure(state.prompts.is_empty(), "Other players still have decisions to make.")?;
    ensure(
        !state.strategy_ending.unwrap_or(false) && state.last_pick.is_none() && state.active_player == Some(id),
        "It is not your turn to choose.",
    )?;
    let available = available_strategy_cards(state);
    ensure(available.iter().any(|c| c == card), "That strategy card is not available.")?;
    ensure(
        !(state.disgraced.as_ref().is_some_and(|d| d.player == id && d.card == card) && available.len() > 1),
        "Public Disgrace: choose a different strategy card.",
    )?;
    player_of(state, id)?;
    let bonus = state.strategy_card_bonus.get(card).copied().unwrap_or(0);
    let player = state.players.get_mut(&id).expect("player exists");
    player.strategy_cards.push(HeldStrategyCard { id: card.to_string(), exhausted: false });
    player.trade_goods += bonus;
    let name = player.name.clone();
    state.strategy_card_bonus.shift_remove(card);
    log(
        state,
        format!(
            "{name} chose {}{}.",
            strategy_cards_by_id()[card].name,
            if bonus > 0 { format!(" and gained {}", plural(bonus, "trade good")) } else { String::new() }
        ),
        LogExtra::player(id),
    );
    state.last_pick = Some(LastPick { player: id, card: card.to_string(), bonus });
    let others: Vec<PlayerId> = clockwise_from(state, id).into_iter().filter(|&other| other != id).collect();
    open_window(
        state,
        WindowId::AfterPickStrategyCard,
        WindowContext { player: Some(id), card: Some(card.to_string()), ..Default::default() },
        Some(others),
        None,
    );
    Ok(())
}

/// Takes back the last strategy card chosen (Public Disgrace).
pub fn undo_last_pick(state: &mut GameState) {
    let Some(pick) = state.last_pick.clone() else { return };
    let player = state.players.get_mut(&pick.player).expect("player exists");
    player.strategy_cards.retain(|c| c.id != pick.card);
    player.trade_goods -= pick.bonus;
    if pick.bonus > 0 {
        state.strategy_card_bonus.insert(pick.card.clone(), pick.bonus);
    }
    state.last_pick = None;
    state.disgraced = Some(Disgraced { player: pick.player, card: pick.card });
    state.active_player = Some(pick.player);
}

fn finish_pick(state: &mut GameState) {
    let pick = state.last_pick.take().expect("a pick to finish");
    if pick.bonus > 0 {
        after_gaining_trade_goods(state, pick.player, None);
    }
    if let Some(next) = next_picker(state) {
        state.active_player = Some(next);
        return;
    }
    for unpicked in available_strategy_cards(state) {
        let bonus = state.strategy_card_bonus.get(&unpicked).copied().unwrap_or(0) + 1;
        state.strategy_card_bonus.insert(unpicked, bonus);
    }
    state.strategy_ending = Some(true);
    state.active_player = None;
    let players = clockwise_from(state, state.speaker);
    open_window(state, WindowId::StrategyEnd, WindowContext::default(), Some(players), None);
}

fn end_strategy_phase(state: &mut GameState) -> Result<()> {
    state.strategy_ending = Some(false);
    state.disgraced = None;
    // Telepathic: the Naalu go first unless they gave the token away.
    let naalu = state.seating.iter().copied().find(|id| {
        let player = &state.players[id];
        !player.eliminated
            && owns_ability(state, *id, "telepathic")
            && !player.used.as_ref().is_some_and(|u| u.iter().any(|x| x == "telepathic"))
    });
    if let (None, Some(naalu)) = (state.zero_token, naalu) {
        state.zero_token = Some(naalu);
        let text = format!("{} placed the \"0\" token on their strategy card.", player_name(state, naalu));
        log(state, text, LogExtra::player(naalu));
    }
    for id in state.seating.clone() {
        state.players.get_mut(&id).expect("seated player").keeps_strategy_cards = None;
    }
    start_action_phase(state)
}

/// Moves the strategy phase on once nobody is still deciding.
pub fn continue_strategy_phase(state: &mut GameState) -> Result<bool> {
    if state.phase != Phase::Strategy {
        return Ok(false);
    }
    if state.last_pick.is_some() {
        finish_pick(state);
        return Ok(true);
    }
    if state.strategy_ending == Some(true) {
        end_strategy_phase(state)?;
        return Ok(true);
    }
    Ok(false)
}

// --- Action phase -----------------------------------------------------------

pub fn start_action_phase(state: &mut GameState) -> Result<()> {
    state.phase = Phase::Action;
    state.actions_this_turn = 0;
    state.traded_with = Vec::new();
    state.active_player = initiative_order(state).first().copied();
    let text = format!("Round {}: action phase.", state.round);
    log(state, text, LogExtra::default());
    // `startTurn(state, state.activePlayer)`: there is always a player left.
    let active = state.active_player.expect("an active player");
    start_turn(state, active)
}

pub fn actions_allowed(state: &GameState, id: PlayerId) -> i32 {
    if has_tech(state, id, &["fl"]) {
        2
    } else {
        1
    }
}

pub fn require_turn(state: &GameState, id: PlayerId) -> Result<()> {
    ensure(state.phase == Phase::Action, "It is not the action phase.")?;
    ensure(state.active_player == Some(id), "It is not your turn.")?;
    ensure(!state.players[&id].passed, "You have already passed.")
}

pub fn require_action(state: &GameState, id: PlayerId) -> Result<()> {
    require_turn(state, id)?;
    ensure(
        state.tactical.is_none() && state.strategic.is_none() && state.queued_strategic.is_none(),
        "Finish the action in progress first.",
    )?;
    ensure(state.prompts.is_empty(), "Other players still have decisions to make.")?;
    ensure(state.actions_this_turn < actions_allowed(state, id), "You have already taken your action this turn.")
}

/// Ends a player's turn at once, as Nullification Field does.
pub fn end_turn_now(state: &mut GameState, id: PlayerId) -> Result<()> {
    state.tactical = None;
    state.strategic = None;
    next_turn(state, id)
}

fn next_turn(state: &mut GameState, from: PlayerId) -> Result<()> {
    let order = initiative_order(state);
    // `order.indexOf(from)` is -1 when `from` is not in the order.
    let start = order.iter().position(|&id| id == from).map_or(-1, |i| i as i64);
    let split = (start + 1) as usize;
    let rotation: Vec<PlayerId> = order[split..].iter().chain(order[..split].iter()).copied().collect();
    let mut next = rotation.iter().copied().find(|id| !state.players[id].passed);
    // Crisis: the next player's turn is skipped.
    if let (Some(true), Some(skipped)) = (state.skip_turn, next) {
        state.skip_turn = None;
        let after = rotation.iter().copied().find(|&id| !state.players[&id].passed && id != skipped);
        log(state, format!("{}'s turn is skipped.", player_name(state, skipped)), LogExtra::default());
        if after.is_some() {
            next = after;
        }
    }
    state.actions_this_turn = 0;
    state.traded_with = Vec::new();
    for id in state.seating.clone() {
        state.players.get_mut(&id).expect("seated player").achievements = None;
    }
    let Some(next) = next else {
        start_status_phase(state);
        return Ok(());
    };
    state.active_player = Some(next);
    start_turn(state, next)
}

pub fn end_turn(state: &mut GameState, id: PlayerId) -> Result<()> {
    require_turn(state, id)?;
    ensure(state.tactical.is_none() && state.strategic.is_none(), "Finish the action in progress first.")?;
    ensure(state.prompts.is_empty(), "Other players still have decisions to make.")?;
    ensure(state.actions_this_turn > 0, "Take an action or pass.")?;
    begin_turn_end(state, id);
    Ok(())
}

/// Offers end-of-turn abilities; the next turn starts once they are settled.
fn begin_turn_end(state: &mut GameState, id: PlayerId) {
    state.turn_ending = Some(id);
    let players = clockwise_from(state, id);
    open_window(state, WindowId::TurnEnd, WindowContext { player: Some(id), ..Default::default() }, Some(players), None);
}

/// Moves on to the next turn once end-of-turn abilities are settled.
pub fn continue_turn_end(state: &mut GameState) -> Result<bool> {
    let Some(id) = state.turn_ending else { return Ok(false) };
    if state.phase != Phase::Action {
        return Ok(false);
    }
    state.turn_ending = None;
    next_turn(state, id)?;
    Ok(true)
}

pub fn pass(state: &mut GameState, id: PlayerId) -> Result<()> {
    require_turn(state, id)?;
    ensure(
        state.tactical.is_none() && state.strategic.is_none() && state.prompts.is_empty(),
        "Finish the action in progress first.",
    )?;
    ensure(state.actions_this_turn == 0, "You have already taken an action this turn.")?;
    let player = player_of(state, id)?;
    ensure(
        player.strategy_cards.iter().all(|card| card.exhausted),
        "You must use your strategy card before you can pass.",
    )?;
    let player = state.players.get_mut(&id).expect("player exists");
    player.passed = true;
    let name = player.name.clone();
    let faction = player.faction;
    log(state, format!("{name} passed."), LogExtra::player(id));
    break_duress(state, id, false);
    // Prove Endurance: the last player to pass.
    if active_players(state).iter().all(|other| state.players[other].passed) {
        achieve(state, id, "pe")?;
        // Watchful Ojz unlocks for the last to pass.
        if faction == FactionId::Ralnel {
            unlock_commander(state, id);
        }
    }
    begin_turn_end(state, id);
    Ok(())
}

// --- Status phase -----------------------------------------------------------

pub fn start_status_phase(state: &mut GameState) {
    state.phase = Phase::Status;
    state.active_player = None;
    state.status_step = Some(StatusStep::Score);
    let text = format!("Round {}: status phase.", state.round);
    log(state, text, LogExtra::default());
    // Scoring happens in initiative order, one player at a time.
    for id in initiative_order(state).into_iter().rev() {
        ask(state, vec![NewPrompt::new(id, PromptBody::ScoreObjectives {})]);
    }
    let players = initiative_order(state);
    open_window(state, WindowId::StatusStart, WindowContext::default(), Some(players), None);
}

pub fn score_status_objectives(
    state: &mut GameState,
    id: PlayerId,
    public_objective: Option<&str>,
    secret_objective: Option<&str>,
    payment: Option<&ObjectivePayment>,
    secret_payment: Option<&ObjectivePayment>,
) -> Result<()> {
    // Empty strings are falsy in the TypeScript.
    let public_objective = public_objective.filter(|o| !o.is_empty());
    let secret_objective = secret_objective.filter(|o| !o.is_empty());
    if let Some(public) = public_objective {
        require_objective_phase(public, ObjectivePhase::Status)?;
        ensure(state.public_objectives.iter().any(|o| o.id == public), "That is not a public objective.")?;
        score_objective(state, id, public, payment)?;
    }
    if let Some(secret) = secret_objective.filter(|_| state.phase != Phase::Finished) {
        require_objective_phase(secret, ObjectivePhase::Status)?;
        ensure(
            state.players[&id].secret_objectives.iter().any(|o| o == secret),
            "That is not one of your secret objectives.",
        )?;
        let pay_with = if public_objective.is_some() { secret_payment } else { secret_payment.or(payment) };
        score_objective(state, id, secret, pay_with)?;
    }
    if public_objective.is_none() && secret_objective.is_none() {
        log(state, format!("{} scored no objectives.", player_name(state, id)), LogExtra::player(id));
    }
    Ok(())
}

/// Steps 2 to 5 of the status phase, up to redistributing command tokens.
pub fn continue_status_phase(state: &mut GameState) -> Result<bool> {
    if state.phase != Phase::Status {
        return Ok(false);
    }

    if state.status_step == Some(StatusStep::Score) {
        let Some(next) = state.public_objectives.iter().position(|o| !o.revealed) else {
            // Nothing left to reveal: the game ends (LRR 61.15).
            let mut order = initiative_order(state);
            order.sort_by(|&a, &b| victory_points(state, b).cmp(&victory_points(state, a)));
            finish_game(state, order[0]);
            return Ok(true);
        };
        state.public_objectives[next].revealed = true;
        log(state, "A new public objective was revealed.", LogExtra::default());

        for id in initiative_order(state) {
            let count = if has_tech(state, id, &["nm"]) { 2 } else { 1 };
            draw_action_cards(state, id, count)?;
        }
        for system in state.systems.values_mut() {
            system.command_tokens = Vec::new();
        }
        state.status_step = Some(StatusStep::Redistribute);
        let prompts = std::mem::take(&mut state.prompts);
        let asks: Vec<NewPrompt> = active_players(state)
            .into_iter()
            .map(|id| {
                let gained = (if has_tech(state, id, &["hm"]) { 3 } else { 2 })
                    // Versatile
                    + i32::from(owns_ability(state, id, "versatile"));
                NewPrompt::new(id, PromptBody::Redistribute { gained })
            })
            .collect();
        ask(state, asks);
        // Hands over the limit are trimmed before tokens are dealt with.
        let asked = std::mem::take(&mut state.prompts);
        state.prompts = prompts;
        state.prompts.extend(asked);
        let players = initiative_order(state);
        open_window(state, WindowId::GainStatusTokens, WindowContext::default(), Some(players), None);
        return Ok(true);
    }

    if state.status_step == Some(StatusStep::Redistribute) {
        for id in state.seating.clone() {
            let player = state.players.get_mut(&id).expect("seated player");
            player.exhausted_technologies = Vec::new();
            player.exhausted_relics = Vec::new();
            if let Some(breakthrough) = player.breakthrough.as_mut() {
                breakthrough.exhausted = false;
            }
            let leaders: Vec<String> = player.leaders.iter().map(|l| l.id.clone()).collect();
            for leader in leaders {
                ready_leader(state, id, &leader);
            }
        }
        for planet in state.planets.values_mut() {
            planet.exhausted = false;
            planet.legendary_exhausted = Some(false);
            for group in planet.units.values_mut() {
                for stack in group.values_mut() {
                    stack.damaged = 0;
                }
            }
        }
        for system in state.systems.values_mut() {
            for group in system.space.values_mut() {
                for stack in group.values_mut() {
                    stack.damaged = 0;
                }
            }
        }
        state.status_step = Some(StatusStep::Return);
        let players = initiative_order(state);
        open_window(state, WindowId::ReturnStrategyCards, WindowContext::default(), Some(players), None);
        return Ok(true);
    }

    if state.status_step == Some(StatusStep::Return) {
        for id in state.seating.clone() {
            let player = state.players.get_mut(&id).expect("seated player");
            if player.keeps_strategy_cards != Some(true) {
                player.strategy_cards = Vec::new();
            }
            player.passed = player.eliminated;
        }
        state.status_step = Some(StatusStep::End);
        for loan in state.borrowed_technologies.clone().unwrap_or_default() {
            let player = state.players.get_mut(&loan.player).expect("player exists");
            player.technologies.retain(|t| *t != loan.technology);
        }
        state.borrowed_technologies = None;
        state.severed = None;
        status_end_effects(state)?;
        let players = initiative_order(state);
        open_window(state, WindowId::StatusEnd, WindowContext::default(), Some(players), None);
        return Ok(true);
    }

    if state.status_step == Some(StatusStep::End) {
        state.status_step = None;
        if state.custodians {
            state.round += 1;
            start_strategy_phase(state)?;
        } else {
            start_agenda_phase(state);
        }
        return Ok(true);
    }
    Ok(false)
}

pub fn redistribute(state: &mut GameState, id: PlayerId, gained: i32, pools: &CommandPools) -> Result<()> {
    let received = set_pools(state, id, pools, gained)?;
    let text = format!(
        "{} gained {} and set their pools to {}/{}/{}.",
        player_name(state, id),
        plural(received, "command token"),
        pools.tactic,
        pools.fleet,
        pools.strategy
    );
    log(state, text, LogExtra::player(id));
    Ok(())
}

// --- Agenda phase -----------------------------------------------------------
// `agendaOutcomes`, `castVotes`, `continueAgendaPhase`, `resolveAgenda`,
// `startAgendaPhase` and `tallyVotes` are re-exported from agenda.ts; the
// ones the engine calls through here are re-exported above.
