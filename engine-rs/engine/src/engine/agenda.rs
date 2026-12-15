//! Port of app/game/engine/agenda.ts.
//!
//! The agenda phase: revealing agendas, voting, and resolving each outcome,
//! with the laws that stay in play afterwards.
use std::collections::HashSet;

use indexmap::{IndexMap, IndexSet};

use crate::actions::{StructurePlacement, StructureType};
use crate::data::{
    agendas_by_id, is_ship, objectives_by_id, strategy_cards_by_id, technologies_by_id, AgendaTarget, AgendaType,
    PlanetTrait,
};
use crate::engine::board::{
    adjacent_systems, controlled_planets, is_demilitarized, is_home_system, planet_influence, planet_resources,
    planet_tech_specialties, planet_traits, systems_with_ships, wormholes_of, MECATOL_REX,
};
use crate::engine::combat::enforce_fleet_supply;
use crate::engine::control::{check_victory, gain_control, victory_points, GainControlOptions};
use crate::engine::effects::helpers::{destroy_units, place_command_token, place_units};
use crate::engine::helpers::{
    active_players, add_units, ask, clockwise_from, count_of, draw, draw_action_cards, draw_secret_objective, ensure,
    fail, has_tech, log, player_name, player_of, plural, remove_units, roll_die, shuffle, tokens_in_reinforcements,
    unit_types, LogExtra, NewPrompt,
};
use crate::engine::leaders::has_commander;
use crate::engine::phases::start_strategy_phase;
use crate::engine::reactions::{is_silenced, open_window, owns_ability};
use crate::engine::relics::{gain_command_tokens, gain_relic, Pool};
use crate::engine::strategic::{ask_secondaries, place_structure};
use crate::engine::Result;
use crate::state::{
    AgendaState, AgendaStep, GameState, Law, NextStrategyEffect, NextStrategyEffectKind, PlayerId, Prediction,
    PromptBody, PublicObjective, Reaction, SystemKey, TransferOrigin, UnitType, Vote, WindowContext, WindowId,
    Wormhole,
};

pub fn player_by_name(state: &GameState, name: Option<&str>) -> Option<PlayerId> {
    state.seating.iter().copied().find(|id| Some(state.players[id].name.as_str()) == name)
}

fn law_in_force(state: &GameState, law: &str) -> bool {
    state.laws.iter().any(|l| l.id == law && l.outcome.as_deref() != Some("Against"))
}

/// Reveals happen again when these agendas would have nothing to elect.
const NEEDS_LAWS: [&str; 3] = ["abolishment", "miscount", "constitution"];

/// `{ system, planet }`, the place `destroyUnits` and `placeUnits` act on.
fn at(system: SystemKey, planet: Option<&str>) -> TransferOrigin {
    TransferOrigin { system, planet: planet.map(str::to_string) }
}

fn agenda_mut(state: &mut GameState) -> &mut AgendaState {
    state.agenda.as_mut().expect("an agenda is being decided")
}

fn context_card(card: Option<String>) -> WindowContext {
    WindowContext { card, ..Default::default() }
}

// --- Revealing ------------------------------------------------------------------

pub fn start_agenda_phase(state: &mut GameState) {
    state.phase = crate::state::Phase::Agenda;
    state.agenda = Some(AgendaState {
        number: 1,
        card: None,
        votes: vec![],
        voted: vec![],
        result: None,
        silenced: None,
        barred: None,
        predictions: None,
        step: Some(AgendaStep::Start),
        recombination: None,
        predictive: None,
    });
    let round = state.round;
    log(state, format!("Round {round}: agenda phase."), LogExtra::default());
    let order = clockwise_from(state, state.speaker);
    open_window(state, WindowId::AgendaStart, WindowContext::default(), Some(order), None);
}

/// Reveals the next agenda from the deck in place of the current one.
fn reveal(state: &mut GameState) {
    loop {
        let Some(card) = draw(&mut state.rng, &mut state.decks.agendas) else {
            let agenda = agenda_mut(state);
            agenda.card = None;
            agenda.step = Some(AgendaStep::Done);
            log(state, "The agenda deck is empty.", LogExtra::default());
            return;
        };
        let data = agendas_by_id().get(&card).copied();
        if card == "covert" {
            // Covert Legislation: the players vote on the next agenda instead.
            state.decks.agendas.discard.push(card);
            log(state, "Covert Legislation: the speaker draws the agenda to be voted on.", LogExtra::default());
            continue;
        }
        let pointless = (NEEDS_LAWS.contains(&card.as_str()) && state.laws.is_empty())
            || (card == "classified" && state.seating.iter().all(|id| state.players[id].scored_secrets.is_empty()));
        let data = data.unwrap_or_else(|| panic!("Cannot read properties of undefined (reading 'name')"));
        if pointless {
            state.decks.agendas.discard.push(card);
            log(state, format!("{} was discarded with nothing to elect.", data.name), LogExtra::default());
            continue;
        }
        let agenda = agenda_mut(state);
        agenda.card = Some(card.clone());
        agenda.votes = vec![];
        agenda.voted = vec![];
        agenda.result = None;
        agenda.step = Some(AgendaStep::Revealed);
        let number = agenda.number;
        let kind = match data.kind {
            AgendaType::Law => "law",
            AgendaType::Directive => "directive",
        };
        log(state, format!("Agenda {number}: {} ({kind}).", data.name), LogExtra::default());
        // Veto, Quash, Political Favor, Political Secret
        let order = clockwise_from(state, state.speaker);
        open_window(state, WindowId::AgendaRevealed, context_card(Some(card)), Some(order), None);
        return;
    }
}

/// Discards the agenda being voted on and reveals another (Veto, Quash).
pub fn replace_agenda(state: &mut GameState) {
    let Some(card) = state.agenda.as_ref().and_then(|a| a.card.clone()) else { return };
    state.decks.agendas.discard.push(card.clone());
    log(state, format!("{} was discarded.", agendas_by_id()[&card].name), LogExtra::default());
    state.prompts.retain(|p| {
        !matches!(p.body, PromptBody::Window { window: WindowId::AgendaRevealed, .. })
    });
    reveal(state);
}

// --- Voting -----------------------------------------------------------------------

/// Outcomes that can be voted for on an agenda.
pub fn agenda_outcomes(state: &GameState, card: &str) -> Vec<String> {
    let agenda = agendas_by_id()[card];
    let planets: Vec<_> = state.planets.values().filter(|p| p.controller.is_some()).collect();
    let with_trait = |t: PlanetTrait| -> Vec<String> {
        planets.iter().filter(|p| planet_traits(state, &p.name).contains(&t)).map(|p| p.name.clone()).collect()
    };
    match agenda.target {
        AgendaTarget::ForAgainst => vec!["For".to_string(), "Against".to_string()],
        AgendaTarget::Player => active_players(state).iter().map(|id| state.players[id].name.clone()).collect(),
        AgendaTarget::Planet => planets.iter().map(|p| p.name.clone()).collect(),
        AgendaTarget::NonHomePlanet => planets
            .iter()
            .filter(|p| p.name != MECATOL_REX && state.systems[&p.system].home_of.is_none())
            .map(|p| p.name.clone())
            .collect(),
        AgendaTarget::CulturalPlanet => with_trait(PlanetTrait::Cultural),
        AgendaTarget::HazardousPlanet => with_trait(PlanetTrait::Hazardous),
        AgendaTarget::IndustrialPlanet => with_trait(PlanetTrait::Industrial),
        AgendaTarget::Law => state.laws.iter().map(|law| agendas_by_id()[&law.id].name.clone()).collect(),
        AgendaTarget::StrategyCard => {
            state.strategy_cards.iter().map(|id| strategy_cards_by_id()[id].name.clone()).collect()
        }
        AgendaTarget::ScoredSecret => {
            state.seating.iter().flat_map(|id| state.players[id].scored_secrets.iter().cloned()).collect()
        }
        AgendaTarget::Other => vec![],
    }
}

/// Whether a player may vote on the agenda being decided.
pub fn can_vote(state: &GameState, id: PlayerId) -> bool {
    let Some(agenda) = state.agenda.as_ref().filter(|a| a.card.is_some()) else { return false };
    if state.players[&id].eliminated {
        return false;
    }
    if has_commander(state, id, "xxchacommander") {
        return true;
    }
    // Galactic Threat
    if owns_ability(state, id, "galactic_threat") {
        return false;
    }
    if is_silenced(state, id) || agenda.barred.as_ref().is_some_and(|b| b.contains(&id)) {
        return false;
    }
    if state.executed == Some(id) {
        return false;
    }
    true
}

fn ask_votes(state: &mut GameState) {
    // Voting starts left of the speaker, who votes last; Zeal puts the Argent first.
    let order = clockwise_from(state, state.speaker);
    let mut rotated: Vec<PlayerId> = order.iter().skip(1).copied().collect();
    rotated.extend(order.first().copied());
    let voters: Vec<PlayerId> = rotated.into_iter().filter(|&id| can_vote(state, id)).collect();
    let zealous: Vec<PlayerId> = voters.iter().copied().filter(|&id| owns_ability(state, id, "zeal")).collect();
    let mut sequence = zealous.clone();
    sequence.extend(voters.iter().copied().filter(|id| !zealous.contains(id)));
    for &id in sequence.iter().rev() {
        ask(state, vec![NewPrompt::new(id, PromptBody::Vote {})]);
    }
    // Genetic Recombination
    let card = state.agenda.as_ref().and_then(|a| a.card.clone());
    open_window(state, WindowId::BeforeVote, context_card(card), Some(order), None);
}

fn representative_government(state: &GameState) -> bool {
    law_in_force(state, "representative_government") || law_in_force(state, "rep_govt")
}

/// `castVotes`' `options`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CastVotesOptions {
    pub predictive: Option<bool>,
    pub trade_goods: Option<i32>,
}

/// `extra_votes` is 0 in the usual call.
pub fn cast_votes(
    state: &mut GameState,
    id: PlayerId,
    outcome: Option<&str>,
    planets: &[String],
    extra_votes: i32,
    options: CastVotesOptions,
) -> Result<()> {
    let Some(card) = state.agenda.as_ref().and_then(|a| a.card.clone()) else {
        return fail("There is no agenda to vote on.");
    };
    ensure(can_vote(state, id), "You cannot vote on this agenda.")?;
    let name = player_of(state, id)?.name.clone();
    agenda_mut(state).voted.push(id);

    let representative = representative_government(state);
    let recombination =
        state.agenda.as_ref().and_then(|a| a.recombination.as_ref()?.iter().find(|r| r.player == id).cloned());
    let predictive = options.predictive == Some(true);
    let trade_goods = options.trade_goods.unwrap_or(0);
    let outcome = match outcome {
        Some(outcome)
            if representative
                || !planets.is_empty()
                || extra_votes != 0
                || predictive
                || trade_goods != 0 =>
        {
            outcome.to_string()
        }
        _ => {
            log(state, format!("{name} abstained."), LogExtra::player(id));
            if recombination.is_some() {
                lose_fleet_token(state, id, "Genetic Recombination")?;
            }
            return Ok(());
        }
    };
    let outcomes = agenda_outcomes(state, &card);
    ensure(outcomes.is_empty() || outcomes.contains(&outcome), "That is not an outcome of this agenda.")?;
    let unique: HashSet<&String> = planets.iter().collect();
    ensure(unique.len() == planets.len(), "A planet can only be exhausted once.")?;
    ensure(extra_votes >= 0, "Extra votes must be a whole number.")?;
    let mut votes = extra_votes;
    if representative {
        // Representative Government: 1 vote each, no planets.
        ensure(planets.is_empty(), "Planets cannot be exhausted to vote under Representative Government.")?;
        votes += 1;
    }
    // Elder Qanoj: each planet exhausted to vote gives 1 more vote.
    let qanoj = if has_commander(state, id, "xxchacommander") { 1 } else { 0 };
    for name in planets {
        let planet = state.planets.get(name);
        ensure(planet.is_some_and(|p| p.controller == Some(id)), format!("You do not control {name}."))?;
        ensure(!planet.is_some_and(|p| p.exhausted), format!("{name} is already exhausted."))?;
        votes += planet_influence(state, name) + qanoj;
        state.planets.get_mut(name).expect("planet exists").exhausted = true;
    }
    if predictive {
        ensure(has_tech(state, id, &["pi"]), "You do not own Predictive Intelligence.")?;
        ensure(
            !state.players[&id].exhausted_technologies.iter().any(|t| t == "pi"),
            "Predictive Intelligence is exhausted.",
        )?;
        votes += 3;
        agenda_mut(state).predictive.get_or_insert_with(Vec::new).push(id);
    }
    if trade_goods > 0 {
        ensure(has_commander(state, id, "hacancommander"), "You cannot spend trade goods for votes.")?;
        ensure(trade_goods <= state.players[&id].trade_goods, "You do not have that many trade goods.")?;
        state.players.get_mut(&id).expect("player exists").trade_goods -= trade_goods;
        votes += 2 * trade_goods;
    }
    // Zeal: 1 more vote for each player in the game.
    if votes > 0 && owns_ability(state, id, "zeal") {
        votes += active_players(state).len() as i32;
    }
    if let Some(recombination) = &recombination {
        if !(outcome == recombination.outcome && votes > 0) {
            lose_fleet_token(state, id, "Genetic Recombination")?;
        }
    }
    agenda_mut(state).votes.push(Vote { player: id, outcome: outcome.clone(), votes });
    log(state, format!("{name} cast {} for {outcome}.", plural(votes, "vote")), LogExtra::player(id));
    // Distinguished Councilor
    open_window(state, WindowId::AfterVote, context_card(Some(card)), Some(vec![id]), None);
    Ok(())
}

/// Adds votes to the outcome a player already voted for.
pub fn add_votes(state: &mut GameState, id: PlayerId, votes: i32) -> Result<()> {
    let vote = state.agenda.as_mut().and_then(|a| a.votes.iter_mut().find(|v| v.player == id));
    let Some(vote) = vote else { return fail("You have not voted on this agenda.") };
    vote.votes += votes;
    let outcome = vote.outcome.clone();
    let text = format!("{} cast {} for {outcome}.", player_name(state, id), plural(votes, "more vote"));
    log(state, text, LogExtra::player(id));
    Ok(())
}

/// Votes per outcome, in the order outcomes were first voted for (a `Map`).
pub fn tally_votes(state: &GameState) -> IndexMap<String, i32> {
    let mut totals: IndexMap<String, i32> = IndexMap::new();
    let empty = Vec::new();
    let votes = state.agenda.as_ref().map_or(&empty, |a| &a.votes);
    for vote in votes {
        *totals.entry(vote.outcome.clone()).or_insert(0) += vote.votes;
        // Blood Pact: 4 more votes when the holder votes with the Empyrean.
        let pacts = state.players[&vote.player].promissory_notes_in_play.iter().filter(|n| n.id == "blood_pact");
        for pact in pacts {
            if votes.iter().any(|v| v.player == pact.owner && v.outcome == vote.outcome && v.votes > 0) {
                *totals.get_mut(&vote.outcome).expect("outcome tallied") += 4;
            }
        }
    }
    totals
}

/// Returns a token from a player's fleet pool to their reinforcements.
fn lose_fleet_token(state: &mut GameState, id: PlayerId, reason: &str) -> Result<()> {
    let pools = &mut state.players.get_mut(&id).expect("player exists").pools;
    if pools.fleet <= 0 {
        return Ok(());
    }
    pools.fleet -= 1;
    enforce_fleet_supply(state, id)?;
    let text = format!("{reason}: {} lost a token from their fleet pool.", player_name(state, id));
    log(state, text, LogExtra::player(id));
    Ok(())
}

// --- Resolving --------------------------------------------------------------------

/// Settles the outcome; an elected player may still pass it on.
pub fn resolve_agenda(state: &mut GameState, outcome: &str) {
    let agenda = agenda_mut(state);
    agenda.result = Some(outcome.to_string());
    agenda.step = Some(AgendaStep::Elected);
    let card = agenda.card.clone();
    let elected = player_by_name(state, Some(outcome));
    if let Some(elected) = elected {
        let card_id = card.clone().expect("an agenda is revealed");
        if agendas_by_id()[&card_id].target == AgendaTarget::Player {
            // Confusing Legal Text, Confounding Legal Text
            let order = clockwise_from(state, state.speaker);
            let context = WindowContext { card, player: Some(elected), ..Default::default() };
            open_window(state, WindowId::WhenElected, context, Some(order), None);
        }
    }
}

pub fn continue_agenda_phase(state: &mut GameState) -> Result<bool> {
    if state.phase != crate::state::Phase::Agenda {
        return Ok(false);
    }
    let Some(agenda) = state.agenda.as_ref() else { return Ok(false) };
    let card = agenda.card.clone();

    match agenda.step.unwrap_or(AgendaStep::Start) {
        AgendaStep::Start => {
            reveal(state);
            Ok(true)
        }
        AgendaStep::Revealed => {
            agenda_mut(state).step = Some(AgendaStep::Riders);
            // Riders, Assassinate Representative, Galactic Threat, Committee Formation
            let order = clockwise_from(state, state.speaker);
            open_window(state, WindowId::AfterAgendaRevealed, context_card(card), Some(order), None);
            Ok(true)
        }
        AgendaStep::Riders => {
            if let Some(result) = agenda.result.clone() {
                // Committee Formation chose the elected player.
                resolve_agenda(state, &result);
                return Ok(true);
            }
            agenda_mut(state).step = Some(AgendaStep::Voting);
            ask_votes(state);
            Ok(true)
        }
        AgendaStep::Voting => {
            agenda_mut(state).step = Some(AgendaStep::Tally);
            // Bribery
            open_window(state, WindowId::AfterSpeakerVotes, context_card(card), None, None);
            Ok(true)
        }
        AgendaStep::Tally => {
            let totals = tally_votes(state);
            let most = totals.values().copied().fold(0, i32::max);
            let leaders: Vec<String> =
                totals.iter().filter(|(_, &votes)| votes == most && votes > 0).map(|(o, _)| o.clone()).collect();
            if leaders.len() == 1 {
                resolve_agenda(state, &leaders[0]);
            } else {
                // A tie, or nobody voted: the speaker decides (LRR 8.19).
                agenda_mut(state).step = Some(AgendaStep::Tie);
                let outcomes = if leaders.len() > 1 {
                    leaders
                } else {
                    agenda_outcomes(state, card.as_deref().expect("an agenda is revealed"))
                };
                let speaker = state.speaker;
                ask(state, vec![NewPrompt::new(speaker, PromptBody::BreakTie { outcomes })]);
            }
            Ok(true)
        }
        AgendaStep::Tie => Ok(false),
        AgendaStep::Elected => {
            // Deadly Plot
            agenda_mut(state).step = Some(AgendaStep::Outcome);
            let order = clockwise_from(state, state.speaker);
            open_window(state, WindowId::WhenOutcomeResolved, context_card(card), Some(order), None);
            Ok(true)
        }
        AgendaStep::Outcome => {
            agenda_mut(state).step = Some(AgendaStep::Done);
            apply_outcome(state)?;
            Ok(true)
        }
        AgendaStep::Done => {
            finish_agenda(state)?;
            Ok(true)
        }
    }
}

fn finish_agenda(state: &mut GameState) -> Result<()> {
    let number = state.agenda.as_ref().expect("an agenda phase is running").number;
    if number == 1 && state.decks.agendas.draw.len() + state.decks.agendas.discard.len() > 0 {
        state.agenda = Some(AgendaState {
            number: 2,
            card: None,
            votes: vec![],
            voted: vec![],
            result: None,
            silenced: None,
            barred: None,
            predictions: None,
            step: Some(AgendaStep::Start),
            recombination: None,
            predictive: None,
        });
        reveal(state);
        return Ok(());
    }
    // Checks and Balances (Against): each player readies only 3 planets.
    let limit = state.ready_limit.take();
    for id in state.seating.clone() {
        let mut exhausted: Vec<String> =
            controlled_planets(state, id).into_iter().filter(|p| p.exhausted).map(|p| p.name.clone()).collect();
        let value = |name: &str| planet_influence(state, name) + planet_resources(state, name);
        exhausted.sort_by(|a, b| value(b).cmp(&value(a)));
        let count = limit.map_or(exhausted.len(), |l| (l.max(0) as usize).min(exhausted.len()));
        for name in &exhausted[..count] {
            state.planets.get_mut(name).expect("planet exists").exhausted = false;
        }
    }
    state.agenda = None;
    state.executed = None;
    state.round += 1;
    start_strategy_phase(state)?;
    Ok(())
}

// --- Laws -------------------------------------------------------------------------

/// Discards a law from play, with the attachment or card it put out.
pub fn discard_law(state: &mut GameState, law: &str) {
    let Some(index) = state.laws.iter().position(|l| l.id == law) else { return };
    let removed = state.laws.remove(index);
    for planet in state.planets.values_mut() {
        planet.attachments.retain(|a| a != law);
    }
    // Cards that came with a victory point take it back.
    if law == "shard_of_the_throne" || law == "crown_of_emphidia" || law == "censure" {
        if let Some(owner) = removed.owner {
            state.players.get_mut(&owner).expect("owner exists").bonus_victory_points -= 1;
        }
    }
    state.decks.agendas.discard.push(law.to_string());
    let name = agendas_by_id().get(law).map_or_else(|| law.to_string(), |a| a.name.clone());
    log(state, format!("{name} was discarded from play."), LogExtra::default());
}

/// Laws that attach to the elected planet.
const PLANET_LAWS: [&str; 9] = [
    "core_mining",
    "demilitarized_zone",
    "holy_planet_of_ixth",
    "rt_biotic",
    "rt_cybernetic",
    "rt_propulsion",
    "rt_warfare",
    "senate_sanctuary",
    "terraforming_initiative",
];

/// Carries out the outcome of the agenda just decided.
fn apply_outcome(state: &mut GameState) -> Result<()> {
    let agenda = state.agenda.as_ref().expect("an agenda is being decided");
    let card = agendas_by_id()[agenda.card.as_deref().expect("an agenda is revealed")];
    let outcome = agenda.result.clone().expect("an outcome was chosen");
    log(state, format!("{} resolved: {outcome}.", card.name), LogExtra::default());

    let against = outcome == "Against";
    let stays_in_play = card.kind == AgendaType::Law && !(card.target == AgendaTarget::ForAgainst && against);
    if stays_in_play {
        let owner = player_by_name(state, Some(&outcome));
        state.laws.push(Law {
            id: card.id.clone(),
            outcome: Some(outcome.clone()),
            owner: if card.target == AgendaTarget::Player { owner } else { None },
        });
        if PLANET_LAWS.contains(&card.id.as_str()) {
            if let Some(planet) = state.planets.get_mut(&outcome) {
                planet.attachments.push(card.id.clone());
            }
        }
    } else {
        state.decks.agendas.discard.push(card.id.clone());
    }

    outcome_effect(state, &card.id, &outcome)?;
    resolve_predictions(state, &outcome)?;
    after_outcome(state, &outcome);
    check_victory(state);
    Ok(())
}

/// Future Sight, and Predictive Intelligence exhausting when its outcome lost.
fn after_outcome(state: &mut GameState, outcome: &str) {
    for id in active_players(state) {
        let agenda = state.agenda.as_ref().expect("an agenda is being decided");
        let backed = agenda.votes.iter().any(|v| v.player == id && v.outcome == outcome && v.votes > 0)
            || agenda.predictions.as_ref().is_some_and(|p| p.iter().any(|p| p.player == id && p.outcome == outcome));
        if backed && owns_ability(state, id, "future_sight") {
            state.players.get_mut(&id).expect("player exists").trade_goods += 1;
            let text = format!("Future Sight: {} gained 1 trade good.", player_name(state, id));
            log(state, text, LogExtra::player(id));
        }
    }
    let agenda = state.agenda.as_ref().expect("an agenda is being decided");
    let predictive = agenda.predictive.clone().unwrap_or_default();
    for id in predictive {
        let agenda = state.agenda.as_ref().expect("an agenda is being decided");
        let vote = agenda.votes.iter().find(|v| v.player == id);
        if vote.map(|v| v.outcome.as_str()) != Some(outcome) {
            state.players.get_mut(&id).expect("player exists").exhausted_technologies.push("pi".to_string());
        }
    }
}

fn voters_for(state: &GameState, outcome: &str) -> Vec<PlayerId> {
    state.agenda.as_ref().map_or_else(Vec::new, |a| {
        a.votes.iter().filter(|v| v.outcome == outcome && v.votes > 0).map(|v| v.player).collect()
    })
}

fn everyone(state: &GameState) -> Vec<PlayerId> {
    active_players(state)
}

fn discard_hand(state: &mut GameState, id: PlayerId) {
    let player = state.players.get_mut(&id).expect("player exists");
    let cards = std::mem::take(&mut player.action_cards);
    let name = player.name.clone();
    let count = cards.len() as i32;
    state.decks.action_cards.discard.extend(cards);
    if count > 0 {
        log(state, format!("{name} discarded {}.", plural(count, "action card")), LogExtra::player(id));
    }
}

/// Destroys the cheapest of a player's ships of a type beyond a limit.
fn destroy_beyond(state: &mut GameState, id: PlayerId, kind: UnitType, keep: i32) -> Result<()> {
    let mut excess = state.systems.values().map(|s| count_of(s.space.get(&id), kind)).sum::<i32>() - keep;
    let keys: Vec<SystemKey> = state.systems.keys().copied().collect();
    for key in keys {
        if excess <= 0 {
            return Ok(());
        }
        let here = count_of(state.systems[&key].space.get(&id), kind);
        excess -= destroy_units(state, id, &at(key, None), kind, excess.min(here), None)?;
    }
    Ok(())
}

fn place_infantry_everywhere(state: &mut GameState, id: PlayerId) -> Result<()> {
    let planets: Vec<(SystemKey, String, bool)> = controlled_planets(state, id)
        .into_iter()
        .map(|p| (p.system, p.name.clone(), is_demilitarized(p)))
        .collect();
    for (system, name, demilitarized) in planets {
        if demilitarized {
            continue;
        }
        place_units(state, id, UnitType::Infantry, 1, &at(system, Some(&name)))?;
    }
    Ok(())
}

/// Removes a command token from a player's pools, tactic first.
fn lose_command_token(state: &mut GameState, id: PlayerId) -> Result<()> {
    let pools = &mut state.players.get_mut(&id).expect("player exists").pools;
    let pool = [Pool::Tactic, Pool::Fleet, Pool::Strategy].into_iter().find(|p| *p.of(pools) > 0);
    if let Some(pool) = pool {
        *pool.of(pools) -= 1;
    }
    if pool == Some(Pool::Fleet) {
        enforce_fleet_supply(state, id)?;
    }
    Ok(())
}

fn grant_research(state: &mut GameState, id: PlayerId, count: i32) {
    if state.players[&id].faction == crate::state::FactionId::Nekro {
        // Propagation
        ask(state, vec![NewPrompt::new(id, PromptBody::Redistribute { gained: 3 * count })]);
        return;
    }
    ask(state, vec![NewPrompt::new(id, PromptBody::Research { count })]);
}

/// `deck` is "stage1" or "stage2".
fn add_public_objective(state: &mut GameState, deck: &str) {
    let pile = if deck == "stage1" { &mut state.decks.stage1 } else { &mut state.decks.stage2 };
    let Some(id) = draw(&mut state.rng, pile) else { return };
    state.public_objectives.push(PublicObjective { id: id.clone(), revealed: true, scored_by: vec![] });
    let name = objectives_by_id().get(&id).map_or_else(|| id.clone(), |o| o.name.clone());
    log(state, format!("{name} was revealed as a public objective."), LogExtra::default());
}

fn push_next_strategy_effect(state: &mut GameState, effect: NextStrategyEffect) {
    let mut effects = state.next_strategy_effects.clone().unwrap_or_default();
    effects.push(effect);
    state.next_strategy_effects = Some(effects);
}

/// Every unit owner on a planet, as `Object.keys(planet.units)`.
fn planet_owners(state: &GameState, name: &str) -> Vec<PlayerId> {
    state.planets[name].units.keys().copied().collect()
}

/// Destroys all of an owner's units of a type on a planet.
fn destroy_all_on(state: &mut GameState, owner: PlayerId, system: SystemKey, name: &str, kind: UnitType) -> Result<i32> {
    let count = count_of(state.planets[name].units.get(&owner), kind);
    destroy_units(state, owner, &at(system, Some(name)), kind, count, None)
}

/// `OUTCOMES[card]?.(state, outcome)`: what each agenda does once decided.
fn outcome_effect(state: &mut GameState, card: &str, outcome: &str) -> Result<()> {
    match card {
        "revolution" => {
            if outcome == "Against" {
                push_next_strategy_effect(
                    state,
                    NextStrategyEffect { kind: NextStrategyEffectKind::ExhaustPerTech, players: None },
                );
            }
        }
        "secret" => {
            if let Some(id) = player_by_name(state, Some(outcome)) {
                draw_secret_objective(state, id)?;
            }
        }
        "arms_reduction" => {
            if outcome == "For" {
                for id in everyone(state) {
                    destroy_beyond(state, id, UnitType::Dreadnought, 2)?;
                    destroy_beyond(state, id, UnitType::Cruiser, 4)?;
                }
            } else {
                push_next_strategy_effect(
                    state,
                    NextStrategyEffect { kind: NextStrategyEffectKind::ExhaustSpecialty, players: None },
                );
            }
        }
        "classified" => {
            let owner = state
                .seating
                .iter()
                .copied()
                .find(|id| state.players[id].scored_secrets.iter().any(|s| s == outcome));
            let Some(owner) = owner else { return Ok(()) };
            let player = state.players.get_mut(&owner).expect("player exists");
            player.scored_secrets.retain(|s| s != outcome);
            state.public_objectives.push(PublicObjective {
                id: outcome.to_string(),
                revealed: true,
                scored_by: vec![owner],
            });
            let name = objectives_by_id().get(outcome).map_or_else(|| outcome.to_string(), |o| o.name.clone());
            log(state, format!("{name} became a public objective."), LogExtra::default());
        }
        "redistribution" => {
            let Some(planet) = state.planets.get(outcome) else { return Ok(()) };
            let controller = planet.controller;
            let system = planet.system;
            let name = planet.name.clone();
            for owner in planet_owners(state, &name) {
                for kind in unit_types(state.planets[&name].units.get(&owner)) {
                    destroy_all_on(state, owner, system, &name, kind)?;
                }
            }
            if controller.is_none() {
                return Ok(());
            }
            let fewest = everyone(state).iter().map(|&id| victory_points(state, id)).min().expect("players remain");
            let chosen = everyone(state)
                .into_iter()
                .find(|&id| victory_points(state, id) == fewest)
                .expect("players remain");
            if place_units(state, chosen, UnitType::Infantry, 1, &at(system, Some(&name)))? > 0 {
                gain_control(state, chosen, &name, GainControlOptions { exhaust: None, explore: Some(false) })?;
            }
        }
        "disarmament" => {
            let Some(planet) = state.planets.get(outcome) else { return Ok(()) };
            let system = planet.system;
            let name = planet.name.clone();
            let mut destroyed = 0;
            for owner in planet_owners(state, &name) {
                for kind in [UnitType::Infantry, UnitType::Mech] {
                    destroyed += destroy_all_on(state, owner, system, &name, kind)?;
                }
            }
            if let Some(controller) = state.planets[&name].controller {
                if destroyed > 0 {
                    state.players.get_mut(&controller).expect("player exists").trade_goods += destroyed;
                    let text =
                        format!("{} gained {}.", player_name(state, controller), plural(destroyed, "trade good"));
                    log(state, text, LogExtra::default());
                }
            }
        }
        "conventions" => {
            if outcome == "Against" {
                for id in voters_for(state, "Against") {
                    discard_hand(state, id);
                }
            }
        }
        "economic_equality" => {
            for id in everyone(state) {
                state.players.get_mut(&id).expect("player exists").trade_goods =
                    if outcome == "For" { 5 } else { 0 };
            }
        }
        "travel_ban" => {
            if outcome != "Against" {
                return Ok(());
            }
            let wormhole_systems: Vec<SystemKey> =
                state.systems.values().filter(|s| !wormholes_of(s).is_empty()).map(|s| s.key).collect();
            let mut affected: IndexSet<SystemKey> = IndexSet::new();
            for key in wormhole_systems {
                affected.insert(key);
                for adjacent in adjacent_systems(state, key, None) {
                    affected.insert(adjacent);
                }
            }
            for key in affected {
                for name in state.systems[&key].planets.clone() {
                    for owner in planet_owners(state, &name) {
                        destroy_all_on(state, owner, key, &name, UnitType::Pds)?;
                    }
                }
            }
        }
        "sanctions" => {
            for id in everyone(state) {
                if outcome == "Against" {
                    let hand = state.players[&id].action_cards.clone();
                    if hand.is_empty() {
                        continue;
                    }
                    let card = shuffle(state, &hand).swap_remove(0);
                    let hand = &mut state.players.get_mut(&id).expect("player exists").action_cards;
                    let index = hand.iter().position(|c| *c == card).expect("card in hand");
                    hand.remove(index);
                    state.decks.action_cards.discard.push(card);
                } else {
                    draw_action_cards(state, id, 0)?;
                }
            }
        }
        "regulations" => {
            for id in everyone(state) {
                if outcome == "For" {
                    let pools = &mut state.players.get_mut(&id).expect("player exists").pools;
                    pools.fleet = pools.fleet.min(4);
                    enforce_fleet_supply(state, id)?;
                } else if tokens_in_reinforcements(state, id) > 0 {
                    state.players.get_mut(&id).expect("player exists").pools.fleet += 1;
                }
            }
        }
        "defense_act" => {
            if outcome != "Against" {
                return Ok(());
            }
            for id in everyone(state) {
                let planet = state
                    .planets
                    .values()
                    .find(|p| count_of(p.units.get(&id), UnitType::Pds) > 0)
                    .map(|p| (p.system, p.name.clone()));
                if let Some((system, name)) = planet {
                    destroy_units(state, id, &at(system, Some(&name)), UnitType::Pds, 1, None)?;
                }
            }
        }
        "incentive" => add_public_objective(state, if outcome == "For" { "stage1" } else { "stage2" }),
        "artifact" => {
            if outcome != "For" {
                return Ok(());
            }
            let roll = roll_die(state);
            log(state, format!("Ixthian Artifact: the speaker rolled {roll}."), LogExtra::default());
            if roll >= 6 {
                for id in everyone(state) {
                    grant_research(state, id, 2);
                }
                return Ok(());
            }
            let Some(mecatol) = state.planets.get(MECATOL_REX).map(|p| p.system) else { return Ok(()) };
            destroy_everything(state, mecatol)?;
            for key in adjacent_systems(state, mecatol, None) {
                for id in everyone(state) {
                    destroy_some(state, id, key, 3)?;
                }
            }
        }
        "abolishment" => {
            let law = state.laws.iter().find(|l| agendas_by_id()[&l.id].name == outcome).map(|l| l.id.clone());
            if let Some(law) = law {
                discard_law(state, &law);
            }
        }
        "miscount" => {
            let Some(index) = state.laws.iter().position(|l| agendas_by_id()[&l.id].name == outcome) else {
                return Ok(());
            };
            let law = state.laws.remove(index);
            for planet in state.planets.values_mut() {
                planet.attachments.retain(|a| *a != law.id);
            }
            // Vote on it again as if it had just been revealed.
            let agenda = agenda_mut(state);
            agenda.card = Some(law.id.clone());
            agenda.votes = vec![];
            agenda.voted = vec![];
            agenda.result = None;
            agenda.predictions = None;
            agenda.barred = None;
            agenda.step = Some(AgendaStep::Revealed);
            log(state, format!("{} is voted on again.", agendas_by_id()[&law.id].name), LogExtra::default());
        }
        "mutiny" => {
            for id in voters_for(state, "For") {
                state.players.get_mut(&id).expect("player exists").bonus_victory_points +=
                    if outcome == "For" { 1 } else { -1 };
            }
        }
        "constitution" => {
            if outcome != "For" {
                return Ok(());
            }
            let laws: Vec<String> = state.laws.iter().map(|l| l.id.clone()).collect();
            for law in laws {
                discard_law(state, &law);
            }
            push_next_strategy_effect(
                state,
                NextStrategyEffect { kind: NextStrategyEffectKind::ExhaustHome, players: None },
            );
        }
        "execution" => {
            let Some(id) = player_by_name(state, Some(outcome)) else { return Ok(()) };
            discard_hand(state, id);
            if state.speaker == id {
                let order = clockwise_from(state, id);
                state.speaker = order.get(1).copied().unwrap_or(id);
                let text = format!("{} is now the speaker.", player_name(state, state.speaker));
                log(state, text, LogExtra::default());
            }
            state.executed = Some(id);
        }
        "schematics" => {
            if outcome != "Against" {
                return Ok(());
            }
            for id in everyone(state) {
                if state.players[&id].technologies.iter().any(|t| t == "ws" || t == "pws2") {
                    discard_hand(state, id);
                }
            }
        }
        "seed_empire" => {
            let points: Vec<i32> = everyone(state).iter().map(|&id| victory_points(state, id)).collect();
            // Math.max() of nothing is -Infinity, which no player matches.
            let target = if outcome == "For" { points.iter().copied().max() } else { points.iter().copied().min() };
            for id in everyone(state) {
                if Some(victory_points(state, id)) == target {
                    state.players.get_mut(&id).expect("player exists").bonus_victory_points += 1;
                }
            }
        }
        "shared_research" => {
            if outcome != "Against" {
                return Ok(());
            }
            for id in everyone(state) {
                let home = state.players[&id].home;
                place_command_token(state, id, home)?;
            }
        }
        "plowshares" => {
            for id in everyone(state) {
                if outcome == "Against" {
                    place_infantry_everywhere(state, id)?;
                    continue;
                }
                let mut destroyed = 0;
                let planets: Vec<(SystemKey, String)> =
                    controlled_planets(state, id).into_iter().map(|p| (p.system, p.name.clone())).collect();
                for (system, name) in planets {
                    let infantry = count_of(state.planets[&name].units.get(&id), UnitType::Infantry);
                    let half = (infantry + 1) / 2;
                    destroyed += destroy_units(state, id, &at(system, Some(&name)), UnitType::Infantry, half, None)?;
                }
                state.players.get_mut(&id).expect("player exists").trade_goods += destroyed;
            }
        }
        "unconventional" => {
            for id in voters_for(state, "For") {
                if outcome == "For" {
                    draw_action_cards(state, id, 2)?;
                } else {
                    discard_hand(state, id);
                }
            }
        }
        "wormhole_recon" => {
            if outcome != "Against" {
                return Ok(());
            }
            for id in everyone(state) {
                let keys: Vec<SystemKey> = systems_with_ships(state, id).iter().map(|s| s.key).collect();
                for key in keys {
                    if !wormholes_of(&state.systems[&key]).is_empty() {
                        place_command_token(state, id, key)?;
                    }
                }
            }
        }
        "wormhole_research" => {
            if outcome == "Against" {
                for id in voters_for(state, "Against") {
                    lose_command_token(state, id)?;
                }
                return Ok(());
            }
            for id in everyone(state) {
                if systems_with_ships(state, id).iter().any(|s| !wormholes_of(s).is_empty()) {
                    grant_research(state, id, 1);
                }
            }
            let keys: Vec<SystemKey> = state.systems.keys().copied().collect();
            for key in keys {
                let system = &state.systems[&key];
                if !wormholes_of(system).iter().any(|w| *w == Wormhole::Alpha || *w == Wormhole::Beta) {
                    continue;
                }
                let owners: Vec<PlayerId> = system.space.keys().copied().collect();
                for id in owners {
                    let ships: Vec<UnitType> =
                        unit_types(state.systems[&key].space.get(&id)).into_iter().filter(|&t| is_ship(t)).collect();
                    for kind in ships {
                        let count = count_of(state.systems[&key].space.get(&id), kind);
                        destroy_units(state, id, &at(key, None), kind, count, None)?;
                    }
                }
            }
        }
        "core_mining" => {
            let Some(planet) = state.planets.get(outcome) else { return Ok(()) };
            let system = planet.system;
            for owner in planet_owners(state, outcome) {
                if destroy_units(state, owner, &at(system, Some(outcome)), UnitType::Infantry, 1, None)? > 0 {
                    break;
                }
            }
        }
        "demilitarized_zone" => {
            let Some(planet) = state.planets.get(outcome) else { return Ok(()) };
            let system = planet.system;
            for owner in planet_owners(state, outcome) {
                for kind in unit_types(state.planets[outcome].units.get(&owner)) {
                    destroy_all_on(state, owner, system, outcome, kind)?;
                }
            }
        }
        "representative_government" | "rep_govt" => {
            if outcome == "Against" {
                let players = voters_for(state, "Against");
                push_next_strategy_effect(
                    state,
                    NextStrategyEffect { kind: NextStrategyEffectKind::ExhaustCultural, players: Some(players) },
                );
            }
        }
        "standardization" => {
            let Some(id) = player_by_name(state, Some(outcome)) else { return Ok(()) };
            let reinforcements = tokens_in_reinforcements(state, id);
            let player = state.players.get_mut(&id).expect("player exists");
            let available = player.pools.tactic + player.pools.fleet + player.pools.strategy + reinforcements;
            let tactic = available.min(3);
            let fleet = (available - tactic).min(3);
            player.pools = crate::state::CommandPools { tactic, fleet, strategy: (available - tactic - fleet).min(2) };
            enforce_fleet_supply(state, id)?;
        }
        "articles_war" => {
            if outcome != "Against" {
                return Ok(());
            }
            for id in voters_for(state, "For") {
                state.players.get_mut(&id).expect("player exists").trade_goods += 3;
            }
        }
        "checks" => {
            if outcome == "Against" {
                state.ready_limit = Some(3);
            }
        }
        "cladenstine" => {
            for id in everyone(state) {
                if outcome == "For" {
                    lose_command_token(state, id)?;
                    lose_command_token(state, id)?;
                } else {
                    lose_fleet_token(state, id, "Clandestine Operations")?;
                }
            }
        }
        "crisis" => {
            let card = state.strategy_cards.iter().find(|c| strategy_cards_by_id()[*c].name == outcome).cloned();
            let Some(card) = card else { return Ok(()) };
            let players = clockwise_from(state, state.speaker);
            let speaker = state.speaker;
            ask_secondaries(state, speaker, &card, &players, &players);
        }
        "minister_antiquities" => {
            if let Some(id) = player_by_name(state, Some(outcome)) {
                gain_relic(state, id, None)?;
            }
        }
        "nexus" => {
            if outcome != "Against" {
                return Ok(());
            }
            if let Some(mecatol) = state.planets.get(MECATOL_REX).map(|p| p.system) {
                state.systems.get_mut(&mecatol).expect("system exists").added_wormholes.push(Wormhole::Gamma);
            }
        }
        "censure" => gain_card_point(state, outcome),
        "rearmament" => {
            for id in everyone(state) {
                if outcome == "For" {
                    let home_key = state.players[&id].home;
                    let home = controlled_planets(state, id)
                        .into_iter()
                        .find(|p| p.system == home_key)
                        .map(|p| (p.system, p.name.clone()));
                    if let Some((system, name)) = home {
                        place_units(state, id, UnitType::Mech, 1, &at(system, Some(&name)))?;
                    }
                    continue;
                }
                for planet in state.planets.values_mut() {
                    let mechs = count_of(planet.units.get(&id), UnitType::Mech);
                    if mechs == 0 {
                        continue;
                    }
                    remove_units(&mut planet.units, id, UnitType::Mech, mechs, true)?;
                    add_units(&mut planet.units, id, UnitType::Infantry, mechs, 0);
                }
                for system in state.systems.values_mut() {
                    let mechs = count_of(system.space.get(&id), UnitType::Mech);
                    if mechs == 0 {
                        continue;
                    }
                    remove_units(&mut system.space, id, UnitType::Mech, mechs, true)?;
                    add_units(&mut system.space, id, UnitType::Infantry, mechs, 0);
                }
            }
        }
        "grant_reallocation" => {
            let Some(id) = player_by_name(state, Some(outcome)) else { return Ok(()) };
            ask(
                state,
                vec![NewPrompt::new(
                    id,
                    PromptBody::Effect {
                        reaction: Reaction::Ability { id: "grant_reallocation".to_string() },
                        context: WindowContext::default(),
                        optional: None,
                    },
                )],
            );
        }
        "warrant" => {
            let Some(id) = player_by_name(state, Some(outcome)) else { return Ok(()) };
            draw_secret_objective(state, id)?;
            draw_secret_objective(state, id)?;
        }
        "shard_of_the_throne" => gain_card_point(state, outcome),
        "crown_of_emphidia" => gain_card_point(state, outcome),
        _ => {}
    }
    Ok(())
}

fn gain_card_point(state: &mut GameState, outcome: &str) {
    let Some(id) = player_by_name(state, Some(outcome)) else { return };
    state.players.get_mut(&id).expect("player exists").bonus_victory_points += 1;
    let text = format!("{} gained 1 victory point ({} VP).", player_name(state, id), victory_points(state, id));
    log(state, text, LogExtra::default());
}

fn destroy_everything(state: &mut GameState, key: SystemKey) -> Result<()> {
    let owners: Vec<PlayerId> = state.systems[&key].space.keys().copied().collect();
    for id in owners {
        for kind in unit_types(state.systems[&key].space.get(&id)) {
            let count = count_of(state.systems[&key].space.get(&id), kind);
            destroy_units(state, id, &at(key, None), kind, count, None)?;
        }
    }
    for name in state.systems[&key].planets.clone() {
        for id in planet_owners(state, &name) {
            for kind in unit_types(state.planets[&name].units.get(&id)) {
                destroy_all_on(state, id, key, &name, kind)?;
            }
        }
    }
    Ok(())
}

/// Destroys a player's cheapest units in a system, up to `count`.
fn destroy_some(state: &mut GameState, id: PlayerId, key: SystemKey, count: i32) -> Result<()> {
    let mut places: Vec<Option<String>> = vec![None];
    places.extend(state.systems[&key].planets.iter().cloned().map(Some));
    let mut remaining = count;
    for kind in [
        UnitType::Fighter,
        UnitType::Infantry,
        UnitType::Destroyer,
        UnitType::Pds,
        UnitType::Cruiser,
        UnitType::Carrier,
        UnitType::Dreadnought,
        UnitType::Spacedock,
        UnitType::Flagship,
        UnitType::Warsun,
        UnitType::Mech,
    ] {
        for place in &places {
            if remaining <= 0 {
                return Ok(());
            }
            let group = match place {
                None => state.systems[&key].space.get(&id),
                Some(name) => state.planets[name].units.get(&id),
            };
            let here = count_of(group, kind);
            remaining -= destroy_units(state, id, &at(key, place.as_deref()), kind, remaining.min(here), None)?;
        }
    }
    Ok(())
}

// --- Predictions ------------------------------------------------------------------

/// Rider rewards and Galactic Threat, once the outcome is known.
fn resolve_predictions(state: &mut GameState, outcome: &str) -> Result<()> {
    let predictions = state.agenda.as_ref().and_then(|a| a.predictions.clone()).unwrap_or_default();
    for prediction in predictions {
        if prediction.outcome != outcome {
            let text = format!("{} predicted wrongly.", player_name(state, prediction.player));
            log(state, text, LogExtra::default());
            continue;
        }
        rider_reward(state, prediction.player, &prediction)?;
    }
    Ok(())
}

/// `RIDER_REWARDS[prediction.card]?.(state, id, prediction)`.
fn rider_reward(state: &mut GameState, id: PlayerId, prediction: &Prediction) -> Result<()> {
    match prediction.card.as_str() {
        "Construction Rider" => {
            let planets: Vec<_> = controlled_planets(state, id)
                .into_iter()
                .filter(|p| count_of(p.units.get(&id), UnitType::Spacedock) == 0 && !is_demilitarized(p))
                .collect();
            let planet = planets
                .iter()
                .find(|p| Some(&p.name) == prediction.planet.as_ref())
                .or_else(|| planets.iter().find(|p| !is_home_system(&state.systems[&p.system])))
                .or_else(|| planets.first())
                .map(|p| p.name.clone());
            if let Some(planet) = planet {
                place_structure(
                    state,
                    id,
                    &StructurePlacement { structure: StructureType::Spacedock, planet, as_mech: None },
                )?;
            }
        }
        "Diplomacy Rider" => {
            let systems: Vec<SystemKey> = controlled_planets(state, id).iter().map(|p| p.system).collect();
            let key = systems
                .iter()
                .copied()
                .find(|&k| Some(k) == prediction.system)
                .unwrap_or(state.players[&id].home);
            for other in everyone(state) {
                if other != id {
                    place_command_token(state, other, key)?;
                }
            }
        }
        "Imperial Rider" => {
            state.players.get_mut(&id).expect("player exists").bonus_victory_points += 1;
            let text = format!("{} gained 1 victory point.", player_name(state, id));
            log(state, text, LogExtra::player(id));
        }
        "Leadership Rider" => {
            ask(state, vec![NewPrompt::new(id, PromptBody::Redistribute { gained: 3 })]);
        }
        "Politics Rider" => {
            draw_action_cards(state, id, 3)?;
            state.speaker = id;
            let text = format!("{} is now the speaker.", player_name(state, id));
            log(state, text, LogExtra::default());
        }
        "Technology Rider" => grant_research(state, id, 1),
        "Keleres Rider" => {
            draw_action_cards(state, id, 1)?;
            state.players.get_mut(&id).expect("player exists").trade_goods += 2;
            let text = format!("{} gained 2 trade goods.", player_name(state, id));
            log(state, text, LogExtra::player(id));
        }
        // Odlynn Myrr: a trade good and a command token for each player who did not back the prediction.
        "Odlynn Myrr" => {
            let votes = &state.agenda.as_ref().expect("an agenda is being decided").votes;
            let against = active_players(state)
                .into_iter()
                .filter(|&other| {
                    other != id
                        && !votes.iter().any(|v| v.player == other && v.outcome == prediction.outcome && v.votes > 0)
                })
                .count() as i32;
            state.players.get_mut(&id).expect("player exists").trade_goods += against;
            gain_command_tokens(state, id, against, Pool::Tactic);
        }
        "Trade Rider" => {
            state.players.get_mut(&id).expect("player exists").trade_goods += 5;
            let text = format!("{} gained 5 trade goods.", player_name(state, id));
            log(state, text, LogExtra::player(id));
        }
        "Warfare Rider" => {
            let home = state.players[&id].home;
            let systems: Vec<SystemKey> = systems_with_ships(state, id).iter().map(|s| s.key).collect();
            let system = systems
                .iter()
                .copied()
                .find(|&k| Some(k) == prediction.system)
                .or_else(|| systems.iter().copied().find(|&k| k == home))
                .or_else(|| systems.first().copied());
            if let Some(system) = system {
                place_units(state, id, UnitType::Dreadnought, 1, &at(system, None))?;
            }
        }
        "Galactic Threat" => {
            let owned: HashSet<String> = state.players[&id].technologies.iter().cloned().collect();
            let result = state.agenda.as_ref().and_then(|a| a.result.clone());
            let voters = result.map_or_else(Vec::new, |r| voters_for(state, &r));
            let tech = voters
                .iter()
                .flat_map(|voter| state.players[voter].technologies.iter())
                .find(|t| !owned.contains(*t) && !is_faction_tech(t))
                .cloned();
            let Some(tech) = tech else { return Ok(()) };
            state.players.get_mut(&id).expect("player exists").technologies.push(tech);
            let text = format!("{} gained a technology through Galactic Threat.", player_name(state, id));
            log(state, text, LogExtra::player(id));
        }
        _ => {}
    }
    Ok(())
}

fn is_faction_tech(tech: &str) -> bool {
    technologies_by_id().get(tech).is_some_and(|t| t.faction.is_some())
}

// --- The next strategy phase ------------------------------------------------------

/// Effects agendas left for the start of the next strategy phase.
pub fn apply_next_strategy_effects(state: &mut GameState) {
    let effects = state.next_strategy_effects.take().unwrap_or_default();
    for effect in effects {
        let players = effect.players.clone().unwrap_or_else(|| everyone(state));
        for id in players {
            let planets: Vec<String> = controlled_planets(state, id).iter().map(|p| p.name.clone()).collect();
            let exhaust: Vec<String> = match effect.kind {
                NextStrategyEffectKind::ExhaustPerTech => {
                    // The engine picks the least valuable planets.
                    let count = state.players[&id].technologies.len();
                    let mut cheapest = planets.clone();
                    cheapest.sort_by(|a, b| planet_influence(state, a).cmp(&planet_influence(state, b)));
                    cheapest.into_iter().take(count).collect()
                }
                NextStrategyEffectKind::ExhaustSpecialty => {
                    planets.into_iter().filter(|p| !planet_tech_specialties(state, p).is_empty()).collect()
                }
                NextStrategyEffectKind::ExhaustHome => {
                    let home = state.players[&id].home;
                    planets.into_iter().filter(|p| state.planets[p].system == home).collect()
                }
                NextStrategyEffectKind::ExhaustCultural => planets
                    .into_iter()
                    .filter(|p| planet_traits(state, p).contains(&PlanetTrait::Cultural))
                    .collect(),
            };
            for name in exhaust {
                state.planets.get_mut(&name).expect("planet exists").exhausted = true;
            }
        }
    }
}
