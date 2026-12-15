//! Port of app/game/engine/adjust.ts.
use crate::actions::{Adjustment, Pool};
use crate::data::{agendas_by_id, attachments_by_id, relics_by_id, technologies_by_id, unit_name, ExplorationDeck, PlanetTrait};
use crate::engine::board::{planet_of, planet_of_mut, planet_traits, system_of, system_of_mut};
use crate::engine::control::{check_elimination, check_victory, explore, gain_control, unlock_leaders, ExploreTarget, GainControlOptions};
use crate::engine::helpers::{
    action_card_name, add_units, draw, draw_action_cards, draw_secret_objective, ensure, log, player_name, player_of,
    player_of_mut, remove_units, LogExtra,
};
use crate::engine::tactical::describe_system;
use crate::engine::Result;
use crate::state::{Forces, GameState, Law, PlayerId, Wormhole};

fn signed(amount: i32) -> String {
    if amount >= 0 {
        format!("+{amount}")
    } else {
        format!("{amount}")
    }
}

const WORMHOLES: [(&str, Wormhole); 5] = [
    ("ALPHA", Wormhole::Alpha),
    ("BETA", Wormhole::Beta),
    ("GAMMA", Wormhole::Gamma),
    ("DELTA", Wormhole::Delta),
    ("EPSILON", Wormhole::Epsilon),
];

/// `adjustment.planet ? ... : ...`: an empty planet name counts as none.
fn planet_given(planet: &Option<String>) -> Option<&str> {
    planet.as_deref().filter(|p| !p.is_empty())
}

fn pool_of(pools: &mut crate::state::CommandPools, pool: Pool) -> &mut i32 {
    match pool {
        Pool::Tactic => &mut pools.tactic,
        Pool::Fleet => &mut pools.fleet,
        Pool::Strategy => &mut pools.strategy,
    }
}

fn pool_name(pool: Pool) -> &'static str {
    match pool {
        Pool::Tactic => "tactic",
        Pool::Fleet => "fleet",
        Pool::Strategy => "strategy",
    }
}

fn forces_mut<'a>(state: &'a mut GameState, planet: &Option<String>, system: crate::state::SystemKey) -> Result<&'a mut Forces> {
    Ok(match planet_given(planet) {
        Some(p) => &mut planet_of_mut(state, p)?.units,
        None => &mut system_of_mut(state, system)?.space,
    })
}

/// Applies a change by hand. This is how card text, faction abilities and
/// anything else the engine does not resolve itself reach the board; every
/// change is recorded in the log as a manual one.
pub fn adjust(state: &mut GameState, by: PlayerId, adjustment: &Adjustment) -> Result<()> {
    let note = |state: &mut GameState, text: String| {
        let name = player_name(state, by);
        log(
            state,
            format!("{name} adjusted: {text}"),
            LogExtra { player: Some(by), manual: Some(true), ..Default::default() },
        );
    };

    match adjustment {
        Adjustment::TradeGoods { player, amount } => {
            let p = player_of(state, *player)?;
            ensure(p.trade_goods + amount >= 0, "Trade goods cannot go below 0.")?;
            let p = player_of_mut(state, *player)?;
            p.trade_goods += amount;
            let text = format!("{} {} trade goods.", p.name, signed(*amount));
            note(state, text);
        }
        Adjustment::Commodities { player, amount } => {
            let p = player_of(state, *player)?;
            ensure(p.commodities + amount >= 0, "Commodities cannot go below 0.")?;
            let p = player_of_mut(state, *player)?;
            p.commodities += amount;
            let text = format!("{} {} commodities.", p.name, signed(*amount));
            note(state, text);
        }
        Adjustment::CommandTokens { player, pool, amount } => {
            let p = player_of_mut(state, *player)?;
            let value = pool_of(&mut p.pools, *pool);
            ensure(*value + amount >= 0, "A pool cannot go below 0.")?;
            *value += amount;
            let text = format!("{} {} {} tokens.", p.name, signed(*amount), pool_name(*pool));
            note(state, text);
        }
        Adjustment::VictoryPoints { player, amount } => {
            let p = player_of_mut(state, *player)?;
            p.bonus_victory_points += amount;
            let text = format!("{} {} victory points.", p.name, signed(*amount));
            note(state, text);
            check_victory(state);
        }
        Adjustment::Units { player, system, planet, unit, amount } => {
            let (id, name) = {
                let p = player_of(state, *player)?;
                (p.id, p.name.clone())
            };
            let forces = forces_mut(state, planet, *system)?;
            if *amount > 0 {
                add_units(forces, id, *unit, *amount, 0);
            } else {
                remove_units(forces, id, *unit, -amount, true)?;
            }
            let place = match planet_given(planet) {
                Some(p) => format!("on {p}"),
                None => format!("in {}", describe_system(state, *system)?),
            };
            note(state, format!("{name} {} {} {place}.", signed(*amount), unit_name(*unit)));
            check_elimination(state, id);
        }
        Adjustment::Damage { player, system, planet, unit, damaged } => {
            let forces = forces_mut(state, planet, *system)?;
            let stack = forces.get_mut(player).and_then(|g| g.get_mut(unit));
            let Some(stack) = stack else {
                return ensure(false, "There are no such units there.");
            };
            ensure(*damaged >= 0 && *damaged <= stack.count, "That is more units than are there.")?;
            stack.damaged = *damaged;
            let text = format!("{} has {damaged} damaged {}.", player_name(state, *player), unit_name(*unit));
            note(state, text);
        }
        Adjustment::PlanetControl { planet, player } => {
            let planet_name = planet_of(state, planet)?.name.clone();
            match player {
                None => {
                    let target = planet_of_mut(state, planet)?;
                    let previous = target.controller;
                    target.controller = None;
                    note(state, format!("{planet_name} is uncontrolled."));
                    if let Some(previous) = previous {
                        check_elimination(state, previous);
                    }
                }
                Some(player) => {
                    gain_control(state, *player, planet, GainControlOptions { explore: Some(false), exhaust: None })?;
                    let text = format!("{} controls {}.", player_name(state, *player), planet_of(state, planet)?.name);
                    note(state, text);
                }
            }
        }
        Adjustment::PlanetExhausted { planet, exhausted } => {
            planet_of_mut(state, planet)?.exhausted = *exhausted;
            note(state, format!("{planet} {}.", if *exhausted { "exhausted" } else { "readied" }));
        }
        Adjustment::Attachment { planet, attachment, attached } => {
            planet_of(state, planet)?;
            let Some(data) = attachments_by_id().get(attachment.as_str()) else {
                return ensure(false, "Unknown attachment.");
            };
            let target = planet_of_mut(state, planet)?;
            target.attachments.retain(|a| a != attachment);
            if *attached {
                target.attachments.push(attachment.clone());
            }
            let text = format!(
                "{} {} {}.",
                data.name,
                if *attached { "attached to" } else { "removed from" },
                target.name
            );
            note(state, text);
        }
        Adjustment::SystemToken { player, system, present } => {
            let target = system_of_mut(state, *system)?;
            target.command_tokens.retain(|t| t != player);
            if *present {
                target.command_tokens.push(*player);
            }
            let text = format!(
                "{} command token {} {}.",
                player_name(state, *player),
                if *present { "placed in" } else { "removed from" },
                describe_system(state, *system)?
            );
            note(state, text);
        }
        Adjustment::Frontier { system, present } => {
            system_of_mut(state, *system)?.frontier = *present;
            let text = format!(
                "Frontier token {} {}.",
                if *present { "placed in" } else { "removed from" },
                describe_system(state, *system)?
            );
            note(state, text);
        }
        Adjustment::Wormhole { system, wormhole, present } => {
            system_of(state, *system)?;
            let upper = wormhole.to_uppercase();
            let Some(&(name, kind)) = WORMHOLES.iter().find(|(name, _)| *name == upper) else {
                return ensure(false, "Unknown wormhole type.");
            };
            let target = system_of_mut(state, *system)?;
            target.added_wormholes.retain(|w| *w != kind);
            if *present {
                target.added_wormholes.push(kind);
            }
            let text = format!(
                "{} wormhole {} {}.",
                name.to_lowercase(),
                if *present { "added to" } else { "removed from" },
                describe_system(state, *system)?
            );
            note(state, text);
        }
        Adjustment::Technology { player, technology, owned } => {
            player_of(state, *player)?;
            let Some(tech) = technologies_by_id().get(technology.as_str()) else {
                return ensure(false, "Unknown technology.");
            };
            let p = player_of_mut(state, *player)?;
            p.technologies.retain(|t| *t != tech.id);
            if *owned {
                p.technologies.push(tech.id.clone());
            }
            let text = format!("{} {} {}.", p.name, if *owned { "gained" } else { "lost" }, tech.name);
            note(state, text);
        }
        Adjustment::DrawActionCards { player, count } => {
            ensure(*count > 0, "Draw at least 1 card.")?;
            draw_action_cards(state, *player, *count)?;
        }
        Adjustment::DiscardActionCard { player, card } => {
            let p = player_of_mut(state, *player)?;
            let Some(index) = p.action_cards.iter().position(|c| c == card) else {
                return ensure(false, "That card is not in their hand.");
            };
            p.action_cards.remove(index);
            let name = p.name.clone();
            state.decks.action_cards.discard.push(card.clone());
            note(state, format!("{name} discarded {}.", action_card_name(card)));
        }
        Adjustment::DrawSecret { player } => {
            draw_secret_objective(state, *player)?;
        }
        Adjustment::Relic { player, relic, owned } => {
            player_of(state, *player)?;
            if *owned {
                let relic = match relic {
                    Some(r) => Some(r.clone()),
                    None => {
                        let GameState { rng, decks, .. } = state;
                        draw(rng, &mut decks.relics)
                    }
                };
                let Some(relic) = relic.filter(|r| !r.is_empty()) else {
                    return ensure(false, "The relic deck is empty.");
                };
                state.decks.relics.draw.retain(|r| *r != relic);
                let p = player_of_mut(state, *player)?;
                p.relics.push(relic.clone());
                let name = relics_by_id().get(relic.as_str()).map_or_else(|| relic.clone(), |r| r.name.clone());
                let text = format!("{} gained {name}.", p.name);
                note(state, text);
            } else {
                let Some(relic) = relic.as_ref().filter(|r| !r.is_empty()) else {
                    return ensure(false, "Choose a relic.");
                };
                let p = player_of_mut(state, *player)?;
                p.relics.retain(|r| r != relic);
                let name = relics_by_id().get(relic.as_str()).map_or_else(|| relic.clone(), |r| r.name.clone());
                let text = format!("{} purged {name}.", p.name);
                note(state, text);
            }
        }
        Adjustment::RelicFragment { player, fragment, owned } => {
            let p = player_of_mut(state, *player)?;
            if *owned {
                p.relic_fragments.push(fragment.clone());
            } else {
                let Some(index) = p.relic_fragments.iter().position(|f| f == fragment) else {
                    return ensure(false, "They do not hold that relic fragment.");
                };
                p.relic_fragments.remove(index);
            }
            let text = format!("{} {} a relic fragment.", p.name, if *owned { "gained" } else { "purged" });
            note(state, text);
        }
        Adjustment::Speaker { player } => {
            player_of(state, *player)?;
            state.speaker = *player;
            let text = format!("{} is the speaker.", player_name(state, *player));
            note(state, text);
        }
        Adjustment::Law { agenda, in_play, outcome } => {
            let Some(agenda) = agendas_by_id().get(agenda.as_str()) else {
                return ensure(false, "Unknown agenda.");
            };
            state.laws.retain(|law| law.id != agenda.id);
            if *in_play {
                state.laws.push(Law { id: agenda.id.clone(), outcome: outcome.clone(), owner: None });
            } else {
                state.decks.agendas.discard.push(agenda.id.clone());
            }
            note(state, format!("{} {}.", agenda.name, if *in_play { "is in play" } else { "was discarded" }));
        }
        Adjustment::Custodians { present } => {
            state.custodians = *present;
            note(
                state,
                format!("Custodians token {} Mecatol Rex.", if *present { "returned to" } else { "removed from" }),
            );
        }
        Adjustment::ScorePublic { player, objective, scored } => {
            let Some(target) = state.public_objectives.iter_mut().find(|o| o.id == *objective) else {
                return ensure(false, "Unknown objective.");
            };
            target.scored_by.retain(|id| id != player);
            if *scored {
                target.scored_by.push(*player);
            }
            let text = format!(
                "{} {} a public objective.",
                player_name(state, *player),
                if *scored { "scored" } else { "unscored" }
            );
            note(state, text);
            unlock_leaders(state);
            check_victory(state);
        }
        Adjustment::Explore { player, planet, system, deck } => {
            let given = planet_given(planet);
            let traits: Vec<PlanetTrait> = match given {
                Some(p) => planet_traits(state, p),
                None => Vec::new(),
            };
            let deck_name: Option<String> = match deck {
                Some(d) => Some(d.clone()),
                None => match given {
                    Some(_) => traits.first().map(|t| trait_name(*t).to_string()),
                    None => Some("frontier".to_string()),
                },
            };
            let deck = match deck_name.as_deref() {
                Some("cultural") => ExplorationDeck::Cultural,
                Some("hazardous") => ExplorationDeck::Hazardous,
                Some("industrial") => ExplorationDeck::Industrial,
                Some("frontier") => ExplorationDeck::Frontier,
                _ => return ensure(false, "Choose an exploration deck."),
            };
            explore(state, *player, deck, &ExploreTarget { planet: planet.clone(), system: *system })?;
        }
        Adjustment::Note { text } => {
            let trimmed = text.trim();
            ensure(!trimmed.is_empty(), "Write a note.")?;
            ensure(text.encode_utf16().count() <= 500, "Keep notes under 500 characters.")?;
            let name = player_name(state, by);
            log(
                state,
                format!("{name}: {trimmed}"),
                LogExtra { player: Some(by), manual: Some(true), ..Default::default() },
            );
        }
    }
    Ok(())
}

/// `trait.toLowerCase()`.
fn trait_name(t: PlanetTrait) -> &'static str {
    match t {
        PlanetTrait::Industrial => "industrial",
        PlanetTrait::Hazardous => "hazardous",
        PlanetTrait::Cultural => "cultural",
    }
}
