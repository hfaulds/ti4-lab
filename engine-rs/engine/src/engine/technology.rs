//! Port of app/game/engine/technology.ts.
use std::collections::HashSet;

use indexmap::IndexMap;

use crate::actions::Research;
use crate::data::{available_technologies, technologies_by_id, TechColor, TechnologyData};
use crate::engine::board::planet_tech_specialties;
use crate::engine::economy::{pay, Currency};
use crate::engine::effects::helpers::{destroy_units, Where};
use crate::engine::helpers::{ask, draw_action_cards, ensure, fail, has_tech, log, player_of, LogExtra, NewPrompt};
use crate::engine::leaders::has_commander;
use crate::engine::reactions::open_window;
use crate::engine::thunders_edge::{apply_synergy, synergy_colors};
use crate::engine::Result;
use crate::state::{FactionId, GameState, PlayerId, PromptBody, UnitType, WindowContext, WindowId};

const AIDA: &str = "aida";

/// `RESEARCH_TEAMS[attachment]`.
fn research_team(attachment: &str) -> Option<TechColor> {
    match attachment {
        "rt_biotic" => Some(TechColor::Biotic),
        "rt_cybernetic" => Some(TechColor::Cybernetic),
        "rt_propulsion" => Some(TechColor::Propulsion),
        "rt_warfare" => Some(TechColor::Warfare),
        _ => None,
    }
}

/// Destroys a player's cheapest non-fighter ship (the engine chooses).
fn lose_cheapest_ship(state: &mut GameState, id: PlayerId) -> Result<()> {
    let ships = [
        UnitType::Destroyer,
        UnitType::Cruiser,
        UnitType::Carrier,
        UnitType::Dreadnought,
        UnitType::Flagship,
        UnitType::Warsun,
    ];
    for kind in ships {
        let system = state
            .systems
            .values()
            .find(|s| s.space.get(&id).and_then(|g| g.get(&kind)).map_or(0, |st| st.count) > 0)
            .map(|s| s.key);
        let Some(system) = system else { continue };
        destroy_units(state, id, &Where::space(system), kind, 1, None)?;
        let text = format!("Anti-Intellectual Revolution: {} lost a ship.", state.players[&id].name);
        log(state, text, LogExtra::player(id));
        return Ok(());
    }
    Ok(())
}

const PSYCHOARCHAEOLOGY: &str = "pa";

/// The TypeScript `TechColor` string ("BIOTIC").
pub fn color_name(color: TechColor) -> &'static str {
    match color {
        TechColor::Biotic => "BIOTIC",
        TechColor::Warfare => "WARFARE",
        TechColor::Propulsion => "PROPULSION",
        TechColor::Cybernetic => "CYBERNETIC",
    }
}

/// Technologies of each color a player owns, unit upgrades aside, in the
/// order the colors first appear.
pub fn owned_colors(state: &GameState, id: PlayerId) -> IndexMap<TechColor, i32> {
    let mut counts = IndexMap::new();
    for tech in &state.players[&id].technologies {
        let Some(data) = technologies_by_id().get(tech) else { continue };
        let Some(color) = data.color else { continue };
        if data.unit_upgrade {
            continue;
        }
        *counts.entry(color).or_insert(0) += 1;
    }
    counts
}

/// Technologies a player could still research, prerequisites aside.
pub fn researchable_technologies(state: &GameState, id: PlayerId) -> Vec<&'static TechnologyData> {
    let player = &state.players[&id];
    available_technologies(player.faction, &state.options.expansions)
        .into_iter()
        .filter(|tech| !player.technologies.contains(&tech.id))
        .collect()
}

/// Prerequisites a player has not met from technologies alone.
pub fn missing_prerequisites(state: &GameState, id: PlayerId, technology: &str) -> Vec<TechColor> {
    let mut owned = owned_colors(state, id);
    if has_commander(state, id, "yincommander") {
        *owned.entry(TechColor::Biotic).or_insert(0) += 1;
    }
    let mut missing = Vec::new();
    let prerequisites = technologies_by_id().get(technology).map_or(&[][..], |t| &t.prerequisites[..]);
    for &color in prerequisites {
        match owned.get_mut(&color) {
            Some(n) if *n > 0 => *n -= 1,
            _ => missing.push(color),
        }
    }
    apply_synergy(state, id, &mut owned, &mut missing);
    missing
}

pub fn research(state: &mut GameState, id: PlayerId, request: &Research) -> Result<()> {
    let player = player_of(state, id)?;
    // Propagation: the Nekro gain command tokens instead.
    if player.faction == FactionId::Nekro {
        let name = player.name.clone();
        ask(state, vec![NewPrompt::new(id, PromptBody::Redistribute { gained: 3 })]);
        log(state, format!("{name} gains 3 command tokens instead of researching."), LogExtra::player(id));
        return Ok(());
    }
    let Some(tech) = researchable_technologies(state, id).into_iter().find(|t| t.id == request.technology) else {
        return fail("You cannot research that technology.");
    };

    let mut missing = missing_prerequisites(state, id, &tech.id);
    let skips: Vec<String> = request.skips.clone().unwrap_or_default();
    ensure(
        skips.iter().collect::<HashSet<_>>().len() == skips.len(),
        "A planet can only be exhausted once.",
    )?;
    let free = has_tech(state, id, &[PSYCHOARCHAEOLOGY]);
    for name in &skips {
        let planet = state.planets.get(name);
        ensure(planet.is_some_and(|p| p.controller == Some(id)), format!("You do not control {name}."))?;
        let planet = planet.expect("controlled planet");
        ensure(free || !planet.exhausted, format!("{name} is already exhausted."))?;
        // Synergy lets a specialty stand in for the other color of its pair.
        let flexible = synergy_colors(state, id);
        let covers = |color: TechColor| -> Option<TechColor> {
            if missing.contains(&color) {
                Some(color)
            } else if flexible.contains(&color) {
                missing.iter().copied().find(|&m| m != color && flexible.contains(&m))
            } else {
                None
            }
        };
        let specialty = planet_tech_specialties(state, name).into_iter().map(covers).find(|c| c.is_some()).flatten();
        let Some(specialty) = specialty else { return fail(format!("{name} does not help with this technology.")) };
        let index = missing.iter().position(|&m| m == specialty).expect("specialty is missing");
        missing.remove(index);
    }

    // Analytical: the Jol-Nar ignore 1 prerequisite on other technologies.
    if state.players[&id].faction == FactionId::Jolnar && !tech.unit_upgrade && !missing.is_empty() {
        missing.pop();
    }

    if request.inheritance.is_some() && !missing.is_empty() {
        ensure(has_tech(state, id, &["is"]), "You do not own Inheritance Systems.")?;
        ensure(
            !state.players[&id].exhausted_technologies.iter().any(|t| t == "is"),
            "Inheritance Systems is exhausted.",
        )?;
        pay(state, id, request.inheritance.as_ref(), Currency::Resources, 2, None)?;
        state.players.get_mut(&id).expect("player exists").exhausted_technologies.push("is".into());
        missing.clear();
    }

    // Research Team laws attached to the player's planets ignore a prerequisite of their color.
    let GameState { planets, players, .. } = &mut *state;
    let player = players.get_mut(&id).expect("player exists");
    for planet in planets.values() {
        if planet.controller != Some(id) {
            continue;
        }
        for attachment in &planet.attachments {
            let color = research_team(attachment);
            let key = format!("{attachment}@{}", planet.name);
            let Some(color) = color else { continue };
            if !missing.contains(&color) || player.used.as_ref().is_some_and(|u| u.contains(&key)) {
                continue;
            }
            let index = missing.iter().position(|&m| m == color).expect("color is missing");
            missing.remove(index);
            player.used.get_or_insert_with(Vec::new).push(key);
        }
    }

    // The Prophet's Tears ignore 1 prerequisite, or else draw an action card.
    let mut tears = false;
    if request.prophets_tears == Some(true) && !missing.is_empty() {
        let player = &state.players[&id];
        ensure(player.relics.iter().any(|r| r == "prophetstears"), "You do not own The Prophet's Tears.")?;
        ensure(!player.exhausted_relics.iter().any(|r| r == "prophetstears"), "The Prophet's Tears is exhausted.")?;
        state.players.get_mut(&id).expect("player exists").exhausted_relics.push("prophetstears".into());
        missing.pop();
        tears = true;
    }

    if request.use_aida == Some(true) && !missing.is_empty() {
        ensure(has_tech(state, id, &[AIDA]), "You do not own AI Development Algorithm.")?;
        ensure(
            !state.players[&id].exhausted_technologies.iter().any(|t| t == AIDA),
            "AI Development Algorithm is exhausted.",
        )?;
        ensure(tech.unit_upgrade, "AI Development Algorithm only helps with unit upgrades.")?;
        state.players.get_mut(&id).expect("player exists").exhausted_technologies.push(AIDA.into());
        missing.pop();
    }

    ensure(
        missing.is_empty(),
        format!(
            "{} needs {} more {} prerequisite{}.",
            tech.name,
            missing.len(),
            missing.iter().map(|&c| color_name(c)).collect::<Vec<_>>().join(", ").to_lowercase(),
            if missing.len() == 1 { "" } else { "s" }
        ),
    )?;

    if !free {
        for name in &skips {
            state.planets.get_mut(name).expect("controlled planet").exhausted = true;
        }
    }
    let player = state.players.get_mut(&id).expect("player exists");
    player.technologies.push(tech.id.clone());
    let name = player.name.clone();
    log(state, format!("{name} researched {}.", tech.name), LogExtra::player(id));
    let player = &state.players[&id];
    if !tears
        && player.relics.iter().any(|r| r == "prophetstears")
        && !player.exhausted_relics.iter().any(|r| r == "prophetstears")
    {
        state.players.get_mut(&id).expect("player exists").exhausted_relics.push("prophetstears".into());
        draw_action_cards(state, id, 1)?;
    }
    open_window(
        state,
        WindowId::AfterResearch,
        WindowContext { player: Some(id), card: Some(tech.id.clone()), ..Default::default() },
        None,
        None,
    );
    // Anti-Intellectual Revolution
    if state.laws.iter().any(|law| law.id == "revolution" && law.outcome.as_deref() != Some("Against")) {
        lose_cheapest_ship(state, id)?;
    }
    Ok(())
}
