//! Port of app/game/engine/strategic.ts.
use crate::actions::{ProductionOrder, StrategicPayload, StructurePlacement, StructureType};
use crate::data::{strategy_cards_by_id, unit_name, ContentSource, INFINITY};
use crate::engine::board::{fleet_problem, is_demilitarized, planet_of, system_of, system_of_mut, MECATOL_REX};
use crate::engine::combat::enforce_fleet_supply;
use crate::engine::control::{check_victory, victory_points};
use crate::engine::economy::{pay, payment_value, produce, replenish_commodities, Currency, ProduceOptions};
use crate::engine::effects::helpers::spend_strategy_token;
use crate::engine::events::after_action;
use crate::engine::helpers::{
    add_units, ask, clockwise_from, count_of, draw_action_cards, draw_secret_objective, ensure, fail, log,
    player_name, player_of, tokens_in_reinforcements, tokens_on_board, total_tokens, units_available, LogExtra,
    NewPrompt, COMMAND_TOKEN_LIMIT,
};
use crate::engine::leaders::{spend_leader, usable_leaders};
use crate::engine::objectives::score_objective;
use crate::engine::phases::break_duress;
use crate::engine::reactions::{open_window, reactions_for};
use crate::engine::relics::Pool;
use crate::engine::tactical::{activate_system, describe_system, ActivateOptions};
use crate::engine::technology::research;
use crate::engine::units::unit_is;
use crate::engine::Result;
use crate::state::{
    CommandPools, FactionId, GameState, Payment, Phase, PlayerId, Prompt, PromptBody, QueuedStrategic,
    StrategicAction, SystemKey, UnitType, WindowContext, WindowId,
};

/// `StrategyKind`: a payload's `card`, such as "leadership".
pub fn payload_kind(payload: &StrategicPayload) -> &'static str {
    match payload {
        StrategicPayload::Leadership { .. } => "leadership",
        StrategicPayload::Diplomacy { .. } => "diplomacy",
        StrategicPayload::Politics { .. } => "politics",
        StrategicPayload::Construction { .. } => "construction",
        StrategicPayload::Trade { .. } => "trade",
        StrategicPayload::Warfare { .. } => "warfare",
        StrategicPayload::Technology { .. } => "technology",
        StrategicPayload::Imperial { .. } => "imperial",
    }
}

pub fn strategy_kind(card: &str) -> String {
    strategy_cards_by_id()[card].name.to_lowercase()
}

fn is_thunders_edge(card: &str) -> bool {
    strategy_cards_by_id()[card].source == ContentSource::Te
}

const INFLUENCE_PER_TOKEN: i32 = 3;
const SECOND_TECHNOLOGY_COST: i32 = 6;
const SECONDARY_TECHNOLOGY_COST: i32 = 4;

/// Most tokens a fleet pool may hold: 4 under Fleet Regulations (`INFINITY` otherwise).
pub fn fleet_pool_limit(state: &GameState) -> i32 {
    if state.laws.iter().any(|law| law.id == "regulations" && law.outcome.as_deref() != Some("Against")) {
        4
    } else {
        INFINITY
    }
}

/// Minister of Sciences researches through the Technology card for free.
fn science_cost(state: &GameState, id: PlayerId, cost: i32) -> i32 {
    if state.laws.iter().any(|law| law.id == "minister_sciences" && law.owner == Some(id)) {
        0
    } else {
        cost
    }
}

// --- Command tokens ---------------------------------------------------------

/// Sets a player's pools to a new split. `gained` tokens are added from
/// reinforcements, capped by what is left there.
pub fn set_pools(state: &mut GameState, id: PlayerId, pools: &CommandPools, gained: i32) -> Result<i32> {
    let player = player_of(state, id)?;
    for pool in [pools.tactic, pools.fleet, pools.strategy] {
        ensure(pool >= 0, "Pools need whole, non-negative token counts.")?;
    }
    let available = 0.max(gained.min(COMMAND_TOKEN_LIMIT - total_tokens(player) - tokens_on_board(state, id)));
    let expected = total_tokens(player) + available;
    let requested = pools.tactic + pools.fleet + pools.strategy;
    ensure(requested == expected, format!("Distribute exactly {expected} command tokens between your pools."))?;
    ensure(pools.fleet <= fleet_pool_limit(state), "Fleet Regulations: no more than 4 tokens in your fleet pool.")?;
    let previous = player.pools.fleet;
    state.players.get_mut(&id).expect("player exists").pools = pools.clone();
    if pools.fleet < previous {
        let keys: Vec<SystemKey> = state.systems.keys().copied().collect();
        for key in keys {
            if let Some(problem) = fleet_problem(state, key, id)? {
                return fail(format!(
                    "{problem} Remove ships from {} first, or keep a larger fleet pool.",
                    describe_system(state, key)?
                ));
            }
        }
    }
    Ok(available)
}

// --- Structures -------------------------------------------------------------

pub fn structure_unit(kind: StructureType) -> UnitType {
    match kind {
        StructureType::Pds => UnitType::Pds,
        StructureType::Spacedock => UnitType::Spacedock,
    }
}

/// `STRUCTURE_LIMIT[type]`.
pub fn structure_limit_of(kind: StructureType) -> i32 {
    match kind {
        StructureType::Pds => 2,
        StructureType::Spacedock => 1,
    }
}

/// Structures of a type allowed per planet: any number of PDS under Homeland Defense Act.
fn structure_limit(state: &GameState, kind: StructureType) -> i32 {
    if kind == StructureType::Pds
        && state.laws.iter().any(|law| law.id == "defense_act" && law.outcome.as_deref() != Some("Against"))
    {
        INFINITY
    } else {
        structure_limit_of(kind)
    }
}

pub fn place_structure(state: &mut GameState, id: PlayerId, placement: &StructurePlacement) -> Result<()> {
    let kind = placement.structure;
    let name = placement.planet.as_str();
    let planet = planet_of(state, name)?;
    ensure(planet.controller == Some(id), format!("You do not control {name}."))?;
    if placement.as_mech == Some(true) {
        ensure(
            kind == StructureType::Pds && unit_is(state, id, UnitType::Mech, &["titans_mech"]),
            "You cannot place a mech this way.",
        )?;
        ensure(units_available(state, id, UnitType::Mech) > 0, "You have no mechs in your reinforcements.")?;
        let units = &mut state.planets.get_mut(name).expect("planet exists").units;
        add_units(units, id, UnitType::Mech, 1, 0);
        add_units(units, id, UnitType::Infantry, 1, 0);
        log(state, format!("{} placed a mech and an infantry on {name}.", player_name(state, id)), LogExtra::player(id));
        return Ok(());
    }
    let unit = structure_unit(kind);
    ensure(
        count_of(planet.units.get(&id), unit) < structure_limit(state, kind),
        format!("{name} cannot hold another {}.", unit_name(unit)),
    )?;
    ensure(
        units_available(state, id, unit) > 0,
        format!("You have no {} left in your reinforcements.", unit_name(unit)),
    )?;
    ensure(!is_demilitarized(planet), format!("{name} is a demilitarized zone."))?;
    let system = planet.system;
    add_units(&mut state.planets.get_mut(name).expect("planet exists").units, id, unit, 1, 0);
    log(state, format!("{} built a {} on {name}.", player_name(state, id), unit_name(unit)), LogExtra::player(id));
    // Minister of Industry
    if kind == StructureType::Spacedock {
        open_window(
            state,
            WindowId::AfterPlaceDock,
            WindowContext { system: Some(system), planet: Some(name.to_string()), ..Default::default() },
            Some(vec![id]),
            None,
        );
    }
    Ok(())
}

// --- Primary abilities ------------------------------------------------------

/// Starts a strategic action. When another player could stop it (Coup
/// d'Etat), it is first tried on a copy so that an illegal choice still fails
/// now, then held while they decide.
pub fn begin_strategic_action(state: &mut GameState, id: PlayerId, payload: &StrategicPayload) -> Result<()> {
    let others: Vec<PlayerId> = clockwise_from(state, id).into_iter().filter(|&other| other != id).collect();
    let context =
        WindowContext { player: Some(id), card: Some(payload_kind(payload).to_string()), ..Default::default() };
    let stoppable = others
        .iter()
        .any(|&other| !reactions_for(state, other, WindowId::BeforeStrategicAction, &context).is_empty());
    if !stoppable {
        return strategic_action(state, id, payload);
    }
    strategic_action(&mut state.clone(), id, payload)?;
    state.queued_strategic = Some(QueuedStrategic { player: id, payload: payload.clone() });
    open_window(state, WindowId::BeforeStrategicAction, context, Some(others), None);
    Ok(())
}

/// Performs a held strategic action once nobody stopped it.
pub fn continue_queued_strategic(state: &mut GameState) -> Result<bool> {
    let Some(queued) = state.queued_strategic.take() else { return Ok(false) };
    strategic_action(state, queued.player, &queued.payload)?;
    Ok(true)
}

pub fn strategic_action(state: &mut GameState, id: PlayerId, payload: &StrategicPayload) -> Result<()> {
    let player = player_of(state, id)?;
    let kind = payload_kind(payload);
    let held_index = player.strategy_cards.iter().position(|card| strategy_kind(&card.id) == kind);
    let Some(held_index) = held_index else { return fail("You do not hold that strategy card.") };
    ensure(!player.strategy_cards[held_index].exhausted, "You have already used that strategy card.")?;
    let held_id = player.strategy_cards[held_index].id.clone();
    let player_name_ = player.name.clone();

    let card = strategy_cards_by_id()[&held_id];
    break_duress(state, id, true);
    log(state, format!("{player_name_} played {}.", card.name), LogExtra::player(id));
    state.strategic = Some(StrategicAction { player: id, card: held_id.clone() });

    let mut secondary_for: Vec<PlayerId> = clockwise_from(state, id).into_iter().filter(|&other| other != id).collect();
    let mut free: Vec<PlayerId> = Vec::new();

    match payload {
        StrategicPayload::Leadership { influence, pools } => {
            let spent = payment_value(state, influence.as_ref(), Currency::Influence, true, None);
            if influence.is_some() {
                pay(state, id, influence.as_ref(), Currency::Influence, 0, None)?;
            }
            let gained = 3 + spent.div_euclid(INFLUENCE_PER_TOKEN);
            let received = set_pools(state, id, pools, gained)?;
            log(state, format!("{player_name_} gained {received} command tokens."), LogExtra::player(id));
        }
        StrategicPayload::Diplomacy { system: target, ready } => {
            if let Some(key) = *target {
                let system = system_of(state, key)?;
                ensure(
                    !system.planets.iter().any(|p| p == MECATOL_REX),
                    "Diplomacy cannot target the Mecatol Rex system.",
                )?;
                ensure(
                    system.planets.iter().any(|p| state.planets.get(p).is_some_and(|p| p.controller == Some(id))),
                    "Choose a system that contains a planet you control.",
                )?;
                for &other in &secondary_for {
                    if system_of(state, key)?.command_tokens.contains(&other) {
                        continue;
                    }
                    if tokens_in_reinforcements(state, other) <= 0 {
                        let target = state.players.get_mut(&other).expect("seated player");
                        let pools = &mut target.pools;
                        let pool = [Pool::Tactic, Pool::Strategy, Pool::Fleet].into_iter().find(|&p| *p.of(pools) > 0);
                        let Some(pool) = pool else { continue };
                        *pool.of(pools) -= 1;
                        if pool == Pool::Fleet {
                            enforce_fleet_supply(state, other)?;
                        }
                    }
                    system_of_mut(state, key)?.command_tokens.push(other);
                }
                let text = format!("Every other player placed a command token in {}.", describe_system(state, key)?);
                log(state, text, LogExtra::default());
            }
            ready_planets(state, id, ready)?;
        }
        StrategicPayload::Politics { speaker } => {
            if let Some(speaker) = *speaker {
                ensure(speaker != state.speaker, "Choose a player other than the current speaker.")?;
                ensure(state.players.contains_key(&speaker), "Unknown player.")?;
                state.speaker = speaker;
                log(state, format!("{} is now the speaker.", player_name(state, speaker)), LogExtra::default());
            }
            draw_action_cards(state, id, 2)?;
            let cards: Vec<String> = state.decks.agendas.draw.iter().take(2).cloned().collect();
            if !cards.is_empty() {
                ask(state, vec![NewPrompt::new(id, PromptBody::PoliticsAgenda { cards })]);
            }
        }
        StrategicPayload::Construction { structures, production, .. } => {
            if is_thunders_edge(&held_id) {
                ensure(structures.len() <= 2, "Construction places up to 2 structures.")?;
                if let Some(production) = production {
                    ensure(structures.len() <= 1, "Produce at a space dock or place a first structure, not both.")?;
                    produce(
                        state,
                        id,
                        production.system,
                        &production.units,
                        &production.payment,
                        ProduceOptions { docks_only: true, ..Default::default() },
                    )?;
                }
            } else {
                ensure(structures.len() <= 2, "Construction places up to 2 structures.")?;
                ensure(
                    structures.iter().filter(|s| s.structure == StructureType::Spacedock).count() <= 1,
                    "Construction places at most 1 space dock.",
                )?;
            }
            for structure in structures {
                place_structure(state, id, structure)?;
            }
        }
        StrategicPayload::Trade { allow } => {
            state.players.get_mut(&id).expect("player exists").trade_goods += 3;
            log(state, format!("{player_name_} gained 3 trade goods."), LogExtra::player(id));
            replenish_commodities(state, id)?;
            free = allow.clone().unwrap_or_default().into_iter().filter(|other| secondary_for.contains(other)).collect();
        }
        StrategicPayload::Warfare { remove_from, pools, .. } => {
            if is_thunders_edge(&held_id) {
                if let Some(pools) = pools {
                    set_pools(state, id, pools, 0)?;
                }
                let Some(remove_from) = *remove_from else { return fail("Choose a system for the tactical action.") };
                state.strategic = None;
                state.players.get_mut(&id).expect("player exists").strategy_cards[held_index].exhausted = true;
                activate_system(state, id, remove_from, ActivateOptions { free: true, influence: None })?;
                // The secondary is offered once the tactical action is under way.
                ask_secondaries(state, id, &held_id, &secondary_for, &[]);
                return Ok(());
            }
            let mut gained = 0;
            if let Some(key) = *remove_from {
                let system = system_of(state, key)?;
                ensure(system.command_tokens.contains(&id), "You have no command token in that system.")?;
                system_of_mut(state, key)?.command_tokens.retain(|&t| t != id);
                gained = 1;
                let text = format!("{player_name_} removed their command token from {}.", describe_system(state, key)?);
                log(state, text, LogExtra::player(id));
            }
            let current = state.players[&id].pools.clone();
            let pools = pools
                .clone()
                .unwrap_or(CommandPools { tactic: current.tactic + gained, ..current });
            set_pools(state, id, &pools, gained)?;
        }
        StrategicPayload::Technology { research: first, second, .. } => {
            if let Some(first) = first {
                research(state, id, first)?;
            }
            if let Some(second) = second {
                let cost = science_cost(state, id, SECOND_TECHNOLOGY_COST);
                pay(state, id, Some(&second.payment), Currency::Resources, cost, None)?;
                research(state, id, &second.research)?;
            }
        }
        StrategicPayload::Imperial { objective, payment } => {
            if let Some(objective) = objective.as_deref().filter(|o| !o.is_empty()) {
                ensure(
                    state.public_objectives.iter().any(|o| o.id == objective && o.revealed),
                    "Imperial scores a public objective.",
                )?;
                score_objective(state, id, objective, payment.as_ref())?;
            }
            if state.phase == Phase::Finished {
                return Ok(());
            }
            if state.planets.get(MECATOL_REX).is_some_and(|p| p.controller == Some(id)) {
                state.players.get_mut(&id).expect("player exists").bonus_victory_points += 1;
                let text = format!(
                    "{player_name_} gained 1 victory point for holding Mecatol Rex ({} VP).",
                    victory_points(state, id)
                );
                log(state, text, LogExtra::player(id));
                check_victory(state);
                if state.phase == Phase::Finished {
                    return Ok(());
                }
            } else {
                draw_secret_objective(state, id)?;
            }
        }
    }

    // Secondaries wait behind anything the primary itself is waiting on.
    secondary_for.retain(|other| !state.players[other].eliminated);
    ask_secondaries(state, id, &held_id, &secondary_for, &free);
    // Peace Accords, Acquiescence
    open_window(
        state,
        WindowId::AfterStrategicAction,
        WindowContext { player: Some(id), card: Some(kind.to_string()), ..Default::default() },
        None,
        None,
    );
    Ok(())
}

pub fn ask_secondaries(state: &mut GameState, from: PlayerId, card: &str, players: &[PlayerId], free: &[PlayerId]) {
    let group = state.next_id;
    state.next_id += 1;
    for &player in players {
        let id = state.next_id;
        state.next_id += 1;
        state.prompts.push(Prompt {
            id,
            player,
            group,
            body: PromptBody::Secondary {
                card: card.to_string(),
                from,
                free: if free.contains(&player) { Some(true) } else { None },
            },
        });
    }
}

pub fn finish_strategic(state: &mut GameState) {
    let Some(strategic) = state.strategic.take() else { return };
    if let Some(held) =
        state.players.get_mut(&strategic.player).and_then(|p| p.strategy_cards.iter_mut().find(|c| c.id == strategic.card))
    {
        held.exhausted = true;
    }
    state.actions_this_turn += 1;
    after_action(state, strategic.player);
}

fn ready_planets(state: &mut GameState, id: PlayerId, planets: &[String]) -> Result<()> {
    ensure(planets.len() <= 2, "Diplomacy readies up to 2 planets.")?;
    for name in planets {
        let planet = planet_of(state, name)?;
        ensure(planet.controller == Some(id), format!("You do not control {name}."))?;
        state.planets.get_mut(name).expect("planet exists").exhausted = false;
    }
    if !planets.is_empty() {
        log(state, format!("{} readied {}.", player_name(state, id), planets.join(" and ")), LogExtra::player(id));
    }
    Ok(())
}

// --- Secondary abilities ----------------------------------------------------

/// `prompt` is a "secondary" prompt.
pub fn resolve_secondary(
    state: &mut GameState,
    id: PlayerId,
    prompt: &Prompt,
    payload: Option<&StrategicPayload>,
    jae_mir_kan: Option<SystemKey>,
) -> Result<()> {
    let PromptBody::Secondary { card: prompt_card, from: prompt_from, free: prompt_free } = &prompt.body else {
        panic!("resolve_secondary takes a secondary prompt");
    };
    let prompt_free = prompt_free.unwrap_or(false);
    let player = player_of(state, id)?;
    let name = player.name.clone();
    let faction = player.faction;
    let card = strategy_cards_by_id()[prompt_card];
    let Some(payload) = payload else {
        log(state, format!("{name} passed on {}.", card.name), LogExtra::player(id));
        return Ok(());
    };
    let kind = strategy_kind(prompt_card);
    ensure(payload_kind(payload) == kind, "That does not match the strategy card played.")?;

    // Leadership's secondary is free; Trade's is when the active player says
    // so, and always for the Hacan (Masters of Trade).
    let costs_token = kind != "leadership" && !prompt_free && !(kind == "trade" && faction == FactionId::Hacan);
    if let (true, Some(key)) = (costs_token, jae_mir_kan) {
        // Jae Mir Kan: the active player's token is spent instead.
        ensure(usable_leaders(state, id).iter().any(|l| l == "mahactagent"), "You cannot use Jae Mir Kan.")?;
        let system = system_of(state, key)?;
        ensure(system.command_tokens.contains(prompt_from), "The active player has no command token there.")?;
        spend_leader(state, id, "mahactagent")?;
        system_of_mut(state, key)?.command_tokens.retain(|t| t != prompt_from);
    } else if costs_token {
        spend_strategy_token(state, id)?;
    }
    log(state, format!("{name} used the secondary of {}.", card.name), LogExtra::player(id));

    match payload {
        StrategicPayload::Leadership { influence, pools } => {
            let spent = payment_value(state, influence.as_ref(), Currency::Influence, true, None);
            pay(state, id, influence.as_ref(), Currency::Influence, 0, None)?;
            let gained = spent.div_euclid(INFLUENCE_PER_TOKEN);
            ensure(gained > 0, "Spend at least 3 influence to gain a command token.")?;
            set_pools(state, id, pools, gained)?;
        }
        StrategicPayload::Diplomacy { ready, .. } => {
            ready_planets(state, id, ready)?;
            open_window(
                state,
                WindowId::AfterStrategicAction,
                WindowContext { player: Some(id), card: Some("diplomacy".into()), ..Default::default() },
                Some(vec![id]),
                None,
            );
        }
        StrategicPayload::Politics { .. } => {
            draw_action_cards(state, id, 2)?;
        }
        StrategicPayload::Construction { structures, .. } => {
            let structure = structures.first();
            let Some(structure) = structure.filter(|_| structures.len() == 1) else {
                return fail("Construction's secondary places 1 structure.");
            };
            if !is_thunders_edge(prompt_card) && !prompt_free {
                // The spent token lands in the structure's system.
                let key = planet_of(state, &structure.planet)?.system;
                let system = system_of_mut(state, key)?;
                if !system.command_tokens.contains(&id) {
                    system.command_tokens.push(id);
                }
            }
            place_structure(state, id, structure)?;
        }
        StrategicPayload::Trade { .. } => {
            replenish_commodities(state, id)?;
        }
        StrategicPayload::Warfare { production, .. } => {
            let Some(production) = production else { return fail("Choose units to produce.") };
            secondary_production(state, id, &production.units, &production.payment, is_thunders_edge(prompt_card))?;
        }
        StrategicPayload::Technology { research: first, second, payment } => {
            // Brilliant: the Jol-Nar resolve the primary ability instead.
            if faction == FactionId::Jolnar {
                if let Some(first) = first {
                    research(state, id, first)?;
                }
                if let Some(second) = second {
                    let cost = science_cost(state, id, SECOND_TECHNOLOGY_COST);
                    pay(state, id, Some(&second.payment), Currency::Resources, cost, None)?;
                    research(state, id, &second.research)?;
                }
                return Ok(());
            }
            let Some(first) = first else { return fail("Choose a technology to research.") };
            let cost = science_cost(state, id, SECONDARY_TECHNOLOGY_COST);
            pay(state, id, payment.as_ref(), Currency::Resources, cost, None)?;
            research(state, id, first)?;
        }
        StrategicPayload::Imperial { .. } => {
            draw_secret_objective(state, id)?;
        }
    }
    Ok(())
}

fn secondary_production(
    state: &mut GameState,
    id: PlayerId,
    units: &[ProductionOrder],
    payment: &Payment,
    all_units: bool,
) -> Result<()> {
    let home = state.players[&id].home;
    produce(state, id, home, units, payment, ProduceOptions { docks_only: !all_units, ..Default::default() })
}

pub fn order_agendas(state: &mut GameState, cards: &[String], top: &[String], bottom: &[String]) -> Result<()> {
    let chosen: Vec<&String> = top.iter().chain(bottom.iter()).collect();
    ensure(
        chosen.len() == cards.len() && cards.iter().all(|c| chosen.contains(&c)),
        "Place each of the agendas on the top or the bottom of the deck.",
    )?;
    let deck = &mut state.decks.agendas;
    deck.draw.retain(|card| !cards.contains(card));
    let mut draw = top.to_vec();
    draw.append(&mut deck.draw);
    draw.extend_from_slice(bottom);
    deck.draw = draw;
    Ok(())
}
