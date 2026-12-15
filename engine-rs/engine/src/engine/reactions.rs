//! Port of app/game/engine/reactions.ts: playing action cards and promissory
//! notes and using abilities: the windows in which players may react, and the
//! effects waiting to resolve while other players decide whether to cancel them.
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use crate::actions::{AbilitySource, GameAction};
use crate::data::{
    abilities_by_id, action_cards_by_id, agendas_by_id, explorations_by_id, faction_setup_for, leaders_by_id,
    promissory_notes_by_id, relics_by_id, technologies_by_id, units_by_id, ALL_UNIT_TYPES,
};
use crate::engine::board::is_legendary;
use crate::engine::effects::{effects, Effect, EffectArea, EffectTable};
use crate::engine::helpers::{
    ask, clockwise_from, ensure, fail, log, open_prompts, player_name, player_of, take_prompt, unit_of, LogExtra,
    NewPrompt,
};
use crate::engine::leaders::{spend_leader, unlock_commander, usable_leaders};
use crate::engine::phases::{break_duress, require_action};
use crate::engine::Result;
use crate::state::{
    EffectTargets, FactionId, GameState, PendingEffect, Phase, PlayerId, Prompt, PromptBody, PromissoryNote,
    Reaction, UnitType, WindowContext, WindowId,
};

/// `UNIT_TYPES`: `Object.keys(UNIT_NAMES)`.
const UNIT_TYPES: [UnitType; 11] = ALL_UNIT_TYPES;

// --- What a player can use ----------------------------------------------------

pub fn effect_for(reaction: &Reaction) -> Option<&'static Effect> {
    let all = effects();
    match reaction {
        Reaction::ActionCard { id } => {
            let card = action_cards_by_id().get(id)?;
            all.action_cards.get(card.name.as_str())
        }
        Reaction::Ability { id } => all.abilities.get(id.as_str()),
        Reaction::PromissoryNote { id, .. } => all.notes.get(id.as_str()),
        Reaction::Leader { id } => all.leaders.get(id.as_str()),
        Reaction::Relic { id } => all.relics.get(id.as_str()),
        Reaction::Exploration { id } => {
            let card = explorations_by_id().get(id)?;
            all.explorations.get(card.name.as_str())
        }
        Reaction::Planet { id } => all.planets.get(id.as_str()),
    }
}

pub fn reaction_name(reaction: &Reaction) -> String {
    match reaction {
        Reaction::ActionCard { id } => action_cards_by_id().get(id).map_or_else(|| id.clone(), |c| c.name.clone()),
        Reaction::PromissoryNote { id, .. } => {
            promissory_notes_by_id().get(id).map_or_else(|| id.clone(), |c| c.name.clone())
        }
        Reaction::Ability { id } => ability_name(id),
        Reaction::Leader { id } => leaders_by_id().get(id).map_or_else(|| id.clone(), |c| c.name.clone()),
        Reaction::Relic { id } => relics_by_id().get(id).map_or_else(|| id.clone(), |c| c.name.clone()),
        Reaction::Exploration { id } => explorations_by_id().get(id).map_or_else(|| id.clone(), |c| c.name.clone()),
        Reaction::Planet { id } => id.clone(),
    }
}

fn ability_name(id: &str) -> String {
    if let Some(a) = abilities_by_id().get(id) {
        return a.name.clone();
    }
    if let Some(t) = technologies_by_id().get(id) {
        return t.name.clone();
    }
    if let Some(u) = units_by_id().get(id) {
        return u.name.clone();
    }
    if let Some(a) = agendas_by_id().get(id) {
        return a.name.clone();
    }
    id.to_string()
}

/// Players the Political Secret note has silenced for the current agenda.
pub fn is_silenced(state: &GameState, id: PlayerId) -> bool {
    state.agenda.as_ref().and_then(|a| a.silenced.as_ref()).is_some_and(|s| s.contains(&id))
}

pub fn can_play_action_cards(state: &GameState, id: PlayerId) -> bool {
    if is_silenced(state, id) {
        return false;
    }
    // Political Censure
    if state.laws.iter().any(|law| law.id == "censure" && law.owner == Some(id)) {
        return false;
    }
    // Transparasteel Plating: passed players stay quiet on the Yssaril turn.
    if let Some(active) = state.active_player {
        if state.phase == Phase::Action
            && active != id
            && state.players[&id].passed
            && state.players[&active].technologies.iter().any(|t| t == "tp")
        {
            return false;
        }
    }
    true
}

/// Faction abilities, technologies, unit abilities and laws a player owns,
/// by id. Faction abilities are left out while the player is silenced.
/// `unit_types` are the unit types whose abilities to include (`UNIT_TYPES`
/// in the usual call).
pub fn owned_abilities(state: &GameState, id: PlayerId, unit_types: &[UnitType]) -> Vec<String> {
    let player = &state.players[&id];
    let mut owned: Vec<String> = Vec::new();
    if !is_silenced(state, id) {
        if let Some(setup) = faction_setup_for(player.faction, player.faction_variant) {
            owned.extend(setup.abilities.iter().cloned());
        }
    }
    owned.extend(player.technologies.iter().cloned());
    for &kind in unit_types {
        if let Some(unit) = unit_of(state, id, kind) {
            if unit.ability.is_some() {
                owned.push(unit.id.clone());
            }
        }
    }
    owned.extend(state.laws.iter().filter(|law| law.owner == Some(id)).map(|law| law.id.clone()));
    // Thunder's Edge: the breakthrough, once gained, and expeditions.
    if let Some(breakthrough) = &player.breakthrough {
        if breakthrough.unlocked {
            owned.push(breakthrough.id.clone());
        }
    }
    if state.expedition.as_ref().is_some_and(|e| e.contains(&None)) {
        owned.push("expedition".to_string());
    }
    owned
}

pub fn owns_ability(state: &GameState, id: PlayerId, ability: &str) -> bool {
    owned_abilities(state, id, &UNIT_TYPES).iter().any(|a| a == ability)
}

/// Whether an ability is one printed on the player's faction sheet.
pub fn is_faction_ability(state: &GameState, id: PlayerId, ability: &str) -> bool {
    let player = &state.players[&id];
    faction_setup_for(player.faction, player.faction_variant).is_some_and(|s| s.abilities.iter().any(|a| a == ability))
}

/// Legendary planets a player controls with their ability ready, by name.
fn legendary_planets(state: &GameState, id: PlayerId) -> Vec<String> {
    state
        .planets
        .values()
        .filter(|p| p.controller == Some(id) && p.legendary_exhausted != Some(true) && is_legendary(state, &p.name))
        .map(|p| p.name.clone())
        .collect()
}

/// Exploration cards a player holds that can be used: fragments and play-area cards.
fn held_explorations(state: &GameState, id: PlayerId) -> Vec<String> {
    let player = &state.players[&id];
    let mut held = player.relic_fragments.clone();
    held.extend(player.exploration_cards.iter().flatten().cloned());
    held
}

fn holds(state: &GameState, id: PlayerId, reaction: &Reaction) -> bool {
    let player = &state.players[&id];
    match reaction {
        Reaction::ActionCard { id: card } => player.action_cards.contains(card) && can_play_action_cards(state, id),
        Reaction::Ability { id: ability } => owns_ability(state, id, ability),
        Reaction::PromissoryNote { id: note, owner } => {
            *owner != id && player.promissory_notes.iter().any(|n| &n.id == note && n.owner == *owner)
        }
        Reaction::Leader { id: leader } => usable_leaders(state, id).contains(leader),
        Reaction::Relic { id: relic } => player.relics.contains(relic),
        Reaction::Exploration { id: card } => held_explorations(state, id).contains(card),
        Reaction::Planet { id: planet } => legendary_planets(state, id).contains(planet),
    }
}

/// The kinds of reaction, in the order of `EFFECT_TABLES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    ActionCard,
    Ability,
    PromissoryNote,
    Leader,
    Relic,
    Exploration,
    Planet,
}

/// The effect table each kind of reaction is looked up in.
fn effect_tables(all: &'static EffectArea) -> [(Kind, &'static EffectTable); 7] {
    [
        (Kind::ActionCard, &all.action_cards),
        (Kind::Ability, &all.abilities),
        (Kind::PromissoryNote, &all.notes),
        (Kind::Leader, &all.leaders),
        (Kind::Relic, &all.relics),
        (Kind::Exploration, &all.explorations),
        (Kind::Planet, &all.planets),
    ]
}

/// What can respond in one window: the kinds with any effect there, and the
/// unit types whose abilities can.
#[derive(Debug, Default)]
struct WindowIndex {
    kinds: HashSet<Kind>,
    unit_types: Vec<UnitType>,
}

/// `windowIndex`: built for every window at once, which gives the same index
/// as building each on first use. `None` for a window no effect responds in.
fn window_index(window: WindowId) -> Option<&'static WindowIndex> {
    static INDEXES: OnceLock<HashMap<WindowId, WindowIndex>> = OnceLock::new();
    let indexes = INDEXES.get_or_init(|| {
        let mut kinds: HashMap<WindowId, HashSet<Kind>> = HashMap::new();
        let mut unit_types: HashMap<WindowId, HashSet<UnitType>> = HashMap::new();
        for (kind, table) in effect_tables(effects()) {
            for (id, effect) in table {
                for &window in effect.windows.iter().flatten() {
                    kinds.entry(window).or_default().insert(kind);
                    if kind == Kind::Ability {
                        if let Some(unit) = units_by_id().get(*id) {
                            unit_types.entry(window).or_default().insert(unit.kind);
                        }
                    }
                }
            }
        }
        kinds
            .into_iter()
            .map(|(window, kinds)| {
                let types = unit_types.remove(&window).unwrap_or_default();
                // In the usual order of unit types, so abilities are listed as they always were.
                let unit_types = UNIT_TYPES.iter().copied().filter(|t| types.contains(t)).collect();
                (window, WindowIndex { kinds, unit_types })
            })
            .collect()
    });
    indexes.get(&window)
}

/// Everything a player holds that could be used in some way. Given a
/// window's index (`only`), kinds that cannot respond in that window are not
/// gathered. `only` is `Some(None)` for a window nothing can respond in.
fn everything_held(state: &GameState, id: PlayerId, only: Option<Option<&WindowIndex>>) -> Vec<Reaction> {
    let player = &state.players[&id];
    let wanted = |kind: Kind| match only {
        None => true,
        Some(index) => index.is_some_and(|i| i.kinds.contains(&kind)),
    };
    let mut held: Vec<Reaction> = Vec::new();
    if wanted(Kind::ActionCard) && can_play_action_cards(state, id) {
        held.extend(player.action_cards.iter().map(|card| Reaction::ActionCard { id: card.clone() }));
    }
    if wanted(Kind::Ability) {
        let types: &[UnitType] = match only {
            None => &UNIT_TYPES,
            Some(index) => index.map_or(&[], |i| i.unit_types.as_slice()),
        };
        held.extend(owned_abilities(state, id, types).into_iter().map(|ability| Reaction::Ability { id: ability }));
    }
    if wanted(Kind::PromissoryNote) {
        held.extend(
            player
                .promissory_notes
                .iter()
                .filter(|note| note.owner != id)
                .map(|note| Reaction::PromissoryNote { id: note.id.clone(), owner: note.owner }),
        );
    }
    if wanted(Kind::Leader) {
        held.extend(usable_leaders(state, id).into_iter().map(|leader| Reaction::Leader { id: leader }));
    }
    if wanted(Kind::Relic) {
        held.extend(player.relics.iter().map(|relic| Reaction::Relic { id: relic.clone() }));
    }
    if wanted(Kind::Exploration) {
        held.extend(held_explorations(state, id).into_iter().map(|card| Reaction::Exploration { id: card }));
    }
    if wanted(Kind::Planet) {
        held.extend(legendary_planets(state, id).into_iter().map(|planet| Reaction::Planet { id: planet }));
    }
    held
}

/// The context an effect sees: a note also learns whose note it is.
fn context_for(reaction: &Reaction, context: &WindowContext) -> WindowContext {
    match reaction {
        Reaction::PromissoryNote { owner, .. } => WindowContext { note_owner: Some(*owner), ..context.clone() },
        _ => context.clone(),
    }
}

fn is_usable(state: &GameState, id: PlayerId, effect: &Effect, context: &WindowContext) -> bool {
    match &effect.usable {
        Some(usable) => usable(state, id, context),
        None => true,
    }
}

/// Identifies a reaction; copies of an action card or exploration card share one key.
pub fn reaction_key(reaction: &Reaction) -> String {
    match reaction {
        Reaction::ActionCard { id } => format!(
            "card:{}",
            action_cards_by_id().get(id).map_or("undefined", |c| c.name.as_str())
        ),
        Reaction::Exploration { id } => format!(
            "exploration:{}",
            explorations_by_id().get(id).map_or("undefined", |c| c.name.as_str())
        ),
        _ => serde_json::to_string(reaction).expect("reaction serializes"),
    }
}

/// What a player could use in a window, one entry per distinct card name.
pub fn reactions_for(state: &GameState, id: PlayerId, window: WindowId, context: &WindowContext) -> Vec<Reaction> {
    if state.players[&id].eliminated {
        return Vec::new();
    }
    let mut seen: HashSet<String> = HashSet::new();
    everything_held(state, id, Some(window_index(window)))
        .into_iter()
        .filter(|reaction| {
            let Some(effect) = effect_for(reaction) else { return false };
            if !effect.windows.as_ref().is_some_and(|w| w.contains(&window)) {
                return false;
            }
            // Copies of the same card are one option.
            let key = reaction_key(reaction);
            if seen.contains(&key) {
                return false;
            }
            if !is_usable(state, id, effect, &context_for(reaction, context)) {
                return false;
            }
            seen.insert(key);
            true
        })
        .collect()
}

/// Component actions a player could take now, other than tactical or strategic.
pub fn component_actions(state: &GameState, id: PlayerId) -> Vec<Reaction> {
    let mut seen: HashSet<String> = HashSet::new();
    everything_held(state, id, None)
        .into_iter()
        .filter(|reaction| {
            let Some(effect) = effect_for(reaction) else { return false };
            if !effect.action {
                return false;
            }
            let key = reaction_key(reaction);
            if seen.contains(&key) {
                return false;
            }
            if !is_usable(state, id, effect, &context_for(reaction, &WindowContext::default())) {
                return false;
            }
            seen.insert(key);
            true
        })
        .collect()
}

/// Turns a reaction and its choices into the action that plays it.
/// `targets` is `{}` in the usual call.
pub fn reaction_action(reaction: &Reaction, targets: EffectTargets, prompt_id: Option<i32>) -> GameAction {
    match reaction {
        Reaction::ActionCard { id } => GameAction::PlayActionCard { card: id.clone(), targets: Some(targets), prompt_id },
        Reaction::Ability { id } => {
            GameAction::UseAbility { ability: id.clone(), targets: Some(targets), prompt_id, source: None }
        }
        Reaction::PromissoryNote { id, owner } => {
            GameAction::PlayPromissoryNote { note: id.clone(), owner: *owner, targets: Some(targets), prompt_id }
        }
        Reaction::Leader { id } => use_ability(id, targets, prompt_id, AbilitySource::Leader),
        Reaction::Relic { id } => use_ability(id, targets, prompt_id, AbilitySource::Relic),
        Reaction::Exploration { id } => use_ability(id, targets, prompt_id, AbilitySource::Exploration),
        Reaction::Planet { id } => use_ability(id, targets, prompt_id, AbilitySource::Planet),
    }
}

fn use_ability(id: &str, targets: EffectTargets, prompt_id: Option<i32>, source: AbilitySource) -> GameAction {
    GameAction::UseAbility { ability: id.to_string(), targets: Some(targets), prompt_id, source: Some(source) }
}

// --- Windows ------------------------------------------------------------------

fn table_order(state: &GameState) -> Vec<PlayerId> {
    let first = state.active_player.or(state.tactical.as_ref().map(|t| t.player)).unwrap_or(state.speaker);
    clockwise_from(state, first)
}

/// Offers a window to the players who have something to use in it (all
/// players in table order when `players` is `None`). Returns true if anyone
/// was asked. `group` puts the prompts in an existing group, as for the
/// players deciding whether to cancel a card.
pub fn open_window(
    state: &mut GameState,
    window: WindowId,
    context: WindowContext,
    players: Option<Vec<PlayerId>>,
    group: Option<i32>,
) -> bool {
    let players = players.unwrap_or_else(|| table_order(state));
    let mut prompts: Vec<(PlayerId, Vec<Reaction>)> = Vec::new();
    for player in players {
        let options = reactions_for(state, player, window, &context);
        if options.is_empty() {
            continue;
        }
        prompts.push((player, options));
    }
    if prompts.is_empty() {
        return false;
    }
    let id = match group {
        Some(group) => group,
        None => {
            let id = state.next_id;
            state.next_id += 1;
            id
        }
    };
    let mut queued = Vec::with_capacity(prompts.len());
    for (player, options) in prompts {
        let prompt_id = state.next_id;
        state.next_id += 1;
        queued.push(Prompt {
            id: prompt_id,
            player,
            group: id,
            body: PromptBody::Window { window, context: context.clone(), options, used: None },
        });
    }
    state.prompts.splice(0..0, queued);
    true
}

/// Keeps open windows in step with what their players can still use.
pub fn prune_windows(state: &mut GameState) {
    // The TypeScript checks every window against the prompts as they were
    // (flatMap reads `state` before assigning), so keep them in place.
    let prompts = state.prompts.clone();
    let mut kept = Vec::with_capacity(prompts.len());
    for mut prompt in prompts {
        let player = prompt.player;
        if let PromptBody::Window { window, context, options, used } = &mut prompt.body {
            let fresh: Vec<Reaction> = reactions_for(state, player, *window, context)
                .into_iter()
                .filter(|reaction| !used.as_ref().is_some_and(|u| u.contains(&reaction_key(reaction))))
                .collect();
            if fresh.is_empty() {
                continue;
            }
            *options = fresh;
        }
        kept.push(prompt);
    }
    state.prompts = kept;
}

/// Closes windows that no longer make sense, such as when a combat ends.
pub fn close_windows(state: &mut GameState, windows: &[WindowId]) {
    state.prompts.retain(|prompt| match &prompt.body {
        PromptBody::Window { window, .. } => !windows.contains(window),
        _ => true,
    });
}

pub fn pass_window(state: &mut GameState, id: PlayerId, prompt_id: i32) -> Result<()> {
    let found = open_prompts(state)
        .into_iter()
        .any(|p| p.id == prompt_id && p.player == id && matches!(p.body, PromptBody::Window { .. }));
    ensure(found, "There is nothing waiting on you for that.")?;
    state.prompts.retain(|p| p.id != prompt_id);
    Ok(())
}

// --- Playing ------------------------------------------------------------------

fn describe_targets(state: &GameState, targets: &EffectTargets) -> String {
    let mut parts: Vec<String> = vec![
        targets.player.map_or_else(String::new, |p| player_name(state, p)),
        targets.planet.clone().unwrap_or_default(),
    ];
    parts.extend(targets.planets.iter().flatten().cloned());
    let parts: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join(", "))
    }
}

/// Plays a card or uses an ability, either in answer to a window prompt or as
/// a component action on the player's turn. The effect resolves once anyone
/// able to cancel it has decided not to. `targets` is `{}` in the usual call.
pub fn play_reaction(
    state: &mut GameState,
    id: PlayerId,
    reaction: Reaction,
    targets: EffectTargets,
    prompt_id: Option<i32>,
) -> Result<()> {
    player_of(state, id)?;
    let effect = effect_for(&reaction);
    let name = reaction_name(&reaction);
    let Some(effect) = effect else { return fail(format!("{name} has no effect the engine can resolve.")) };
    ensure(holds(state, id, &reaction), format!("You cannot use {name}."))?;

    let mut context = WindowContext::default();
    if let Some(prompt_id) = prompt_id {
        let found = open_prompts(state)
            .into_iter()
            .find(|p| p.id == prompt_id && p.player == id && matches!(p.body, PromptBody::Window { .. }))
            .map(|p| p.id);
        let Some(found) = found else { return fail("There is nothing waiting on you for that.") };
        let prompt = state.prompts.iter_mut().find(|p| p.id == found).expect("prompt is open");
        let PromptBody::Window { window, context: prompt_context, used, .. } = &mut prompt.body else {
            unreachable!("window prompt")
        };
        ensure(effect.windows.as_ref().is_some_and(|w| w.contains(window)), format!("{name} cannot be used now."))?;
        // Abilities and notes are used once in a window; action cards can be
        // played again while copies last.
        let key = reaction_key(&reaction);
        ensure(!used.as_ref().is_some_and(|u| u.contains(&key)), format!("{name} has already been used."))?;
        if !matches!(reaction, Reaction::ActionCard { .. }) {
            used.get_or_insert_with(Vec::new).push(key);
        }
        context = prompt_context.clone();
    } else {
        ensure(effect.action, format!("{name} can only be used at a particular moment."))?;
        require_action(state, id)?;
    }
    let context = context_for(&reaction, &context);
    ensure(is_usable(state, id, effect, &context), format!("{name} cannot be used now."))?;

    match &reaction {
        Reaction::ActionCard { id: card } => {
            let player = state.players.get_mut(&id).expect("player exists");
            let index = player.action_cards.iter().position(|c| c == card).expect("card is held");
            player.action_cards.remove(index);
            state.decks.action_cards.discard.push(card.clone());
        }
        Reaction::PromissoryNote { id: note_id, owner } => {
            let note = PromissoryNote { id: note_id.clone(), owner: *owner };
            let player = state.players.get_mut(&id).expect("player exists");
            player.promissory_notes.retain(|held| !(held.id == note.id && held.owner == note.owner));
            // Notes either stay face up in the play area or go back to their owner.
            if promissory_notes_by_id().get(&note.id).is_some_and(|n| n.play_area) {
                player.promissory_notes_in_play.push(note);
            } else {
                state.players.get_mut(owner).expect("note owner exists").promissory_notes.push(note);
            }
        }
        _ => {}
    }
    if prompt_id.is_none() {
        state.actions_this_turn += 1;
        break_duress(state, id, false);
    }
    if let Reaction::Leader { id: leader } = &reaction {
        if !effect.keep {
            spend_leader(state, id, leader)?;
        }
    }
    if let Reaction::Planet { id: planet } = &reaction {
        state.planets.get_mut(planet).expect("planet exists").legendary_exhausted = Some(true);
    }
    // Brother Omar unlocks when the Yin use a faction ability.
    if let Reaction::Ability { id: ability } = &reaction {
        if state.players[&id].faction == FactionId::Yin && is_faction_ability(state, id, ability) {
            unlock_commander(state, id);
        }
    }

    if let Some(play) = &effect.play {
        play(state, id, &targets, &context)?;
    }
    let card = match &reaction {
        Reaction::ActionCard { id } => action_cards_by_id().get(id).copied(),
        _ => None,
    };
    let player_name = state.players[&id].name.clone();
    let text = match card {
        Some(card) => format!("{player_name} played {}{}: {}", card.name, describe_targets(state, &targets), card.text),
        None => format!("{player_name} used {name}{}.", describe_targets(state, &targets)),
    };
    log(state, text, LogExtra::player(id));

    let pending_id = state.next_id;
    state.next_id += 1;
    let group = state.next_id;
    state.next_id += 1;
    let is_card = matches!(reaction, Reaction::ActionCard { .. });
    let card_id = match &reaction {
        Reaction::ActionCard { id } => Some(id.clone()),
        _ => None,
    };
    let pending = PendingEffect { id: pending_id, player: id, reaction, targets, context, group, cancelled: None };
    state.pending.get_or_insert_with(Vec::new).push(pending);
    if is_card {
        // Everyone else may now cancel it (Sabotage, Instinct Training).
        let others: Vec<PlayerId> = table_order(state).into_iter().filter(|&other| other != id).collect();
        open_window(
            state,
            WindowId::ActionCardPlayed,
            WindowContext { player: Some(id), card: card_id, reference: Some(pending_id), ..Default::default() },
            Some(others),
            Some(group),
        );
    }
    Ok(())
}

// --- Effects that resolve at once ------------------------------------------------

/// `effect.resolve(...)`: required in the TypeScript, so a missing one is a bug.
fn resolve_effect(
    effect: &Effect,
    state: &mut GameState,
    id: PlayerId,
    targets: &EffectTargets,
    context: &WindowContext,
) -> Result<()> {
    match &effect.resolve {
        Some(resolve) => resolve(state, id, targets, context),
        None => panic!("effect.resolve is not a function"),
    }
}

/// Asks a player for the choices an effect needs before it resolves, such as
/// an exploration card. Effects that need no choices resolve straight away.
/// `optional` is `options.optional`.
pub fn resolve_or_ask(
    state: &mut GameState,
    id: PlayerId,
    reaction: Reaction,
    context: WindowContext,
    optional: Option<bool>,
) -> Result<()> {
    let Some(effect) = effect_for(&reaction) else { return Ok(()) };
    if effect.targets.as_ref().is_none_or(|t| t.is_empty()) && optional != Some(true) {
        return resolve_effect(effect, state, id, &EffectTargets::default(), &context);
    }
    ask(state, vec![NewPrompt::new(id, PromptBody::Effect { reaction, context, optional })]);
    Ok(())
}

/// Choices for an effect prompt that a bot can send, best first: the effect's
/// own suggestion, then the defaults, then turning it down if allowed.
/// `prompt` must be an effect prompt.
pub fn effect_answers(state: &GameState, prompt: &Prompt) -> Vec<GameAction> {
    let PromptBody::Effect { reaction, context, optional } = &prompt.body else {
        panic!("effectAnswers: not an effect prompt")
    };
    let optional = *optional == Some(true);
    let effect = effect_for(reaction);
    let suggested = effect.and_then(|e| e.bot.as_ref()).and_then(|bot| bot(state, prompt.player, context));
    let mut answers: Vec<EffectTargets> = Vec::new();
    let suggested_some = suggested.is_some();
    if let Some(suggested) = suggested {
        answers.push(suggested);
    }
    let decline = || EffectTargets { decline: Some(true), ..Default::default() };
    if !suggested_some && optional {
        answers.push(decline());
    }
    answers.push(EffectTargets::default());
    if optional {
        answers.push(decline());
    }
    answers
        .into_iter()
        .map(|targets| GameAction::ResolveEffect { prompt_id: prompt.id, targets: Some(targets) })
        .collect()
}

/// Answers an effect prompt. `targets` is `{}` in the usual call.
pub fn answer_effect(state: &mut GameState, id: PlayerId, prompt_id: i32, targets: EffectTargets) -> Result<()> {
    let prompt = take_prompt(state, id, "effect", Some(prompt_id))?;
    let PromptBody::Effect { reaction, context, optional } = prompt.body else { unreachable!("effect prompt") };
    let Some(effect) = effect_for(&reaction) else { return fail("That effect cannot be resolved.") };
    if targets.decline == Some(true) {
        ensure(optional == Some(true), "You must resolve this.")?;
        return Ok(());
    }
    if let Some(play) = &effect.play {
        play(state, id, &targets, &context)?;
    }
    resolve_effect(effect, state, id, &targets, &context)
}

/// Cancels a played card that has not resolved yet.
pub fn cancel_pending(state: &mut GameState, reference: Option<i32>) {
    let Some(pending) = state.pending.as_mut().and_then(|p| p.iter_mut().find(|p| Some(p.id) == reference)) else {
        return;
    };
    if pending.cancelled == Some(true) {
        return;
    }
    pending.cancelled = Some(true);
    let group = pending.group;
    state.prompts.retain(|p| p.group != group);
}

/// Resolves the most recently played effect once nobody is still deciding
/// whether to cancel it. Returns true if it did anything.
pub fn resolve_pending(state: &mut GameState) -> Result<bool> {
    let Some(pending) = state.pending.as_ref().and_then(|p| p.last()) else { return Ok(false) };
    if state.prompts.iter().any(|p| p.group == pending.group) {
        return Ok(false);
    }
    let pending = state.pending.as_mut().expect("pending").pop().expect("pending effect");
    let name = reaction_name(&pending.reaction);
    if pending.cancelled == Some(true) {
        log(state, format!("{name} was cancelled."), LogExtra::default());
    } else {
        let effect = effect_for(&pending.reaction).expect("pending effect has an effect");
        resolve_effect(effect, state, pending.player, &pending.targets, &pending.context)?;
    }
    prune_windows(state);
    Ok(true)
}
