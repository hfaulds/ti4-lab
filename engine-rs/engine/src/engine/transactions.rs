//! Port of app/game/engine/transactions.ts.
use crate::data::promissory_notes_by_id;
use crate::engine::board::are_neighbors;
use crate::engine::control::check_victory;
use crate::engine::events::after_gaining_trade_goods;
use crate::engine::helpers::{ensure, fail, log, player_name, player_of, plural, LogExtra};
use crate::engine::reactions::owns_ability;
use crate::engine::Result;
use crate::state::{FactionId, GameState, Phase, PlayerId, PromissoryNote, Transaction, TransactionSide};

fn same_note(a: &PromissoryNote, b: &PromissoryNote) -> bool {
    a.id == b.id && a.owner == b.owner
}

/// Guild Ships, or Trade Convoys in the player's play area.
fn trades_anywhere(state: &GameState, id: PlayerId) -> bool {
    owns_ability(state, id, "guild_ships")
        || state.players[&id].promissory_notes_in_play.iter().any(|note| note.id == "convoys")
}

fn require_side(state: &GameState, id: PlayerId, side: &TransactionSide) -> Result<()> {
    let player = player_of(state, id)?;
    let trade_goods = side.trade_goods.unwrap_or(0);
    let commodities = side.commodities.unwrap_or(0);
    ensure(trade_goods >= 0, "Trade goods must be a whole number.")?;
    ensure(commodities >= 0, "Commodities must be a whole number.")?;
    ensure(
        trade_goods <= player.trade_goods,
        format!("{} does not have {}.", player.name, plural(trade_goods, "trade good")),
    )?;
    ensure(
        commodities <= player.commodities,
        format!("{} does not have {}.", player.name, plural(commodities, "commodity")),
    )?;
    let notes = side.promissory_notes.as_deref().unwrap_or(&[]);
    ensure(notes.len() <= 1, "Only 1 promissory note can change hands per transaction.")?;
    for note in notes {
        ensure(
            player.promissory_notes.iter().any(|held| same_note(held, note)),
            format!("{} does not hold that promissory note.", player.name),
        )?;
    }
    for fragment in side.relic_fragments.as_deref().unwrap_or(&[]) {
        ensure(
            player.relic_fragments.contains(fragment),
            format!("{} does not hold that relic fragment.", player.name),
        )?;
    }
    for card in side.action_cards.as_deref().unwrap_or(&[]) {
        ensure(player.action_cards.contains(card), format!("{} does not hold that action card.", player.name))?;
    }
    Ok(())
}

/// `list.splice(list.indexOf(item), 1)`: an item that is missing (index -1)
/// takes the last one instead.
fn splice_out(list: &mut Vec<String>, item: &str) {
    match list.iter().position(|x| x == item) {
        Some(index) => {
            list.remove(index);
        }
        None => {
            list.pop();
        }
    }
}

fn transfer(state: &mut GameState, from: PlayerId, to: PlayerId, side: &TransactionSide) -> Result<()> {
    player_of(state, from)?;
    player_of(state, to)?;
    let trade_goods = side.trade_goods.unwrap_or(0);
    let commodities = side.commodities.unwrap_or(0);
    let giver = state.players.get_mut(&from).expect("player exists");
    giver.trade_goods -= trade_goods;
    giver.commodities -= commodities;
    // Commodities become trade goods when they change hands.
    state.players.get_mut(&to).expect("player exists").trade_goods += trade_goods + commodities;
    // Dark Pact: a full load of commodities to the Empyrean pays both sides.
    let giver = &state.players[&from];
    if commodities > 0
        && commodities == giver.commodity_limit
        && giver.promissory_notes_in_play.iter().any(|n| n.id == "dark_pact" && n.owner == to)
    {
        state.players.get_mut(&from).expect("player exists").trade_goods += 1;
        state.players.get_mut(&to).expect("player exists").trade_goods += 1;
        let text = format!(
            "Dark Pact: {} and {} each gained 1 trade good.",
            state.players[&from].name, state.players[&to].name
        );
        log(state, text, LogExtra::default());
    }

    for note in side.promissory_notes.as_deref().unwrap_or(&[]) {
        state.players.get_mut(&from).expect("player exists").promissory_notes.retain(|held| !same_note(held, note));
        receive_note(state, to, note.clone())?;
    }
    for fragment in side.relic_fragments.as_deref().unwrap_or(&[]) {
        splice_out(&mut state.players.get_mut(&from).expect("player exists").relic_fragments, fragment);
        state.players.get_mut(&to).expect("player exists").relic_fragments.push(fragment.clone());
    }
    for card in side.action_cards.as_deref().unwrap_or(&[]) {
        splice_out(&mut state.players.get_mut(&from).expect("player exists").action_cards, card);
        state.players.get_mut(&to).expect("player exists").action_cards.push(card.clone());
    }
    Ok(())
}

/// Hands a note to a player. Support for the Throne goes straight into the
/// receiver's play area for a victory point.
pub fn receive_note(state: &mut GameState, to: PlayerId, note: PromissoryNote) -> Result<()> {
    player_of(state, to)?;
    let receiver = state.players.get_mut(&to).expect("player exists");
    if note.id == "sftt" && note.owner != to {
        receiver.promissory_notes_in_play.push(note);
        receiver.bonus_victory_points += 1;
        let text = format!("{} gained 1 victory point from Support for the Throne.", receiver.name);
        log(state, text, LogExtra::player(to));
        check_victory(state);
        return Ok(());
    }
    receiver.promissory_notes.push(note);
    Ok(())
}

fn describe(side: &TransactionSide) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(tg) = side.trade_goods.filter(|&n| n != 0) {
        parts.push(plural(tg, "trade good"));
    }
    if let Some(c) = side.commodities.filter(|&n| n != 0) {
        parts.push(plural(c, "commodity"));
    }
    for note in side.promissory_notes.as_deref().unwrap_or(&[]) {
        parts.push(
            promissory_notes_by_id().get(&note.id).map_or_else(|| "a promissory note".to_string(), |n| n.name.clone()),
        );
    }
    if let Some(fragments) = side.relic_fragments.as_ref().filter(|f| !f.is_empty()) {
        parts.push(plural(fragments.len() as i32, "relic fragment"));
    }
    if let Some(cards) = side.action_cards.as_ref().filter(|c| !c.is_empty()) {
        parts.push(plural(cards.len() as i32, "action card"));
    }
    parts.retain(|p| !p.is_empty());
    if parts.is_empty() {
        "nothing".to_string()
    } else {
        parts.join(", ")
    }
}

pub fn propose_transaction(
    state: &mut GameState,
    from: PlayerId,
    to: PlayerId,
    give: &TransactionSide,
    receive: &TransactionSide,
) -> Result<()> {
    ensure(from != to, "You cannot trade with yourself.")?;
    player_of(state, to)?;
    ensure(
        state.phase == Phase::Action || state.phase == Phase::Agenda,
        "Transactions happen during the action and agenda phases.",
    )?;
    if state.phase == Phase::Action {
        // The active player trades once with each neighbor on their turn.
        ensure(
            state.active_player == Some(from) || state.active_player == Some(to),
            "Transactions involve the active player.",
        )?;
        let other = if state.active_player == Some(from) { to } else { from };
        ensure(
            are_neighbors(state, from, to) || trades_anywhere(state, from) || trades_anywhere(state, to),
            format!("{} and {} are not neighbors.", player_name(state, from), player_name(state, to)),
        )?;
        ensure(
            !state.traded_with.contains(&other),
            format!("The active player has already traded with {} this turn.", player_name(state, other)),
        )?;
    }
    let hacan_involved = [from, to].iter().any(|id| state.players[id].faction == FactionId::Hacan);
    ensure(
        hacan_involved
            || (give.action_cards.as_ref().map_or(0, Vec::len) == 0
                && receive.action_cards.as_ref().map_or(0, Vec::len) == 0),
        "Only the Emirates of Hacan can trade action cards.",
    )?;
    require_side(state, from, give)?;
    require_side(state, to, receive)?;
    // Hubris: the Mahact cannot be given an Alliance.
    let alliance_to = |side: &TransactionSide, who: PlayerId| {
        side.promissory_notes.as_deref().unwrap_or(&[]).iter().any(|n| n.id == "an")
            && state.players[&who].faction == FactionId::Mahact
    };
    ensure(
        !alliance_to(give, to) && !alliance_to(receive, from),
        "Hubris: the Mahact cannot be given an Alliance.",
    )?;

    state.transactions.retain(|t| !(t.from == from && t.to == to));
    let id = state.next_id;
    state.next_id += 1;
    state.transactions.push(Transaction { id, from, to, give: give.clone(), receive: receive.clone() });
    Ok(())
}

pub fn answer_transaction(state: &mut GameState, id: PlayerId, transaction_id: i32, accept: bool) -> Result<()> {
    let Some(transaction) = state.transactions.iter().find(|t| t.id == transaction_id).cloned() else {
        return fail("That offer is no longer open.");
    };
    ensure(transaction.to == id || (!accept && transaction.from == id), "That offer was not made to you.")?;
    state.transactions.retain(|t| t.id != transaction_id);
    if !accept {
        return Ok(());
    }

    let Transaction { from, to, give, receive, .. } = transaction;
    if state.phase == Phase::Action {
        let other = if state.active_player == Some(from) { to } else { from };
        ensure(!state.traded_with.contains(&other), "The active player has already traded with them this turn.")?;
        state.traded_with.push(other);
    }
    require_side(state, from, &give)?;
    require_side(state, to, &receive)?;
    transfer(state, from, to, &give)?;
    transfer(state, to, from, &receive)?;
    let text = format!(
        "{} gave {} to {} for {}.",
        player_name(state, from),
        describe(&give),
        player_name(state, to),
        describe(&receive)
    );
    log(state, text, LogExtra::default());
    after_gaining_trade_goods(state, from, None);
    after_gaining_trade_goods(state, to, None);
    Ok(())
}

pub fn play_promissory_note(state: &mut GameState, id: PlayerId, note: &PromissoryNote) -> Result<()> {
    let player = player_of(state, id)?;
    ensure(note.owner != id, "You cannot play your own promissory notes.")?;
    ensure(
        player.promissory_notes.iter().any(|held| same_note(held, note)),
        "You do not hold that promissory note.",
    )?;
    let data = promissory_notes_by_id().get(&note.id).copied();
    let player = state.players.get_mut(&id).expect("player exists");
    player.promissory_notes.retain(|held| !same_note(held, note));
    if data.is_some_and(|d| d.play_area) {
        player.promissory_notes_in_play.push(note.clone());
    } else {
        state.players.get_mut(&note.owner).expect("note owner exists").promissory_notes.push(note.clone());
    }
    let text = format!(
        "{} played {} ({}): {}",
        state.players[&id].name,
        data.map_or("a promissory note", |d| d.name.as_str()),
        player_name(state, note.owner),
        data.map_or("", |d| d.text.as_str())
    );
    log(state, text, LogExtra::player(id));
    Ok(())
}

pub fn return_promissory_note(state: &mut GameState, id: PlayerId, note: &PromissoryNote) -> Result<()> {
    let player = player_of(state, id)?;
    ensure(
        player.promissory_notes_in_play.iter().any(|held| same_note(held, note)),
        "That promissory note is not in your play area.",
    )?;
    let player = state.players.get_mut(&id).expect("player exists");
    player.promissory_notes_in_play.retain(|held| !same_note(held, note));
    state.players.get_mut(&note.owner).expect("note owner exists").promissory_notes.push(note.clone());
    let text = format!(
        "{} returned {} to {}.",
        state.players[&id].name,
        promissory_notes_by_id().get(&note.id).map_or("a promissory note", |n| n.name.as_str()),
        player_name(state, note.owner)
    );
    log(state, text, LogExtra::player(id));
    Ok(())
}
