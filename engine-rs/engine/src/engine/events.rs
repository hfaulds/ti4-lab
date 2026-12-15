//! Port of app/game/engine/events.ts: things that happen automatically at
//! fixed points in the game because of abilities, technologies, laws and
//! promissory notes, and the windows that let players react at those points.
use crate::actions::ProductionOrder;
use crate::data::{promissory_notes_by_id, UnitCounts};
use crate::engine::board::{is_legendary, planet_influence, planet_resources, system_of, MECATOL_REX};
use crate::engine::combat::enforce_fleet_supply;
use crate::engine::control::victory_points;
use crate::engine::effects::helpers::achieve;
use crate::engine::helpers::{
    add_units, any_unit, count_of, draw_action_cards, has_ships, has_tech, log, player_name, plural, total_units,
    units_available, LogExtra,
};
use crate::engine::reactions::{open_window, owns_ability};
use crate::engine::relics::transfer_relic;
use crate::engine::Result;
use crate::state::{
    FactionId, GameState, Phase, PlayerId, PromissoryNote, SystemKey, UnitType, WindowContext, WindowId,
};

fn law_owner(state: &GameState, law: &str) -> Option<PlayerId> {
    state.laws.iter().find(|l| l.id == law).and_then(|l| l.owner)
}

// --- Turns ------------------------------------------------------------------

/// Brings units back from a card onto the first home planet the player controls.
fn return_to_home(state: &mut GameState, id: PlayerId, count: i32) -> Result<()> {
    let home_key = state.players[&id].home;
    let home = system_of(state, home_key)?
        .planets
        .iter()
        .find(|p| state.planets[*p].controller == Some(id))
        .cloned();
    if let Some(home) = home {
        add_units(&mut state.planets.get_mut(&home).expect("home planet").units, id, UnitType::Infantry, count, 0);
        let name = state.players[&id].name.clone();
        log(state, format!("{name} returned {} to {home}.", plural(count, "infantry")), LogExtra::player(id));
    }
    Ok(())
}

/// The start of a player's turn in the action phase.
pub fn start_turn(state: &mut GameState, id: PlayerId) -> Result<()> {
    // Infantry II brought back from the card onto a home planet.
    let reviving = state.players[&id].reviving_infantry.unwrap_or(0);
    if reviving > 0 {
        state.players.get_mut(&id).expect("player exists").reviving_infantry = Some(0);
        return_to_home(state, id, reviving)?;
    }
    // Crimson Legionnaire II units come back to a home planet.
    let legionnaires = state.players[&id].reviving_legionnaires.unwrap_or(0);
    if legionnaires > 0 {
        state.players.get_mut(&id).expect("player exists").reviving_legionnaires = Some(0);
        return_to_home(state, id, legionnaires)?;
    }
    open_window(state, WindowId::TurnStart, WindowContext { player: Some(id), ..Default::default() }, None, None);
    Ok(())
}

/// After an action is finished, while the player may still act again.
pub fn after_action(state: &mut GameState, id: PlayerId) {
    if state.phase != Phase::Action || state.active_player != Some(id) {
        return;
    }
    open_window(
        state,
        WindowId::AfterAction,
        WindowContext { player: Some(id), ..Default::default() },
        Some(vec![id]),
        None,
    );
}

// --- Trade goods ------------------------------------------------------------

/// After a player gains trade goods or resolves a transaction (Pillage).
pub fn after_gaining_trade_goods(state: &mut GameState, id: PlayerId, from_supply: Option<i32>) {
    if state.phase == Phase::Finished {
        return;
    }
    open_window(
        state,
        WindowId::AfterGainTradeGoods,
        WindowContext { player: Some(id), amount: from_supply, ..Default::default() },
        None,
        None,
    );
}

pub fn gain_trade_goods_from(state: &mut GameState, id: PlayerId, amount: i32, source: &str) {
    if amount <= 0 {
        return;
    }
    state.players.get_mut(&id).expect("player exists").trade_goods += amount;
    log(
        state,
        format!("{} gained {} ({source}).", player_name(state, id), plural(amount, "trade good")),
        LogExtra::player(id),
    );
    after_gaining_trade_goods(state, id, Some(amount));
}

// --- Activation -------------------------------------------------------------

fn has_units_in(state: &GameState, id: PlayerId, key: SystemKey) -> Result<bool> {
    let system = system_of(state, key)?;
    Ok(total_units(system.space.get(&id), any_unit) > 0
        || system.planets.iter().any(|p| total_units(state.planets[p].units.get(&id), any_unit) > 0))
}

/// Promissory notes in play that go home when their owner's system is activated.
const RETURN_ON_ACTIVATION: [&str; 7] = ["sftt", "convoys", "pop", "antivirus", "an", "blood_pact", "dark_pact"];

pub fn after_activating(state: &mut GameState, id: PlayerId, key: SystemKey) -> Result<()> {
    system_of(state, key)?;

    for note in state.players[&id].promissory_notes_in_play.clone() {
        if !RETURN_ON_ACTIVATION.contains(&note.id.as_str()) {
            continue;
        }
        if !has_units_in(state, note.owner, key)? {
            continue;
        }
        return_note_in_play(state, id, &note.id, note.owner);
    }

    for other in state.seating.clone() {
        if other == id || state.players[&other].eliminated {
            continue;
        }
        if !has_ships(state.systems[&key].space.get(&other)) {
            continue;
        }
        // Neuroglaive
        if has_tech(state, other, &["ng"]) && state.players[&id].pools.fleet > 0 {
            state.players.get_mut(&id).expect("active player").pools.fleet -= 1;
            enforce_fleet_supply(state, id)?;
            let name = state.players[&id].name.clone();
            log(
                state,
                format!("Neuroglaive: {name} returned a fleet pool token to their reinforcements."),
                LogExtra::player(id),
            );
        }
        // E-Res Siphons
        if has_tech(state, other, &["ers"]) {
            gain_trade_goods_from(state, other, 4, "E-Res Siphons");
        }
    }
    open_window(
        state,
        WindowId::AfterActivate,
        WindowContext { system: Some(key), player: Some(id), ..Default::default() },
        None,
        None,
    );
    Ok(())
}

/// Returns a note from a player's play area to its owner.
pub fn return_note_in_play(state: &mut GameState, holder: PlayerId, note: &str, owner: PlayerId) {
    let player = state.players.get_mut(&holder).expect("holder exists");
    let Some(index) = player.promissory_notes_in_play.iter().position(|n| n.id == note && n.owner == owner) else {
        return;
    };
    player.promissory_notes_in_play.remove(index);
    state
        .players
        .get_mut(&owner)
        .expect("owner exists")
        .promissory_notes
        .push(PromissoryNote { id: note.to_string(), owner });
    if note == "sftt" {
        state.players.get_mut(&holder).expect("holder exists").bonus_victory_points -= 1;
    }
    let note_name = promissory_notes_by_id().get(note).map_or_else(|| note.to_string(), |n| n.name.clone());
    let lost = if note == "sftt" {
        format!(" and lost 1 victory point ({} VP)", victory_points(state, holder))
    } else {
        String::new()
    };
    let text = format!(
        "{} returned {note_name} to {}{lost}.",
        state.players[&holder].name,
        player_name(state, owner)
    );
    log(state, text, LogExtra::player(holder));
}

pub fn after_moving(state: &mut GameState, id: PlayerId, key: SystemKey) -> Result<()> {
    // Voidwatch: moving in on the Empyrean costs a promissory note.
    for other in state.seating.clone() {
        if other == id || !has_tech(state, other, &["vw"]) || !has_units_in(state, other, key)? {
            continue;
        }
        let mover = state.players.get_mut(&id).expect("mover exists");
        if mover.promissory_notes.is_empty() {
            continue;
        }
        let note = mover.promissory_notes.remove(0);
        let mover_name = mover.name.clone();
        state.players.get_mut(&other).expect("seated player").promissory_notes.push(note);
        log(
            state,
            format!("Voidwatch: {mover_name} gave a promissory note to {}.", player_name(state, other)),
            LogExtra::player(id),
        );
    }
    open_window(
        state,
        WindowId::AfterMove,
        WindowContext { system: Some(key), player: Some(id), ..Default::default() },
        None,
        None,
    );
    Ok(())
}

// --- Planets ----------------------------------------------------------------

/// After a player gains control of a planet. `previous` is the player who
/// lost it, if any, and `lost` the structures destroyed with it.
pub fn after_gaining_control(
    state: &mut GameState,
    id: PlayerId,
    name: &str,
    previous: Option<PlayerId>,
    lost: &UnitCounts,
) -> Result<()> {
    // Assimilate: the L1Z1X take over what was built there.
    if owns_ability(state, id, "assimilate") {
        for kind in [UnitType::Pds, UnitType::Spacedock] {
            let count = lost.get(&kind).copied().unwrap_or(0).min(units_available(state, id, kind));
            if count <= 0 {
                continue;
            }
            add_units(&mut state.planets.get_mut(name).expect("planet exists").units, id, kind, count, 0);
            log(
                state,
                format!(
                    "Assimilate: {} took over {count} {} on {name}.",
                    player_name(state, id),
                    if kind == UnitType::Pds { "PDS" } else { "space dock" }
                ),
                LogExtra::player(id),
            );
        }
    }
    if owns_ability(state, id, "scavenge") {
        gain_trade_goods_from(state, id, 1, "Scavenge");
    }
    // Liberate
    if owns_ability(state, id, "liberate") {
        if count_of(state.planets[name].units.get(&id), UnitType::Infantry) >= planet_resources(state, name) {
            state.planets.get_mut(name).expect("planet exists").exhausted = false;
        } else if units_available(state, id, UnitType::Infantry) > 0 {
            add_units(&mut state.planets.get_mut(name).expect("planet exists").units, id, UnitType::Infantry, 1, 0);
        }
    }
    // Fealty Uplink
    if owns_ability(state, id, "l1z1xbt") {
        let count = planet_influence(state, name).min(units_available(state, id, UnitType::Infantry));
        if count > 0 {
            add_units(&mut state.planets.get_mut(name).expect("planet exists").units, id, UnitType::Infantry, count, 0);
        }
    }
    if law_owner(state, "minister_exploration") == Some(id) {
        gain_trade_goods_from(state, id, 1, "Minister of Exploration");
    }
    // The Crown of Emphidia goes to whoever takes a planet in its owner's home.
    let planet_system = state.planets[name].system;
    let home_of = state.systems.get(&planet_system).and_then(|s| s.home_of);
    let crown = state.laws.iter().position(|law| law.id == "crown_of_emphidia");
    if let Some(index) = crown {
        if let Some(owner) = state.laws[index].owner {
            if owner != id && home_of == Some(owner) {
                state.players.get_mut(&owner).expect("crown owner").bonus_victory_points -= 1;
                state.players.get_mut(&id).expect("player exists").bonus_victory_points += 1;
                log(state, format!("{} took the Crown of Emphidia.", player_name(state, id)), LogExtra::player(id));
                state.laws[index].owner = Some(id);
            }
        }
    }
    if let Some(previous) = previous {
        if state.players[&previous].relics.iter().any(|r| r == "shard")
            && (is_legendary(state, name) || state.systems.get(&planet_system).and_then(|s| s.home_of) == Some(previous))
        {
            transfer_relic(state, previous, id, "shard")?;
        }
    }
    // Become a Martyr
    if let Some(previous) = previous {
        if state.systems.get(&planet_system).and_then(|s| s.home_of).is_some() {
            achieve(state, previous, "bam")?;
        }
    }
    if name == MECATOL_REX {
        if let Some(tactical) = state.tactical.as_mut().filter(|t| t.player == id) {
            tactical.flags.get_or_insert_with(Vec::new).push(format!("mecatol:{id}"));
        }
    }
    open_window(
        state,
        WindowId::AfterGainControl,
        WindowContext { planet: Some(name.to_string()), player: previous, units: Some(lost.clone()), ..Default::default() },
        None,
        None,
    );
    Ok(())
}

// --- Production ---------------------------------------------------------------

pub fn after_producing(state: &mut GameState, id: PlayerId, key: SystemKey, units: &[ProductionOrder]) {
    open_window(
        state,
        WindowId::AfterProduce,
        WindowContext {
            player: Some(id),
            system: Some(key),
            amount: Some(units.iter().map(|u| u.count).sum()),
            ..Default::default()
        },
        Some(vec![id]),
        None,
    );
}

// --- Status phase -----------------------------------------------------------

/// End of the status phase: Minister of Policy and the Sol flagship.
pub fn status_end_effects(state: &mut GameState) -> Result<()> {
    // Gift of Prescience goes home at the end of the status phase.
    for id in state.seating.clone() {
        for note in state.players[&id].promissory_notes_in_play.clone() {
            if note.id == "gift" {
                return_note_in_play(state, id, &note.id, note.owner);
            }
        }
    }
    if let Some(minister) = law_owner(state, "minister_policy") {
        if !state.players[&minister].eliminated {
            draw_action_cards(state, minister, 1)?;
        }
    }
    for id in state.seating.clone() {
        let player = &state.players[&id];
        if player.eliminated || player.faction != FactionId::Sol {
            continue;
        }
        let Some(key) = state.systems.values().find(|s| count_of(s.space.get(&id), UnitType::Flagship) > 0).map(|s| s.key)
        else {
            continue;
        };
        add_units(&mut state.systems.get_mut(&key).expect("system exists").space, id, UnitType::Infantry, 1, 0);
        let name = state.players[&id].name.clone();
        log(state, format!("{name}'s Genesis placed 1 infantry in its system."), LogExtra::player(id));
    }
    Ok(())
}
