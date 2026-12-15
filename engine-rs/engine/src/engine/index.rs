//! Port of app/game/engine/index.ts: the action dispatcher, and carrying the
//! game forward between decisions.
use indexmap::IndexSet;

use crate::actions::{AbilitySource, ExhaustableKind, GameAction};
use crate::data::{action_cards_by_id, leaders_by_id, objectives_by_id, technologies_by_id, ObjectiveKind, ObjectivePhase};
use crate::engine::adjust::adjust;
use crate::engine::agenda::CastVotesOptions;
use crate::engine::combat::apply_hits;
use crate::engine::helpers::{
    ask, ensure, fail, log, player_of, secret_objective_limit, shuffle, take_prompt, LogExtra, NewPrompt,
};
use crate::engine::leaders::check_commander_unlocks;
use crate::engine::objectives::{require_objective_phase, score_achievements, score_objective};
use crate::engine::phases::{
    cast_votes, continue_agenda_phase, continue_status_phase, continue_strategy_phase, continue_turn_end, end_turn,
    pass, pick_strategy_card, redistribute, require_action, resolve_agenda, score_status_objectives,
    start_strategy_phase,
};
use crate::engine::reactions::{answer_effect, effect_for, open_window, pass_window, play_reaction, resolve_pending};
use crate::engine::setup::{ask_keleres_starting_tech, place_starting_units};
use crate::engine::strategic::{begin_strategic_action, continue_queued_strategic, finish_strategic, order_agendas, resolve_secondary};
use crate::engine::tactical::{
    activate_system, announce_retreat, bombard, commit_ground_forces, continue_tactical, fire_space_cannon,
    move_ships, produce_units, ActivateOptions,
};
use crate::engine::technology::research;
use crate::engine::transactions::{answer_transaction, play_promissory_note, propose_transaction, return_promissory_note};
use crate::engine::Result;
use crate::state::{
    GameState, LeaderStatus, LeaderType, Phase, PlayerId, PromissoryNote, PromptBody, Reaction, WindowContext,
    WindowId,
};

/// Guards against a rules bug spinning the engine forever.
const MAX_AUTOMATIC_STEPS: usize = 200;

/// Carries the game forward through everything that needs no decision,
/// stopping as soon as a player has something to do.
fn advance(state: &mut GameState) -> Result<()> {
    for _ in 0..MAX_AUTOMATIC_STEPS {
        if state.phase == Phase::Finished {
            return Ok(());
        }
        if score_achievements(state)? {
            continue;
        }
        if resolve_pending(state)? {
            continue;
        }
        if !state.prompts.is_empty() {
            return Ok(());
        }

        if state.phase == Phase::Setup {
            if ask_keleres_starting_tech(state) {
                continue;
            }
            start_strategy_phase(state)?;
            continue;
        }
        if continue_queued_strategic(state)? {
            continue;
        }
        if continue_turn_end(state)? {
            continue;
        }
        if state.tactical.is_some() {
            if continue_tactical(state)? {
                continue;
            }
            return Ok(());
        }
        if state.strategic.is_some() {
            finish_strategic(state);
            continue;
        }
        if continue_strategy_phase(state)? {
            continue;
        }
        if continue_status_phase(state)? {
            continue;
        }
        if continue_agenda_phase(state)? {
            continue;
        }
        return Ok(());
    }
    panic!("The game did not settle; this is a bug in the rules engine.");
}

fn leader_type_str(kind: LeaderType) -> &'static str {
    match kind {
        LeaderType::Agent => "agent",
        LeaderType::Commander => "commander",
        LeaderType::Hero => "hero",
    }
}

fn leader_status_str(status: LeaderStatus) -> &'static str {
    match status {
        LeaderStatus::Locked => "locked",
        LeaderStatus::Ready => "ready",
        LeaderStatus::Exhausted => "exhausted",
        LeaderStatus::Purged => "purged",
    }
}

fn perform(state: &mut GameState, id: PlayerId, action: &GameAction) -> Result<()> {
    let player = player_of(state, id)?;
    let name = player.name.clone();
    ensure(state.phase != Phase::Finished, "The game is over.")?;
    ensure(!player.eliminated || matches!(action, GameAction::Adjust { .. }), "You have been eliminated.")?;

    match action {
        // --- Setup ---
        GameAction::ChooseSecret { keep } => {
            let prompt = take_prompt(state, id, "chooseSecret", None)?;
            let PromptBody::ChooseSecret { options } = prompt.body else { unreachable!() };
            ensure(options.contains(keep), "Choose one of the two dealt.")?;
            state.players.get_mut(&id).expect("player exists").secret_objectives.push(keep.clone());
            let mut cards = state.decks.secret_objectives.draw.clone();
            cards.extend(options.into_iter().filter(|option| option != keep));
            state.decks.secret_objectives.draw = shuffle(state, &cards);
            log(state, format!("{name} chose a secret objective."), LogExtra::player(id));
        }
        GameAction::ChooseStartingTech { technologies } => {
            let prompt = take_prompt(state, id, "chooseStartingTech", None)?;
            let PromptBody::ChooseStartingTech { options, count } = prompt.body else { unreachable!() };
            let chosen: Vec<String> = technologies.iter().cloned().collect::<IndexSet<_>>().into_iter().collect();
            ensure(
                chosen.len() as i32 == count && chosen.iter().all(|tech| options.contains(tech)),
                format!("Choose {count} of the starting technologies on offer."),
            )?;
            state.players.get_mut(&id).expect("player exists").technologies.extend(chosen.iter().cloned());
            let names: Vec<&str> = chosen.iter().map(|tech| technologies_by_id()[tech].name.as_str()).collect();
            log(state, format!("{name} starts with {}.", names.join(" and ")), LogExtra::player(id));
        }

        GameAction::PlaceStartingUnits { placement } => place_starting_units(state, id, placement)?,

        // --- Strategy phase ---
        GameAction::PickStrategyCard { card } => pick_strategy_card(state, id, card)?,

        // --- Actions ---
        GameAction::ActivateSystem { system, influence } => {
            require_action(state, id)?;
            activate_system(state, id, *system, ActivateOptions { free: false, influence: influence.clone() })?;
        }
        GameAction::MoveShips { moves, cargo } => {
            ensure(state.prompts.is_empty(), "Other players still have decisions to make.")?;
            move_ships(state, id, moves, cargo)?;
        }
        GameAction::FireSpaceCannon { prompt_id, fire, graviton_laser } => {
            let prompt = take_prompt(state, id, "spaceCannon", Some(*prompt_id))?;
            let PromptBody::SpaceCannon { system, planet, target } = prompt.body else { unreachable!() };
            fire_space_cannon(state, id, system, planet.as_deref(), target, *fire, graviton_laser.unwrap_or(false))?;
        }
        GameAction::AssignHits { prompt_id, assignment } => {
            let prompt = take_prompt(state, id, "assignHits", Some(*prompt_id))?;
            apply_hits(state, &prompt, assignment)?;
        }
        GameAction::AnnounceRetreat { to } => {
            let prompt = take_prompt(state, id, "announceRetreat", None)?;
            let PromptBody::AnnounceRetreat { options, required, .. } = prompt.body else { unreachable!() };
            announce_retreat(state, id, &options, *to, required.unwrap_or(false))?;
        }
        GameAction::Bombard { targets } => {
            ensure(state.prompts.is_empty(), "Other players still have decisions to make.")?;
            bombard(state, id, targets)?;
        }
        GameAction::CommitGroundForces { landings, custodians, influence } => {
            ensure(state.prompts.is_empty(), "Other players still have decisions to make.")?;
            commit_ground_forces(state, id, landings, custodians.as_ref(), influence.as_ref())?;
        }
        GameAction::Produce { units, payment } => {
            ensure(state.prompts.is_empty(), "Other players still have decisions to make.")?;
            produce_units(state, id, units, payment)?;
        }
        GameAction::StrategicAction { payload } => {
            require_action(state, id)?;
            begin_strategic_action(state, id, payload)?;
        }
        GameAction::ResolveSecondary { prompt_id, payload, jae_mir_kan } => {
            let prompt = take_prompt(state, id, "secondary", Some(*prompt_id))?;
            resolve_secondary(state, id, &prompt, payload.as_ref(), *jae_mir_kan)?;
        }
        GameAction::OrderAgendas { top, bottom } => {
            let prompt = take_prompt(state, id, "politicsAgenda", None)?;
            let PromptBody::PoliticsAgenda { cards } = prompt.body else { unreachable!() };
            order_agendas(state, &cards, top, bottom)?;
            log(state, format!("{name} looked at the top of the agenda deck."), LogExtra::player(id));
        }
        GameAction::PlayActionCard { card: card_id, targets, prompt_id } => {
            let index = state.players[&id].action_cards.iter().position(|c| c == card_id);
            let Some(index) = index else { return fail("You do not hold that action card.") };
            let reaction = Reaction::ActionCard { id: card_id.clone() };
            if effect_for(&reaction).is_some() {
                return play_reaction(state, id, reaction, targets.clone().unwrap_or_default(), *prompt_id);
            }
            let card = action_cards_by_id()[card_id];
            // Cards from expansions the engine does not resolve are only logged.
            if card.component_action {
                require_action(state, id)?;
            }
            state.players.get_mut(&id).expect("player exists").action_cards.remove(index);
            state.decks.action_cards.discard.push(card_id.clone());
            if card.component_action {
                state.actions_this_turn += 1;
            }
            log(state, format!("{name} played {}. {}: {}", card.name, card.window, card.text), LogExtra::player(id));
        }
        GameAction::UseAbility { ability, targets, prompt_id, source } => {
            let ability = ability.clone();
            let reaction = match source {
                None => Reaction::Ability { id: ability },
                Some(AbilitySource::Leader) => Reaction::Leader { id: ability },
                Some(AbilitySource::Relic) => Reaction::Relic { id: ability },
                Some(AbilitySource::Exploration) => Reaction::Exploration { id: ability },
                Some(AbilitySource::Planet) => Reaction::Planet { id: ability },
            };
            play_reaction(state, id, reaction, targets.clone().unwrap_or_default(), *prompt_id)?;
        }
        GameAction::ResolveEffect { prompt_id, targets } => {
            answer_effect(state, id, *prompt_id, targets.clone().unwrap_or_default())?;
        }
        GameAction::PassWindow { prompt_id } => pass_window(state, id, *prompt_id)?,
        GameAction::ComponentAction { description } => {
            require_action(state, id)?;
            let description = description.trim();
            ensure(!description.is_empty(), "Describe the action.")?;
            ensure(description.encode_utf16().count() <= 300, "Keep the description under 300 characters.")?;
            state.actions_this_turn += 1;
            log(state, format!("{name} took a component action: {description}"), LogExtra::player(id));
        }
        GameAction::Pass => pass(state, id)?,
        GameAction::EndTurn => end_turn(state, id)?,

        // --- Objectives ---
        GameAction::ScoreObjectives { public_objective, secret_objective, payment, secret_payment } => {
            take_prompt(state, id, "scoreObjectives", None)?;
            score_status_objectives(
                state,
                id,
                public_objective.as_deref(),
                secret_objective.as_deref(),
                payment.as_ref(),
                secret_payment.as_ref(),
            )?;
        }
        GameAction::ScoreObjective { objective, payment } => {
            let phase = match state.phase {
                Phase::Action => ObjectivePhase::Action,
                Phase::Agenda => ObjectivePhase::Agenda,
                _ => return fail("Status phase objectives are scored during the status phase."),
            };
            require_objective_phase(objective, phase)?;
            ensure(
                objectives_by_id()[objective].kind == ObjectiveKind::Secret,
                "Public objectives are scored in the status phase or with Imperial.",
            )?;
            score_objective(state, id, objective, payment.as_ref())?;
        }

        // --- Status phase ---
        GameAction::Redistribute { pools } => {
            let prompt = take_prompt(state, id, "redistribute", None)?;
            let PromptBody::Redistribute { gained } = prompt.body else { unreachable!() };
            redistribute(state, id, gained, pools)?;
        }
        GameAction::DiscardActionCards { cards } => {
            let prompt = take_prompt(state, id, "discardActionCards", None)?;
            let PromptBody::DiscardActionCards { count, reason } = prompt.body else { unreachable!() };
            ensure(
                cards.len() as i32 == count && cards.iter().collect::<IndexSet<_>>().len() == cards.len(),
                format!("Discard {count} action cards."),
            )?;
            for card in cards {
                let player = state.players.get_mut(&id).expect("player exists");
                let index = player.action_cards.iter().position(|c| c == card);
                let Some(index) = index else { return fail("You do not hold that action card.") };
                player.action_cards.remove(index);
                state.decks.action_cards.discard.push(card.clone());
            }
            let text = if reason.is_some() {
                format!("{name} discarded an action card for Scheming.")
            } else {
                format!("{name} discarded down to their hand limit.")
            };
            log(state, text, LogExtra::player(id));
            // Reverse Engineer
            for card in cards {
                if !action_cards_by_id().get(card).is_some_and(|c| c.component_action) {
                    continue;
                }
                open_window(
                    state,
                    WindowId::AfterActionCardDiscarded,
                    WindowContext { player: Some(id), card: Some(card.clone()), ..Default::default() },
                    None,
                    None,
                );
            }
        }
        GameAction::ReturnSecret { objective } => {
            take_prompt(state, id, "returnSecret", None)?;
            let player = state.players.get_mut(&id).expect("player exists");
            let index = player.secret_objectives.iter().position(|o| o == objective);
            let Some(index) = index else { return fail("Return one of your unscored secret objectives.") };
            player.secret_objectives.remove(index);
            let mut cards = state.decks.secret_objectives.draw.clone();
            cards.push(objective.clone());
            state.decks.secret_objectives.draw = shuffle(state, &cards);
            // Still too many (Search Warrant draws 2): return another.
            let pending =
                state.prompts.iter().any(|p| matches!(p.body, PromptBody::ReturnSecret {}) && p.player == id);
            let player = &state.players[&id];
            if !pending
                && (player.secret_objectives.len() + player.scored_secrets.len()) as i32 > secret_objective_limit(state, id)
            {
                ask(state, vec![NewPrompt::new(id, PromptBody::ReturnSecret {})]);
            }
        }

        // --- Agenda phase ---
        GameAction::CastVotes { outcome, planets, extra_votes, predictive, trade_goods } => {
            take_prompt(state, id, "vote", None)?;
            cast_votes(
                state,
                id,
                outcome.as_deref(),
                planets,
                extra_votes.unwrap_or(0),
                CastVotesOptions { predictive: *predictive, trade_goods: *trade_goods },
            )?;
        }
        GameAction::Research { prompt_id, research: requests } => {
            let prompt = take_prompt(state, id, "research", Some(*prompt_id))?;
            let PromptBody::Research { count } = prompt.body else { unreachable!() };
            ensure(requests.len() as i32 <= count, format!("Research at most {count} technologies."))?;
            for request in requests {
                research(state, id, request)?;
            }
        }
        GameAction::BreakTie { outcome } => {
            let prompt = take_prompt(state, id, "breakTie", None)?;
            let PromptBody::BreakTie { outcomes } = prompt.body else { unreachable!() };
            ensure(outcomes.is_empty() || outcomes.contains(outcome), "Choose one of the tied outcomes.")?;
            resolve_agenda(state, outcome);
        }

        // --- Any time ---
        GameAction::Resolve { prompt_id } => {
            take_prompt(state, id, "resolve", Some(*prompt_id))?;
        }
        GameAction::ProposeTransaction { to, give, receive } => propose_transaction(state, id, *to, give, receive)?,
        GameAction::AnswerTransaction { transaction, accept } => answer_transaction(state, id, *transaction, *accept)?,
        GameAction::PlayPromissoryNote { note, owner, targets, prompt_id } => {
            let reaction = Reaction::PromissoryNote { id: note.clone(), owner: *owner };
            if effect_for(&reaction).is_some() {
                return play_reaction(state, id, reaction, targets.clone().unwrap_or_default(), *prompt_id);
            }
            play_promissory_note(state, id, &PromissoryNote { id: note.clone(), owner: *owner })?;
        }
        GameAction::ReturnPromissoryNote { note, owner } => {
            return_promissory_note(state, id, &PromissoryNote { id: note.clone(), owner: *owner })?;
        }
        GameAction::SetLeader { leader, status } => {
            let player = state.players.get_mut(&id).expect("player exists");
            let Some(card) = player.leaders.iter_mut().find(|l| l.id == *leader) else {
                return fail("That is not one of your leaders.");
            };
            card.status = *status;
            let text = format!(
                "{name}'s {} {} is now {}.",
                leader_type_str(card.kind),
                leaders_by_id().get(&card.id).map_or("", |l| l.name.as_str()),
                leader_status_str(*status)
            );
            log(state, text, LogExtra::player(id));
        }
        GameAction::SetExhausted { kind, id: what, exhausted } => {
            let player = state.players.get_mut(&id).expect("player exists");
            if *kind == ExhaustableKind::Breakthrough {
                let Some(breakthrough) = player.breakthrough.as_mut() else { return fail("You have no breakthrough.") };
                breakthrough.exhausted = *exhausted;
                return Ok(());
            }
            let technology = *kind == ExhaustableKind::Technology;
            let owned = if technology { &player.technologies } else { &player.relics };
            ensure(owned.contains(what), "You do not own that.")?;
            let list = if technology { &mut player.exhausted_technologies } else { &mut player.exhausted_relics };
            list.retain(|entry| entry != what);
            if *exhausted {
                list.push(what.clone());
            }
            let label = if technology {
                // `technologiesById[action.id]?.name`: "undefined" when missing.
                technologies_by_id().get(what).map_or("undefined".to_string(), |t| t.name.clone())
            } else {
                what.clone()
            };
            let text = format!("{name} {} {label}.", if *exhausted { "exhausted" } else { "readied" });
            log(state, text, LogExtra::player(id));
        }
        GameAction::SetBreakthrough { unlocked } => {
            let player = state.players.get_mut(&id).expect("player exists");
            let Some(breakthrough) = player.breakthrough.as_mut() else { return fail("You have no breakthrough.") };
            breakthrough.unlocked = *unlocked;
            let text = format!("{name} {} their breakthrough.", if *unlocked { "unlocked" } else { "locked" });
            log(state, text, LogExtra::player(id));
        }
        GameAction::Adjust { adjustment } => adjust(state, id, adjustment)?,
    }
    Ok(())
}

/// Applies a player's action, as `applyAction`: the state passed in is never
/// changed; an action the rules do not allow returns the error and leaves the
/// game exactly as it was.
pub fn apply_action(state: &GameState, player: PlayerId, action: &GameAction) -> Result<GameState> {
    let mut next = state.clone();
    perform(&mut next, player, action)?;
    advance(&mut next)?;
    check_commander_unlocks(&mut next);
    next.version += 1;
    Ok(next)
}

/// Settles a freshly created game so that it is waiting on its players.
pub fn settle(state: &GameState) -> Result<GameState> {
    let mut next = state.clone();
    advance(&mut next)?;
    Ok(next)
}
