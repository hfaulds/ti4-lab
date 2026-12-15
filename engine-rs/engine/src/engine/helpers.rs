//! Port of app/game/engine/helpers.ts: randomness, the log and prompts,
//! players, units and cards.
use std::borrow::Cow;

use crate::data::{
    action_cards_by_id, is_ground_force, is_ship, strategy_cards_by_id, unit_for, unit_limit, units_by_id,
    UnitData, INFINITY,
};
use crate::engine::{GameError, Result};
use crate::rng;
use crate::state::{
    CombatRoll, Deck, Forces, GameState, LogEntry, PlayerId, PlayerState, Prompt, PromptBody, UnitCounts,
    UnitGroup, UnitStack, UnitType,
};

pub const MAX_ACTION_CARDS: i32 = 7;
pub const MAX_SECRET_OBJECTIVES: i32 = 3;
const MAX_LOG_ENTRIES: usize = 500;

/// `fail`: the error to return, as `return Err(fail(...))` or `fail(...)?`.
pub fn fail<T>(message: impl Into<String>) -> Result<T> {
    Err(GameError::new(message))
}

/// `ensure`: an error unless the condition holds.
pub fn ensure(condition: bool, message: impl Into<String>) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(GameError::new(message))
    }
}

// --- Randomness -----------------------------------------------------------
// The generator state lives in the game so that replaying the same actions
// against the same starting state always produces the same dice and draws.

pub fn random(state: &mut GameState) -> f64 {
    rng::random(&mut state.rng)
}

pub fn roll_die(state: &mut GameState) -> i32 {
    rng::roll_die(&mut state.rng)
}

pub fn shuffle<T: Clone>(state: &mut GameState, items: &[T]) -> Vec<T> {
    rng::shuffle(&mut state.rng, items)
}

/// Draws from a deck, reshuffling the discard pile when it runs out. Takes
/// the generator and the deck rather than the state, since every deck lives
/// in the state: `draw(&mut state.rng, &mut state.decks.action_cards)`.
pub fn draw(rng: &mut i32, deck: &mut Deck) -> Option<String> {
    if deck.draw.is_empty() && !deck.discard.is_empty() {
        deck.draw = rng::shuffle(rng, &deck.discard);
        deck.discard = Vec::new();
    }
    if deck.draw.is_empty() {
        None
    } else {
        Some(deck.draw.remove(0))
    }
}

// --- Log and prompts ------------------------------------------------------

/// The optional fields of a log entry (`extra` in `log`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LogExtra {
    pub player: Option<PlayerId>,
    pub rolls: Option<Vec<CombatRoll>>,
    pub manual: Option<bool>,
    pub visible_to: Option<Vec<PlayerId>>,
}

impl LogExtra {
    /// `{ player: id }`, the usual extra.
    pub fn player(id: PlayerId) -> Self {
        LogExtra { player: Some(id), ..Default::default() }
    }
}

pub fn log(state: &mut GameState, text: impl Into<String>, extra: LogExtra) {
    let id = state.next_id;
    state.next_id += 1;
    state.log.push(LogEntry {
        id,
        round: state.round,
        phase: state.phase,
        player: extra.player,
        text: text.into(),
        rolls: extra.rolls,
        manual: extra.manual,
        visible_to: extra.visible_to,
    });
    if state.log.len() > MAX_LOG_ENTRIES {
        let excess = state.log.len() - MAX_LOG_ENTRIES;
        state.log.drain(0..excess);
    }
}

/// `NewPrompt`: a prompt before it has an id and group.
#[derive(Debug, Clone, PartialEq)]
pub struct NewPrompt {
    pub player: PlayerId,
    pub body: PromptBody,
}

impl NewPrompt {
    pub fn new(player: PlayerId, body: PromptBody) -> Self {
        NewPrompt { player, body }
    }
}

/// Queues decisions ahead of anything already waiting. Prompts queued in the
/// same call may be answered in any order; later groups wait for them.
pub fn ask(state: &mut GameState, prompts: Vec<NewPrompt>) {
    if prompts.is_empty() {
        return;
    }
    let group = state.next_id;
    state.next_id += 1;
    let mut queued = Vec::with_capacity(prompts.len());
    for prompt in prompts {
        let id = state.next_id;
        state.next_id += 1;
        queued.push(Prompt { id, player: prompt.player, group, body: prompt.body });
    }
    state.prompts.splice(0..0, queued);
}

/// A prompt's `kind`, as the TypeScript string.
pub fn prompt_kind(body: &PromptBody) -> &'static str {
    match body {
        PromptBody::ChooseSecret { .. } => "chooseSecret",
        PromptBody::ChooseStartingTech { .. } => "chooseStartingTech",
        PromptBody::PlaceStartingUnits { .. } => "placeStartingUnits",
        PromptBody::Secondary { .. } => "secondary",
        PromptBody::PoliticsAgenda { .. } => "politicsAgenda",
        PromptBody::SpaceCannon { .. } => "spaceCannon",
        PromptBody::AssignHits { .. } => "assignHits",
        PromptBody::AnnounceRetreat { .. } => "announceRetreat",
        PromptBody::ScoreObjectives {} => "scoreObjectives",
        PromptBody::Redistribute { .. } => "redistribute",
        PromptBody::DiscardActionCards { .. } => "discardActionCards",
        PromptBody::ReturnSecret {} => "returnSecret",
        PromptBody::Vote {} => "vote",
        PromptBody::BreakTie { .. } => "breakTie",
        PromptBody::Research { .. } => "research",
        PromptBody::Window { .. } => "window",
        PromptBody::Effect { .. } => "effect",
        PromptBody::Resolve { .. } => "resolve",
    }
}

/// Prompts that can be answered right now.
pub fn open_prompts(state: &GameState) -> Vec<&Prompt> {
    let Some(first) = state.prompts.first() else { return Vec::new() };
    state.prompts.iter().filter(|p| p.group == first.group).collect()
}

/// Takes the open prompt of a kind (a `prompt_kind` string) owed by a player.
pub fn take_prompt(state: &mut GameState, player: PlayerId, kind: &str, prompt_id: Option<i32>) -> Result<Prompt> {
    let found = open_prompts(state)
        .into_iter()
        .find(|p| p.player == player && prompt_kind(&p.body) == kind && prompt_id.is_none_or(|id| p.id == id))
        .map(|p| p.id);
    let Some(id) = found else { return fail("There is nothing waiting on you for that.") };
    let index = state.prompts.iter().position(|p| p.id == id).expect("prompt is queued");
    let prompt = state.prompts[index].clone();
    state.prompts.retain(|p| p.id != id);
    Ok(prompt)
}

// --- Players --------------------------------------------------------------

pub fn player_of(state: &GameState, id: PlayerId) -> Result<&PlayerState> {
    match state.players.get(&id) {
        Some(player) => Ok(player),
        None => fail(format!("Unknown player {id}.")),
    }
}

pub fn player_of_mut(state: &mut GameState, id: PlayerId) -> Result<&mut PlayerState> {
    match state.players.get_mut(&id) {
        Some(player) => Ok(player),
        None => fail(format!("Unknown player {id}.")),
    }
}

pub fn player_name(state: &GameState, id: PlayerId) -> String {
    match state.players.get(&id) {
        Some(player) => player.name.clone(),
        None => format!("Player {id}"),
    }
}

pub fn active_players(state: &GameState) -> Vec<PlayerId> {
    state.seating.iter().copied().filter(|id| !state.players[id].eliminated).collect()
}

/// Seats clockwise starting from `from` (inclusive).
pub fn clockwise_from(state: &GameState, from: PlayerId) -> Vec<PlayerId> {
    let seats = active_players(state);
    let start = seats.iter().position(|&s| s == from).unwrap_or(0);
    let mut result = seats[start..].to_vec();
    result.extend_from_slice(&seats[..start]);
    result
}

pub fn initiative_of(state: &GameState, id: PlayerId) -> i32 {
    if state.zero_token == Some(id) {
        return 0;
    }
    state.players[&id]
        .strategy_cards
        .iter()
        .map(|card| strategy_cards_by_id().get(&card.id).map_or(99, |c| c.initiative))
        .min()
        .unwrap_or(99)
}

/// Players in initiative order; clockwise from the speaker without cards.
pub fn initiative_order(state: &GameState) -> Vec<PlayerId> {
    let seats = clockwise_from(state, state.speaker);
    let index = |id: PlayerId| seats.iter().position(|&s| s == id).map_or(-1, |i| i as i64);
    let mut order = seats.clone();
    order.sort_by(|&a, &b| {
        initiative_of(state, a)
            .cmp(&initiative_of(state, b))
            .then_with(|| index(a).cmp(&index(b)))
    });
    order
}

pub fn total_tokens(player: &PlayerState) -> i32 {
    player.pools.tactic + player.pools.fleet + player.pools.strategy
}

pub const COMMAND_TOKEN_LIMIT: i32 = 16;

pub fn tokens_on_board(state: &GameState, id: PlayerId) -> i32 {
    state.systems.values().filter(|s| s.command_tokens.contains(&id)).count() as i32
}

/// Tokens of a player sitting in other players' fleet pools (Mahact Edict).
pub fn tokens_held_by_others(state: &GameState, id: PlayerId) -> i32 {
    state
        .seating
        .iter()
        .map(|other| {
            state.players[other].edict_tokens.as_ref().map_or(0, |t| t.iter().filter(|&&t| t == id).count() as i32)
        })
        .sum()
}

pub fn tokens_in_reinforcements(state: &GameState, id: PlayerId) -> i32 {
    COMMAND_TOKEN_LIMIT
        - total_tokens(&state.players[&id])
        - tokens_on_board(state, id)
        - tokens_held_by_others(state, id)
}

pub fn has_tech(state: &GameState, id: PlayerId, techs: &[&str]) -> bool {
    let owned = &state.players[&id].technologies;
    techs.iter().any(|tech| owned.iter().any(|t| t == tech))
}

/// The unit a player fields for a type, with the changes some relics,
/// breakthroughs and flags make to it.
pub fn unit_of(state: &GameState, id: PlayerId, kind: UnitType) -> Option<Cow<'static, UnitData>> {
    let player = &state.players[&id];
    // Eidolon is flipped to Z-Grav Eidolon for the space combat it fights in.
    if kind == UnitType::Mech {
        let zgrav = format!("zgrav:{id}");
        let flipped = state
            .tactical
            .as_ref()
            .and_then(|t| t.space_combat.as_ref())
            .and_then(|c| c.flags.as_ref())
            .is_some_and(|flags| flags.contains(&zgrav));
        if flipped {
            if let Some(unit) = units_by_id().get("naaz_mech_space") {
                return Some(Cow::Borrowed(*unit));
            }
        }
    }
    let unit = unit_for(player.faction, kind, &player.technologies, &state.options.expansions);
    if kind == UnitType::Spacedock {
        if let Some(unit) = unit {
            if player.relics.iter().any(|r| r == "lightrailordnance") {
                let mut armed = unit.clone();
                armed.space_cannon = Some(5);
                armed.space_cannon_dice = Some(2);
                armed.deep_space_cannon = Some(true);
                return Some(Cow::Owned(armed));
            }
        }
    }
    // The Table's Grace: the Mentak's Cruiser II becomes the Corsair.
    if kind == UnitType::Cruiser
        && unit.is_some_and(|u| u.id == "cruiser2")
        && player.breakthrough.as_ref().is_some_and(|b| b.unlocked && b.id == "mentakbt")
    {
        if let Some(corsair) = units_by_id().get("mentak_cruiser3") {
            return Some(Cow::Borrowed(*corsair));
        }
    }
    unit.map(Cow::Borrowed)
}

/// Whether a unit moves on its own: ships, and space-only units with a move
/// value, such as the Saar Floating Factory, which "can move and retreat as
/// if it were a ship".
pub fn moves_as_ship(state: &GameState, id: PlayerId, kind: UnitType) -> bool {
    if is_ship(kind) {
        return true;
    }
    unit_of(state, id, kind).is_some_and(|u| u.space_only == Some(true) && u.movement.is_some_and(|m| m != 0))
}

pub fn require_unit(state: &GameState, id: PlayerId, kind: UnitType) -> Result<Cow<'static, UnitData>> {
    match unit_of(state, id, kind) {
        Some(unit) => Ok(unit),
        None => fail(format!("{} cannot field that unit.", player_name(state, id))),
    }
}

// --- Units ----------------------------------------------------------------

pub fn count_of(group: Option<&UnitGroup>, kind: UnitType) -> i32 {
    group.and_then(|g| g.get(&kind)).map_or(0, |s| s.count)
}

pub fn unit_types(group: Option<&UnitGroup>) -> Vec<UnitType> {
    let Some(group) = group else { return Vec::new() };
    group.iter().filter(|(_, s)| s.count > 0).map(|(&t, _)| t).collect()
}

/// Accepts every unit type: `totalUnits`' default filter.
pub fn any_unit(_: UnitType) -> bool {
    true
}

/// Units in a group whose type passes the filter (`any_unit` for all).
pub fn total_units(group: Option<&UnitGroup>, filter: impl Fn(UnitType) -> bool) -> i32 {
    unit_types(group).into_iter().filter(|&t| filter(t)).map(|t| count_of(group, t)).sum()
}

pub fn has_ships(group: Option<&UnitGroup>) -> bool {
    total_units(group, is_ship) > 0
}

pub fn has_ground_forces(group: Option<&UnitGroup>) -> bool {
    total_units(group, is_ground_force) > 0
}

pub fn players_with(forces: &Forces, test: impl Fn(&UnitGroup) -> bool) -> Vec<PlayerId> {
    forces.iter().filter(|(_, g)| test(g)).map(|(&id, _)| id).collect()
}

/// `addUnits`; `damaged` is 0 in the usual call.
pub fn add_units(forces: &mut Forces, player: PlayerId, kind: UnitType, count: i32, damaged: i32) {
    if count <= 0 {
        return;
    }
    let group = forces.entry(player).or_default();
    let stack = group.entry(kind).or_insert(UnitStack { count: 0, damaged: 0, galvanized: None });
    stack.count += count;
    stack.damaged += damaged;
}

/// Removes units, taking damaged ones first unless told otherwise
/// (`prefer_damaged` is true in the usual call). Returns how many damaged
/// units were removed.
pub fn remove_units(
    forces: &mut Forces,
    player: PlayerId,
    kind: UnitType,
    count: i32,
    prefer_damaged: bool,
) -> Result<i32> {
    if count <= 0 {
        return Ok(0);
    }
    let Some(group) = forces.get_mut(&player) else {
        return fail(format!("Not enough {} there.", crate::data::unit_type_str(kind)));
    };
    let Some(stack) = group.get_mut(&kind).filter(|s| s.count >= count) else {
        return fail(format!("Not enough {} there.", crate::data::unit_type_str(kind)));
    };
    let healthy = stack.count - stack.damaged;
    let damaged_removed = if prefer_damaged { stack.damaged.min(count) } else { 0.max(count - healthy) };
    stack.count -= count;
    stack.damaged -= damaged_removed;
    // Galvanize tokens stay with the units that remain, as far as they go.
    if let Some(galvanized) = stack.galvanized {
        if galvanized != 0 {
            let kept = galvanized.min(stack.count);
            stack.galvanized = if kept == 0 { None } else { Some(kept) };
        }
    }
    if stack.count == 0 {
        group.shift_remove(&kind);
    }
    if group.is_empty() {
        forces.remove(&player);
    }
    Ok(damaged_removed)
}

pub fn galvanized_in(group: Option<&UnitGroup>, kind: UnitType) -> i32 {
    group.and_then(|g| g.get(&kind)).and_then(|s| s.galvanized).unwrap_or(0)
}

/// Galvanizes up to `count` (1 in the usual call) more units of a type in a
/// group. Returns how many.
pub fn galvanize(group: Option<&mut UnitGroup>, kind: UnitType, count: i32) -> i32 {
    let Some(stack) = group.and_then(|g| g.get_mut(&kind)) else { return 0 };
    let added = count.min(stack.count - stack.galvanized.unwrap_or(0));
    if added > 0 {
        stack.galvanized = Some(stack.galvanized.unwrap_or(0) + added);
    }
    added.max(0)
}

pub fn entries(counts: Option<&UnitCounts>) -> Vec<(UnitType, i32)> {
    let Some(counts) = counts else { return Vec::new() };
    counts.iter().filter(|(_, &c)| c > 0).map(|(&t, &c)| (t, c)).collect()
}

pub fn sum_counts(counts: Option<&UnitCounts>) -> i32 {
    entries(counts).iter().map(|(_, c)| c).sum()
}

pub fn units_on_board(state: &GameState, id: PlayerId, kind: UnitType) -> i32 {
    let mut total = 0;
    for system in state.systems.values() {
        total += count_of(system.space.get(&id), kind);
    }
    for planet in state.planets.values() {
        total += count_of(planet.units.get(&id), kind);
    }
    total
}

/// A player's units held captive by the Vuil'raith.
pub fn units_captured(state: &GameState, id: PlayerId, kind: UnitType) -> i32 {
    state
        .seating
        .iter()
        .map(|other| {
            state.players[other]
                .captured
                .as_ref()
                .map_or(0, |c| c.iter().filter(|c| c.owner == id && c.unit == kind).map(|c| c.count).sum())
        })
        .sum()
}

/// Units held off the board on cards (Crimson Legionnaire II).
fn units_on_cards(state: &GameState, id: PlayerId, kind: UnitType) -> i32 {
    if kind == UnitType::Infantry {
        state.players[&id].reviving_legionnaires.unwrap_or(0)
    } else {
        0
    }
}

/// Units left in reinforcements; `INFINITY` for fighters and infantry.
pub fn units_available(state: &GameState, id: PlayerId, kind: UnitType) -> i32 {
    let limit = unit_limit(kind);
    let used = units_on_board(state, id, kind) + units_captured(state, id, kind) + units_on_cards(state, id, kind);
    if limit == INFINITY {
        INFINITY
    } else {
        limit - used
    }
}

// --- Cards ----------------------------------------------------------------

/// Action cards a player may keep: 7, 3 under Executive Sanctions, any for
/// the Yssaril (`INFINITY`).
pub fn hand_limit(state: &GameState, id: PlayerId) -> i32 {
    // Crafty
    if state.players[&id].faction == crate::state::FactionId::Yssaril {
        return INFINITY;
    }
    let sanctions = state.laws.iter().any(|law| law.id == "sanctions" && law.outcome.as_deref() != Some("Against"));
    if sanctions {
        3
    } else {
        MAX_ACTION_CARDS
    }
}

pub fn draw_action_cards(state: &mut GameState, id: PlayerId, count: i32) -> Result<()> {
    let player = player_of(state, id)?;
    // Scheming: one more card, then one discarded.
    let scheming = count > 0 && player.faction == crate::state::FactionId::Yssaril;
    let count = if scheming { count + 1 } else { count };
    let mut drawn = 0;
    for _ in 0..count {
        let Some(card) = draw(&mut state.rng, &mut state.decks.action_cards) else { break };
        state.players.get_mut(&id).expect("player exists").action_cards.push(card);
        drawn += 1;
    }
    let name = state.players[&id].name.clone();
    if drawn > 0 {
        log(
            state,
            format!("{name} drew {drawn} action card{}.", if drawn == 1 { "" } else { "s" }),
            LogExtra::player(id),
        );
    }
    if scheming && drawn > 0 {
        ask(
            state,
            vec![NewPrompt::new(
                id,
                PromptBody::DiscardActionCards { count: 1, reason: Some(crate::state::DiscardReason::Scheming) },
            )],
        );
        return Ok(());
    }
    let limit = hand_limit(state, id);
    let held = state.players[&id].action_cards.len() as i32;
    let excess = if limit == INFINITY { -1 } else { held - limit };
    if excess > 0
        && !state
            .prompts
            .iter()
            .any(|p| matches!(p.body, PromptBody::DiscardActionCards { .. }) && p.player == id)
    {
        ask(state, vec![NewPrompt::new(id, PromptBody::DiscardActionCards { count: excess, reason: None })]);
    }
    Ok(())
}

/// Secret objectives a player may hold, scored or not: 1 more with The Obsidian.
pub fn secret_objective_limit(state: &GameState, id: PlayerId) -> i32 {
    MAX_SECRET_OBJECTIVES + i32::from(state.players[&id].relics.iter().any(|r| r == "obsidian"))
}

pub fn draw_secret_objective(state: &mut GameState, id: PlayerId) -> Result<()> {
    player_of(state, id)?;
    let Some(card) = draw(&mut state.rng, &mut state.decks.secret_objectives) else { return Ok(()) };
    let player = state.players.get_mut(&id).expect("player exists");
    player.secret_objectives.push(card);
    let name = player.name.clone();
    log(state, format!("{name} drew a secret objective."), LogExtra::player(id));
    let player = &state.players[&id];
    let held = (player.secret_objectives.len() + player.scored_secrets.len()) as i32;
    let asked = state.prompts.iter().any(|p| matches!(p.body, PromptBody::ReturnSecret {}) && p.player == id);
    if held > secret_objective_limit(state, id) && !asked {
        ask(state, vec![NewPrompt::new(id, PromptBody::ReturnSecret {})]);
    }
    Ok(())
}

pub fn action_card_name(id: &str) -> String {
    action_cards_by_id().get(id).map_or_else(|| id.to_string(), |c| c.name.clone())
}

pub fn describe_rolls(rolls: &[CombatRoll]) -> String {
    rolls
        .iter()
        .map(|r| {
            let dice: Vec<String> = r.dice.iter().map(|d| d.to_string()).collect();
            format!("{} [{}] vs {}", crate::data::unit_type_str(r.unit), dice.join(", "), r.target)
        })
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn plural(count: i32, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn add_and_remove_keep_key_order() {
        let mut forces: Forces = BTreeMap::new();
        add_units(&mut forces, 2, UnitType::Carrier, 1, 0);
        add_units(&mut forces, 2, UnitType::Fighter, 3, 0);
        add_units(&mut forces, 2, UnitType::Cruiser, 2, 1);
        add_units(&mut forces, 1, UnitType::Infantry, 0, 0);
        assert!(!forces.contains_key(&1));
        let order: Vec<UnitType> = forces[&2].keys().copied().collect();
        assert_eq!(order, vec![UnitType::Carrier, UnitType::Fighter, UnitType::Cruiser]);

        assert_eq!(remove_units(&mut forces, 2, UnitType::Fighter, 3, true), Ok(0));
        let order: Vec<UnitType> = forces[&2].keys().copied().collect();
        assert_eq!(order, vec![UnitType::Carrier, UnitType::Cruiser]);
        add_units(&mut forces, 2, UnitType::Fighter, 1, 0);
        let order: Vec<UnitType> = forces[&2].keys().copied().collect();
        assert_eq!(order, vec![UnitType::Carrier, UnitType::Cruiser, UnitType::Fighter]);

        // Damaged first by default; healthy first otherwise.
        assert_eq!(remove_units(&mut forces, 2, UnitType::Cruiser, 1, false), Ok(0));
        assert_eq!(forces[&2][&UnitType::Cruiser].damaged, 1);
        assert_eq!(remove_units(&mut forces, 2, UnitType::Cruiser, 1, true), Ok(1));
        assert_eq!(
            remove_units(&mut forces, 2, UnitType::Dreadnought, 1, true),
            Err(GameError::new("Not enough dreadnought there."))
        );
        assert_eq!(
            remove_units(&mut forces, 2, UnitType::Carrier, 2, true),
            Err(GameError::new("Not enough carrier there."))
        );
        remove_units(&mut forces, 2, UnitType::Carrier, 1, true).unwrap();
        remove_units(&mut forces, 2, UnitType::Fighter, 1, true).unwrap();
        assert!(forces.is_empty());
    }

    #[test]
    fn galvanize_tokens_follow_units() {
        let mut forces: Forces = BTreeMap::new();
        add_units(&mut forces, 1, UnitType::Infantry, 3, 0);
        assert_eq!(galvanize(forces.get_mut(&1), UnitType::Infantry, 5), 3);
        assert_eq!(galvanize(forces.get_mut(&1), UnitType::Infantry, 1), 0);
        remove_units(&mut forces, 1, UnitType::Infantry, 2, true).unwrap();
        assert_eq!(galvanized_in(forces.get(&1), UnitType::Infantry), 1);
        assert_eq!(galvanize(forces.get_mut(&1), UnitType::Mech, 1), 0);
    }

    #[test]
    fn text_helpers() {
        assert_eq!(plural(1, "trade good"), "1 trade good");
        assert_eq!(plural(0, "trade good"), "0 trade goods");
        assert_eq!(plural(3, "commodity"), "3 commoditys");
        let rolls = vec![
            CombatRoll { player: 1, unit: UnitType::Spacedock, target: 9, dice: vec![3, 10], hits: 1, modifier: None },
            CombatRoll { player: 1, unit: UnitType::Pds, target: 6, dice: vec![], hits: 0, modifier: None },
        ];
        assert_eq!(describe_rolls(&rolls), "spacedock [3, 10] vs 9; pds [] vs 6");
        assert_eq!(action_card_name("nope"), "nope");
    }

    #[test]
    fn draw_reshuffles_discard() {
        let mut rng = 7;
        let mut deck = Deck { draw: vec![], discard: vec!["a".into(), "b".into(), "c".into()] };
        let first = draw(&mut rng, &mut deck);
        assert!(first.is_some());
        assert_eq!(deck.draw.len(), 2);
        assert!(deck.discard.is_empty());
        let mut empty = Deck { draw: vec![], discard: vec![] };
        assert_eq!(draw(&mut rng, &mut empty), None);
    }
}
