//! Port of app/game/engine/setup.ts: creating a game from a finished draft.
use std::collections::{BTreeMap, HashSet};

use indexmap::{IndexMap, IndexSet};

use crate::actions::StructureType;
use crate::data::{
    action_cards, agendas, enabled_in, explorations, faction_setup_for, factions, faction_name, faction_systems,
    is_enabled, leaders, leaders_by_id, objectives, promissory_notes, relics, resolve_technology,
    strategy_cards_for, technologies, technologies_by_id, unit_name, ExplorationDeck, LeaderData, ObjectiveKind,
};
use crate::engine::board::{system_info, CREUSS_GATE_ID, MECATOL_REX, OFF_BOARD, WORMHOLE_NEXUS_ID};
use crate::engine::control::exploration_deck;
use crate::engine::helpers::{add_units, ask, ensure, entries, log, player_of, shuffle, take_prompt, LogExtra, NewPrompt};
use crate::engine::strategic::structure_limit_of;
use crate::engine::thunders_edge::EXPEDITION_SLICES;
use crate::engine::{GameError, Result};
use crate::state::{
    Breakthrough, CommandPools, Deck, Decks, Expansion, FactionId, GameOptions, GameState, LeaderState, LeaderStatus,
    LeaderType, Phase, PlayerId, PlayerState, PromissoryNote, PromptBody, PublicObjective, SystemKey, SystemState,
    TiMap, Tile, UnitCounts, UnitType, Wormhole, PlanetState,
};

#[derive(Debug, Clone, PartialEq)]
pub struct GamePlayerSetup {
    pub id: PlayerId,
    pub name: String,
    pub faction: FactionId,
    /// Council Keleres only: whose home system they take.
    pub faction_variant: Option<FactionId>,
    pub color: Option<String>,
    /// 0 is the speaker.
    pub speaker_order: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GameSetup {
    pub players: Vec<GamePlayerSetup>,
    /// Finished draft map; HOME tiles carry the player seated there.
    pub map: TiMap,
    pub options: GameOptions,
    pub seed: i32,
}

pub const DEFAULT_COLORS: [&str; 8] = ["Blue", "Red", "Green", "Yellow", "Purple", "Orange", "Black", "Magenta"];

/// Agendas Prophecy of Kings removes from the deck, as the expansion replaces
/// them with exploration cards and relics.
const AGENDAS_REMOVED_BY_POK: [&str; 13] = [
    "Core Mining",
    "Demilitarized Zone",
    "Holy Planet of Ixth",
    "Research Team: Biotic",
    "Research Team: Cybernetic",
    "Research Team: Propulsion",
    "Research Team: Warfare",
    "Senate Sanctuary",
    "Shard of the Throne",
    "Terraforming Initiative",
    "The Crown of Emphidia",
    "The Crown of Thalnos",
    // Reprinted in Prophecy of Kings.
    "Representative Government (Base Game)",
];

const STARTING_POOLS: CommandPools = CommandPools { tactic: 3, fleet: 3, strategy: 2 };

/// The printing of a leader in use: a faction sheet may name a later printing
/// (Thunder's Edge) whose content is switched off, so fall back to the
/// enabled card of the same name.
fn leader_printing(id: &str, expansions: &[Expansion]) -> Option<&'static LeaderData> {
    let leader = *leaders_by_id().get(id)?;
    if is_enabled(leader.source, expansions) {
        return Some(leader);
    }
    leaders().iter().find(|l| {
        l.faction == leader.faction
            && l.kind == leader.kind
            && l.name == leader.name
            && is_enabled(l.source, expansions)
    })
}
/// Mahact purge their own Alliance during setup.
const ALLIANCE: &str = "an";
const KELERES_STARTING_TECH: i32 = 2;
const OBJECTIVES_PER_STAGE: usize = 5;

/// `factions[f]?.name ?? f`.
fn faction_display_name(faction: FactionId) -> String {
    factions().get(&faction).map_or_else(|| faction_name(faction), |f| f.name.clone())
}

/// Checks that a game can be started, returning a reason when it cannot.
pub fn setup_problem(setup: &GameSetup) -> Option<String> {
    let players = &setup.players;
    let options = &setup.options;
    if players.len() < 3 || players.len() > 8 {
        return Some("A game needs between 3 and 8 players.".to_string());
    }
    let uses_leaders = options.expansions.contains(&Expansion::Pok);
    for expansion in [Expansion::Codex2, Expansion::Codex3] {
        if options.expansions.contains(&expansion) && !uses_leaders {
            return Some("Codex II and Codex III need Prophecy of Kings.".to_string());
        }
    }
    let mut taken: HashSet<FactionId> = HashSet::new();
    for player in players {
        let setup_data = faction_setup_for(player.faction, player.faction_variant);
        let name = faction_display_name(player.faction);
        let Some(setup_data) = setup_data else {
            return Some(format!("{name} is not supported yet: only official factions can be played."));
        };
        if !is_enabled(setup_data.source, &options.expansions) {
            return Some(format!("{name} needs an expansion that is switched off for this game."));
        }
        if taken.contains(&player.faction) {
            return Some(format!("{name} was chosen twice."));
        }
        taken.insert(player.faction);
        let seated =
            setup.map.iter().any(|t| matches!(t, Tile::Home { player_id: Some(p), .. } if *p == player.id));
        if !seated {
            return Some(format!("{} has no home system on the map.", player.name));
        }
    }
    for player in players {
        if player.faction != FactionId::Keleres {
            continue;
        }
        let Some(variant) = player.faction_variant else {
            return Some("Council Keleres must choose a home system.".to_string());
        };
        if taken.contains(&variant) {
            return Some(format!(
                "Council Keleres cannot use the home system of {}, who are in the game.",
                factions()[&variant].name
            ));
        }
    }
    None
}

fn home_system_faction(player: &GamePlayerSetup) -> FactionId {
    if player.faction == FactionId::Keleres {
        player.faction_variant.expect("Keleres chose a home system")
    } else {
        player.faction
    }
}

/// Clockwise order around the table, judged from where home systems sit.
fn seating_order(setup: &GameSetup) -> Vec<PlayerId> {
    let angle = |x: i32, y: i32| -> f64 {
        let (x, y) = (x as f64, y as f64);
        // Same projection the map uses; screen y grows downwards.
        (3f64.sqrt() * (y + x / 2.0)).atan2(1.5 * x)
    };
    let mut homes: Vec<(f64, PlayerId)> = setup
        .map
        .iter()
        .filter_map(|t| match t {
            Tile::Home { position, player_id: Some(p), .. } if setup.players.iter().any(|q| q.id == *p) => {
                Some((angle(position.x, position.y), *p))
            }
            _ => None,
        })
        .collect();
    homes.sort_by(|a, b| a.0.partial_cmp(&b.0).expect("angles are numbers"));
    homes.into_iter().map(|(_, p)| p).collect()
}

fn empty_system(key: SystemKey, system_id: &str, on_board: bool) -> SystemState {
    SystemState {
        key,
        system_id: system_id.to_string(),
        on_board,
        planets: system_info(system_id).map_or_else(Vec::new, |i| i.planets.iter().map(|p| p.name.clone()).collect()),
        space: BTreeMap::new(),
        command_tokens: vec![],
        frontier: false,
        added_wormholes: vec![],
        inactive_wormholes: vec![],
        home_of: None,
    }
}

fn deck_of(state: &mut GameState, ids: Vec<String>) -> Deck {
    Deck { draw: shuffle(state, &ids), discard: vec![] }
}

fn empty_deck() -> Deck {
    Deck { draw: vec![], discard: vec![] }
}

pub fn create_game(setup: &GameSetup) -> Result<GameState> {
    if let Some(problem) = setup_problem(setup) {
        return Err(GameError::new(problem));
    }

    let options = &setup.options;
    let expansions = options.expansions.clone();
    let uses_pok = expansions.contains(&Expansion::Pok);
    let mut by_order: Vec<&GamePlayerSetup> = setup.players.iter().collect();
    by_order.sort_by(|a, b| a.speaker_order.cmp(&b.speaker_order));
    let speaker = by_order[0];

    let mut state = GameState {
        version: 0,
        options: options.clone(),
        round: 1,
        phase: Phase::Setup,
        seating: seating_order(setup),
        players: BTreeMap::new(),
        speaker: speaker.id,
        active_player: None,
        actions_this_turn: 0,
        traded_with: vec![],
        map: vec![],
        systems: BTreeMap::new(),
        planets: IndexMap::new(),
        custodians: true,
        strategy_cards: strategy_cards_for(&expansions).iter().map(|c| c.id.clone()).collect(),
        strategy_card_bonus: IndexMap::new(),
        last_pick: None,
        disgraced: None,
        strategy_ending: None,
        zero_token: None,
        turn_ending: None,
        queued_strategic: None,
        ready_limit: None,
        ion_storm: None,
        last_activated: None,
        expedition: None,
        fracture: None,
        skip_turn: None,
        duress: None,
        borrowed_technologies: None,
        severed: None,
        executed: None,
        next_strategy_effects: None,
        decks: Decks {
            action_cards: empty_deck(),
            agendas: empty_deck(),
            secret_objectives: empty_deck(),
            stage1: empty_deck(),
            stage2: empty_deck(),
            cultural: empty_deck(),
            hazardous: empty_deck(),
            industrial: empty_deck(),
            frontier: empty_deck(),
            relics: empty_deck(),
        },
        public_objectives: vec![],
        laws: vec![],
        tactical: None,
        strategic: None,
        agenda: None,
        status_step: None,
        transactions: vec![],
        prompts: vec![],
        pending: None,
        next_id: 1,
        rng: setup.seed,
        log: vec![],
        winner: None,
    };

    // --- Board ---
    let mut off_board = OFF_BOARD;
    let mut homes: IndexMap<PlayerId, SystemKey> = IndexMap::new();
    let mut map: TiMap = Vec::with_capacity(setup.map.len());
    for tile in &setup.map {
        let Tile::Home { idx, position, player_id, .. } = tile else {
            map.push(tile.clone());
            continue;
        };
        let player = setup.players.iter().find(|p| Some(p.id) == *player_id);
        let Some(player) = player else {
            map.push(Tile::Open { idx: *idx, position: position.clone() });
            continue;
        };

        let home_id = faction_systems()[&home_system_faction(player)].id.clone();
        if player.faction == FactionId::Creuss {
            // The Creuss home system sits off the board; its gate takes the seat.
            let key = off_board;
            off_board += 1;
            let mut system = empty_system(key, &home_id, false);
            system.home_of = Some(player.id);
            state.systems.insert(key, system);
            homes.insert(player.id, key);
            map.push(Tile::System {
                idx: *idx,
                position: position.clone(),
                system_id: CREUSS_GATE_ID.to_string(),
                rotation: None,
            });
            continue;
        }
        homes.insert(player.id, *idx);
        map.push(Tile::System { idx: *idx, position: position.clone(), system_id: home_id, rotation: None });
    }
    state.map = map;

    for (idx, tile) in state.map.iter().enumerate() {
        let Tile::System { system_id, .. } = tile else { continue };
        let Some(info) = system_info(system_id) else { continue };
        if info.kind == crate::data::SystemType::Hyperlane {
            continue;
        }
        let idx = idx as SystemKey;
        let mut system = empty_system(idx, system_id, true);
        if let Some((&owner, _)) = homes.iter().find(|(_, &key)| key == idx) {
            system.home_of = Some(owner);
        }
        state.systems.insert(idx, system);
    }

    if uses_pok {
        let key = off_board;
        off_board += 1;
        let mut system = empty_system(key, WORMHOLE_NEXUS_ID, false);
        system.inactive_wormholes = vec![Wormhole::Alpha, Wormhole::Beta];
        state.systems.insert(key, system);
    }
    let _ = off_board;

    for system in state.systems.values_mut() {
        for name in &system.planets {
            state.planets.insert(
                name.clone(),
                PlanetState {
                    name: name.clone(),
                    system: system.key,
                    controller: None,
                    exhausted: false,
                    units: BTreeMap::new(),
                    attachments: vec![],
                    legendary_exhausted: None,
                    sleeper: None,
                },
            );
        }
        if uses_pok && system.planets.is_empty() && system.home_of.is_none() {
            system.frontier = true;
        }
    }
    state.custodians = state.planets.contains_key(MECATOL_REX);
    if expansions.contains(&Expansion::Te) {
        state.expedition = Some(vec![None; EXPEDITION_SLICES as usize]);
    }

    // --- Common decks ---
    let removed_agendas: &[&str] = if uses_pok { &AGENDAS_REMOVED_BY_POK } else { &[] };
    let cards = enabled_in(action_cards(), &expansions).iter().map(|c| c.id.clone()).collect();
    state.decks.action_cards = deck_of(&mut state, cards);
    let cards = enabled_in(agendas(), &expansions)
        .iter()
        .filter(|a| !removed_agendas.contains(&a.name.as_str()))
        .map(|a| a.id.clone())
        .collect();
    state.decks.agendas = deck_of(&mut state, cards);
    let objective_pool = enabled_in(objectives(), &expansions);
    let of_kind = |kind: ObjectiveKind| -> Vec<String> {
        objective_pool.iter().filter(|o| o.kind == kind).map(|o| o.id.clone()).collect()
    };
    state.decks.secret_objectives = deck_of(&mut state, of_kind(ObjectiveKind::Secret));
    let mut stage1 = deck_of(&mut state, of_kind(ObjectiveKind::Stage1)).draw;
    stage1.truncate(OBJECTIVES_PER_STAGE);
    let mut stage2 = deck_of(&mut state, of_kind(ObjectiveKind::Stage2)).draw;
    stage2.truncate(OBJECTIVES_PER_STAGE);
    state.public_objectives = stage1
        .into_iter()
        .chain(stage2)
        .enumerate()
        .map(|(idx, id)| PublicObjective { id, revealed: idx < 2, scored_by: vec![] })
        .collect();

    if uses_pok {
        let cards = enabled_in(explorations(), &expansions);
        for deck in [ExplorationDeck::Cultural, ExplorationDeck::Hazardous, ExplorationDeck::Industrial, ExplorationDeck::Frontier]
        {
            let ids = cards.iter().filter(|c| c.deck == deck).map(|c| c.id.clone()).collect();
            let shuffled = deck_of(&mut state, ids);
            *exploration_deck(&mut state.decks, deck) = shuffled;
        }
        let ids = enabled_in(relics(), &expansions).iter().map(|r| r.id.clone()).collect();
        state.decks.relics = deck_of(&mut state, ids);
    }

    // --- Players ---
    let mut unplaced: IndexMap<PlayerId, (UnitCounts, IndexMap<String, UnitCounts>)> = IndexMap::new();
    let notes = enabled_in(promissory_notes(), &expansions);
    for (idx, entry) in setup.players.iter().enumerate() {
        let data = faction_setup_for(entry.faction, entry.faction_variant).expect("faction is supported");
        let home = homes[&entry.id];
        let technologies: Vec<String> = data
            .starting_tech
            .iter()
            .filter_map(|id| resolve_technology(id, &expansions).map(|t| t.id.clone()))
            .collect();

        let player = PlayerState {
            id: entry.id,
            name: entry.name.clone(),
            faction: entry.faction,
            faction_variant: entry.faction_variant,
            color: entry.color.clone().unwrap_or_else(|| DEFAULT_COLORS[idx % DEFAULT_COLORS.len()].to_string()),
            seat: state.seating.iter().position(|&s| s == entry.id).map_or(-1, |s| s as i32),
            home,
            commodities: 0,
            commodity_limit: data.commodities,
            trade_goods: 0,
            pools: STARTING_POOLS,
            technologies,
            exhausted_technologies: vec![],
            action_cards: vec![],
            secret_objectives: vec![],
            scored_secrets: vec![],
            promissory_notes: notes
                .iter()
                .filter(|n| n.faction.is_none_or(|f| f == entry.faction))
                .filter(|n| !(entry.faction == FactionId::Mahact && n.id == ALLIANCE))
                .map(|n| PromissoryNote { id: n.id.clone(), owner: entry.id })
                .collect(),
            promissory_notes_in_play: vec![],
            strategy_cards: vec![],
            leaders: if uses_pok {
                data.leaders
                    .iter()
                    .filter_map(|id| leader_printing(id, &expansions))
                    .map(|l| LeaderState {
                        id: l.id.clone(),
                        kind: l.kind,
                        status: if l.kind == LeaderType::Agent { LeaderStatus::Ready } else { LeaderStatus::Locked },
                        trade_goods: None,
                    })
                    .collect()
            } else {
                vec![]
            },
            relics: vec![],
            exhausted_relics: vec![],
            relic_fragments: vec![],
            breakthrough: match &data.breakthrough {
                Some(id) if expansions.contains(&Expansion::Te) => {
                    Some(Breakthrough { id: id.clone(), unlocked: false, exhausted: false })
                }
                _ => None,
            },
            passed: false,
            achievements: None,
            reviving_infantry: None,
            used: None,
            keeps_strategy_cards: None,
            exploration_cards: None,
            captured: None,
            edict_tokens: None,
            reviving_legionnaires: None,
            no_public_objectives: None,
            bonus_victory_points: 0,
            eliminated: false,
        };
        state.players.insert(entry.id, player);

        let planets = state.systems[&home].planets.clone();
        for name in &planets {
            state.planets.get_mut(name).expect("home planet exists").controller = Some(entry.id);
        }
        let system = state.systems.get_mut(&home).expect("home system exists");
        for (kind, count) in entries(Some(&data.starting_units.space)) {
            add_units(&mut system.space, entry.id, kind, count, 0);
        }
        // Ground forces and structures go on whichever home planets the
        // player likes; with a single home planet there is nothing to decide.
        let mut sheet: IndexMap<String, UnitCounts> = IndexMap::new();
        let mut units: UnitCounts = IndexMap::new();
        for (name, counts) in &data.starting_units.planets {
            let planet = if planets.contains(name) {
                name.clone()
            } else {
                planets.first().cloned().unwrap_or_else(|| "undefined".to_string())
            };
            for (kind, count) in entries(Some(counts)) {
                if kind == UnitType::Mech && !uses_pok {
                    continue;
                }
                let on_planet = sheet.entry(planet.clone()).or_default();
                *on_planet.entry(kind).or_insert(0) += count;
                *units.entry(kind).or_insert(0) += count;
            }
        }
        let suggested = suggested_placement(&state.systems[&home], &units, &sheet);
        if planets.len() > 1 {
            unplaced.insert(entry.id, (units, suggested));
        } else {
            place_units(&mut state, entry.id, &suggested);
        }
    }

    // --- Opening decisions ---
    // Every player makes their own setup decisions at the same time.
    let mut prompts: Vec<NewPrompt> = Vec::new();
    for id in state.seating.clone() {
        let home = state.players[&id].home;
        if let Some((units, suggested)) = unplaced.get(&id) {
            prompts.push(NewPrompt::new(
                id,
                PromptBody::PlaceStartingUnits {
                    planets: state.systems[&home].planets.clone(),
                    units: units.clone(),
                    suggested: suggested.clone(),
                },
            ));
        }
        prompts.extend(starting_tech_prompt(&state, id));
        let draw = &mut state.decks.secret_objectives.draw;
        let first = draw.remove(0);
        let second = draw.remove(0);
        prompts.push(NewPrompt::new(id, PromptBody::ChooseSecret { options: vec![first, second] }));
    }
    ask(&mut state, prompts);

    let text = format!("The game begins. {} is the speaker.", state.players[&state.speaker].name);
    log(&mut state, text, LogExtra::default());
    Ok(state)
}

fn starting_tech_prompt(state: &GameState, id: PlayerId) -> Vec<NewPrompt> {
    let expansions = &state.options.expansions;
    let player = &state.players[&id];
    let data = faction_setup_for(player.faction, player.faction_variant).expect("faction is supported");
    if data.starting_tech_choices == 0 {
        return vec![];
    }
    // Factions that name no options choose from every technology that has no
    // prerequisites.
    let listed: Vec<String> = if !data.starting_tech_options.is_empty() {
        data.starting_tech_options.clone()
    } else {
        technologies()
            .iter()
            .filter(|t| t.faction.is_none() && !t.unit_upgrade && t.prerequisites.is_empty())
            .map(|t| t.id.clone())
            .collect()
    };
    let options: IndexSet<String> =
        listed.iter().filter_map(|tech| resolve_technology(tech, expansions).map(|t| t.id.clone())).collect();
    let options: Vec<String> = options.into_iter().collect();
    let count = data.starting_tech_choices.min(options.len() as i32);
    if count == 0 {
        return vec![];
    }
    vec![NewPrompt::new(id, PromptBody::ChooseStartingTech { options, count })]
}

/// Council Keleres start with 2 non-faction technologies owned by other
/// players, so they choose once everyone else has their starting
/// technologies. Returns whether anyone was asked.
pub fn ask_keleres_starting_tech(state: &mut GameState) -> bool {
    let Some(keleres) =
        state.players.values().find(|p| p.faction == FactionId::Keleres && p.technologies.is_empty()).map(|p| p.id)
    else {
        return false;
    };
    let owned: IndexSet<String> = state
        .players
        .values()
        .filter(|p| p.id != keleres)
        .flat_map(|p| p.technologies.iter())
        .filter(|tech| !technologies_by_id().get(*tech).is_some_and(|t| t.faction.is_some()))
        .cloned()
        .collect();
    let mut options: Vec<String> = owned.into_iter().collect();
    // Default sort: by UTF-16 code units.
    options.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let count = KELERES_STARTING_TECH.min(options.len() as i32);
    if count == 0 {
        return false;
    }
    ask(state, vec![NewPrompt::new(keleres, PromptBody::ChooseStartingTech { options, count })]);
    true
}

fn place_units(state: &mut GameState, id: PlayerId, placement: &IndexMap<String, UnitCounts>) {
    for (name, counts) in placement {
        for (kind, count) in entries(Some(counts)) {
            let planet = state.planets.get_mut(name).expect("planet exists");
            add_units(&mut planet.units, id, kind, count, 0);
        }
    }
}

/// Puts a player's starting ground forces and structures on their home planets.
pub fn place_starting_units(
    state: &mut GameState,
    id: PlayerId,
    placement: &IndexMap<String, UnitCounts>,
) -> Result<()> {
    let name = player_of(state, id)?.name.clone();
    let prompt = take_prompt(state, id, "placeStartingUnits", None)?;
    let PromptBody::PlaceStartingUnits { planets, units, .. } = prompt.body else {
        unreachable!("took a placeStartingUnits prompt")
    };
    let mut placed: UnitCounts = IndexMap::new();
    for (planet, counts) in placement {
        ensure(planets.contains(planet), format!("{planet} is not one of your home planets."))?;
        for (kind, count) in entries(Some(counts)) {
            ensure(count >= 0, "Unit counts must be whole numbers.")?;
            let structure = match kind {
                UnitType::Pds => Some(StructureType::Pds),
                UnitType::Spacedock => Some(StructureType::Spacedock),
                _ => None,
            };
            if let Some(structure) = structure {
                let limit = structure_limit_of(structure);
                ensure(count <= limit, format!("{planet} can hold at most {limit} {}.", unit_name(kind)))?;
            }
            *placed.entry(kind).or_insert(0) += count;
        }
    }
    let types: IndexSet<UnitType> =
        entries(Some(&units)).into_iter().chain(entries(Some(&placed))).map(|(kind, _)| kind).collect();
    for kind in types {
        let wanted = units.get(&kind).copied().unwrap_or(0);
        ensure(
            placed.get(&kind).copied().unwrap_or(0) == wanted,
            format!("Place exactly {wanted} {}.", unit_name(kind)),
        )?;
    }
    place_units(state, id, placement);
    log(state, format!("{name} placed their starting units."), LogExtra::player(id));
    Ok(())
}

/// Where a player's starting ground forces and structures are offered:
/// infantry split evenly across the home planets and space docks on the
/// best resource planets. Anything else stays where the faction sheet puts
/// it.
fn suggested_placement(
    system: &SystemState,
    units: &UnitCounts,
    sheet: &IndexMap<String, UnitCounts>,
) -> IndexMap<String, UnitCounts> {
    let printed = system_info(&system.system_id).map_or(&[][..], |i| i.planets.as_slice());
    let value = |name: &str| printed.iter().find(|p| p.name == name);
    // Most resources first, then most influence; ties keep tile order.
    let mut ranked = system.planets.clone();
    ranked.sort_by(|a, b| {
        let resources = |n: &str| value(n).map_or(0, |p| p.resources);
        let influence = |n: &str| value(n).map_or(0, |p| p.influence);
        resources(b).cmp(&resources(a)).then_with(|| influence(b).cmp(&influence(a)))
    });

    let mut placement: IndexMap<String, UnitCounts> = IndexMap::new();
    let mut add = |planet: &str, kind: UnitType, count: i32| {
        if count <= 0 {
            return;
        }
        let on_planet = placement.entry(planet.to_string()).or_default();
        *on_planet.entry(kind).or_insert(0) += count;
    };

    let infantry = units.get(&UnitType::Infantry).copied().unwrap_or(0);
    let len = ranked.len() as i32;
    for (i, planet) in ranked.iter().enumerate() {
        let extra = if (i as i32) < infantry % len { 1 } else { 0 };
        add(planet, UnitType::Infantry, infantry / len + extra);
    }
    if !ranked.is_empty() {
        for i in 0..units.get(&UnitType::Spacedock).copied().unwrap_or(0) {
            add(&ranked[(i as usize) % ranked.len()], UnitType::Spacedock, 1);
        }
    }
    for (planet, counts) in sheet {
        for (kind, count) in entries(Some(counts)) {
            if kind != UnitType::Infantry && kind != UnitType::Spacedock {
                add(planet, kind, count);
            }
        }
    }
    placement
}
