/**
 * The agent's choices at reaction windows and in the agenda phase: each
 * card, ability and note it could use there, with the targets worth
 * naming, its votes, and the speaker's tie-breaks; and, through
 * combatChoices.ts and upkeepChoices.ts, its combat and upkeep choices.
 * The scripted bot's own choice always comes first, so taking the first
 * option plays its game.
 */
import { PlayerId } from "~/types";
import {
  abilitiesById,
  actionCardsById,
  agendasById,
  explorationsById,
  leadersById,
  promissoryNotesById,
  relicsById,
  strategyCardsById,
  technologiesById,
  UNIT_NAMES,
  unitsById,
  UnitType,
} from "../data";
import { GameAction } from "../actions";
import { EffectTargets, GameState, Prompt, Reaction, WindowContext, WindowId } from "../types";
import { agendaOutcomes, playerByName, tallyVotes } from "../engine/agenda";
import { controlledPlanets, planetInfluence, planetResources } from "../engine/board";
import { victoryPoints } from "../engine/control";
import { hasTech, openPrompts, totalUnits } from "../engine/helpers";
import { hasCommander } from "../engine/leaders";
import { applyAction } from "../engine/index";
import { componentActions, effectFor, reactionAction, reactionName } from "../engine/reactions";
import { researchableTechnologies } from "../engine/technology";
import { playerLabel, systemLabel } from "./describe";
import { componentPlays } from "./reactions";
import { reservationFor } from "./payment";
import { choiceStep, combatMoment, describeCombatChoice, withCombatChoices } from "./combatChoices";
import { describeUpkeepChoice, upkeepMoment, withUpkeepChoices } from "./upkeepChoices";

export { choiceStep, withStepChoices } from "./combatChoices";

/** Prompts the agent answers when they hold more than one real choice. */
export const CHOICE_PROMPTS: ReadonlySet<Prompt["kind"]> = new Set<Prompt["kind"]>([
  "window",
  "vote",
  "breakTie",
  "research",
  "assignHits",
  "spaceCannon",
  "redistribute",
  "discardActionCards",
  "returnSecret",
  "politicsAgenda",
]);

type Window = Extract<Prompt, { kind: "window" }>;

/** Target sets tried per card or ability, and how many of them are kept. */
const MAX_TRIES = 30;
const MAX_PER_REACTION = 4;
/** Outcomes offered for a vote or a rider; the rest are left out. */
const MAX_OUTCOMES = 5;

const UNIT_TYPES = Object.keys(UNIT_NAMES) as UnitType[];

/**
 * The prompt's moves for the agent: the bot's choice, then its other
 * candidates, then everything else the agent could do. Only the bot's
 * candidates may be illegal; the menu drops those.
 */
export function withPromptChoices(
  state: GameState,
  prompt: Prompt,
  botActions: GameAction[],
): GameAction[] {
  const top = botActions.find((a) => applyAction(state, prompt.player, a).ok);
  if (!top) return botActions;
  const rest = botActions.filter((a) => a !== top);
  switch (prompt.kind) {
    case "window":
      return [top, ...rest, ...windowChoices(state, prompt)];
    case "vote":
      return [top, ...rest, ...voteChoices(state, prompt.player)];
    case "breakTie": {
      const outcomes = rankedOutcomes(state, prompt.player, prompt.outcomes);
      return [top, ...outcomes.map((outcome): GameAction => ({ type: "BREAK_TIE", outcome }))];
    }
    case "assignHits":
    case "spaceCannon":
      return withCombatChoices(state, prompt, top);
    case "redistribute":
    case "discardActionCards":
    case "politicsAgenda":
      return withUpkeepChoices(state, prompt, top);
    default:
      return [top, ...rest];
  }
}

// --- Reactions ------------------------------------------------------------------

/**
 * Whether a play works out if nobody cancels it: it is accepted, and so is
 * every other player passing on cancelling it.
 */
function settles(state: GameState, id: PlayerId, action: GameAction) {
  try {
    let result = applyAction(state, id, action);
    for (let i = 0; i < 12 && result.ok; i++) {
      const [cancel] = openPrompts(result.state).filter(
        (p) => p.kind === "window" && p.window === "actionCardPlayed",
      );
      if (!cancel) return true;
      result = applyAction(result.state, cancel.player, { type: "PASS_WINDOW", promptId: cancel.id });
    }
    return false;
  } catch {
    return false;
  }
}

const unique = <T>(values: (T | undefined)[]) =>
  [...new Set(values.filter((v): v is T => v !== undefined))];

/** Values worth trying for one kind of target, or undefined if it cannot be guessed. */
function targetValues(
  state: GameState,
  id: PlayerId,
  context: WindowContext,
  reaction: Reaction,
  kind: keyof EffectTargets,
): EffectTargets[] | undefined {
  const player = state.players[id];
  switch (kind) {
    case "player": {
      const others = state.seating
        .filter((p) => p !== id && !state.players[p].eliminated)
        .sort((a, b) => victoryPoints(state, b) - victoryPoints(state, a));
      return [...others, id].map((p) => ({ player: p }));
    }
    case "outcome":
      if (!state.agenda?.card) return undefined;
      return rankedOutcomes(state, id, agendaOutcomes(state, state.agenda.card))
        .slice(0, MAX_OUTCOMES)
        .map((outcome) => ({ outcome }));
    case "planet": {
      const own = [...controlledPlanets(state, id)]
        .sort((a, b) => planetValue(state, b.name) - planetValue(state, a.name))
        .map((p) => p.name);
      const here = context.system !== undefined ? state.systems[context.system]?.planets ?? [] : [];
      return unique([context.planet, ...here, ...own]).slice(0, 5).map((planet) => ({ planet }));
    }
    case "system": {
      const ships = Object.values(state.systems)
        .filter((s) => totalUnits(s.space[id]) > 0)
        .map((s) => s.key);
      return unique([context.system, state.tactical?.system, player.home, ...ships])
        .slice(0, 5)
        .map((system) => ({ system }));
    }
    case "amount":
      return unique([1, 2, 3, player.tradeGoods])
        .filter((n) => n > 0)
        .map((amount) => ({ amount }));
    case "technology": {
      if (context.player === undefined) return undefined;
      const owned = new Set(player.technologies);
      return state.players[context.player].technologies
        .filter((t) => !owned.has(t))
        .slice(0, 4)
        .map((technology) => ({ technology }));
    }
    case "unit":
      return UNIT_TYPES.map((unit) => ({ unit }));
    case "choice": {
      const choices: Record<string, string[]> = {
        pillage: ["tradeGood", "commodity"],
        iff: ["alpha", "beta"],
      };
      return choices[reaction.id]?.map((choice) => ({ choice }));
    }
    default:
      return undefined;
  }
}

/**
 * Each usable card, ability and note in a window with target sets the
 * engine accepts. Ones whose choices cannot be guessed (payments, units to
 * move or build) are left to the bot's own plays.
 */
function windowChoices(state: GameState, prompt: Window): GameAction[] {
  const id = prompt.player;
  const actions: GameAction[] = [];
  for (const reaction of prompt.options) {
    const name = reactionName(reaction);
    // A rider's reward goes where the engine would put it; only the prediction matters.
    const kinds = name.endsWith(" Rider") ? ["outcome" as const] : effectFor(reaction)?.targets ?? [];
    const values = kinds.map((kind) => targetValues(state, id, prompt.context, reaction, kind));
    if (values.some((v) => v === undefined || v.length === 0)) continue;
    let combos: EffectTargets[] = [{}];
    for (const options of values as EffectTargets[][]) {
      combos = combos.flatMap((combo) => options.map((option) => ({ ...combo, ...option })));
    }
    let kept = 0;
    for (const targets of combos.slice(0, MAX_TRIES)) {
      if (kept >= MAX_PER_REACTION) break;
      const action = reactionAction(reaction, targets, prompt.id);
      if (!settles(state, id, action)) continue;
      actions.push(action);
      kept++;
    }
  }
  return actions;
}

// --- Component actions ----------------------------------------------------------

/** Target sets tried per component action: more than in a window, with no context to narrow them. */
const MAX_COMPONENT_TRIES = 40;
/** Plays offered on one menu of component actions. */
export const MAX_COMPONENTS = 12;

/**
 * Choices the menu cannot enumerate, in words: a card needing one is
 * offered with the planner's choice.
 */
const PLANNER_CHOICES: Partial<Record<keyof EffectTargets, string>> = {
  payment: "the payment",
  planets: "the planets exhausted",
  units: "the units",
  production: "what to build",
  pools: "the command pools",
  fragments: "the relic fragments",
  cards: "the cards",
  transfers: "the units moved",
  systems: "the systems",
  choice: "the option",
};

/** Planets a component action could name: the player's best, then other players' best. */
function anyPlanets(state: GameState, id: PlayerId) {
  const byValue = (a: string, b: string) => planetValue(state, b) - planetValue(state, a) || a.localeCompare(b);
  const named = Object.values(state.planets).filter((p) => p.controller !== undefined);
  const own = named.filter((p) => p.controller === id).map((p) => p.name).sort(byValue);
  const theirs = named.filter((p) => p.controller !== id).map((p) => p.name).sort(byValue);
  return [...own.slice(0, 3), ...theirs.slice(0, 5)];
}

/**
 * Values worth trying for one kind of target of a component action, where
 * no window says what is going on: the player's own things and other
 * players' alike, since an action card may aim at either.
 */
function componentTargetValues(
  state: GameState,
  id: PlayerId,
  reaction: Reaction,
  kind: keyof EffectTargets,
): EffectTargets[] | undefined {
  const player = state.players[id];
  const systems = Object.values(state.systems).filter((s) => s.onBoard);
  switch (kind) {
    case "planet":
      return anyPlanets(state, id).map((planet) => ({ planet }));
    case "system":
      return unique([
        ...systems.filter((s) => totalUnits(s.space[id]) > 0).map((s) => s.key),
        ...systems.filter((s) => s.commandTokens.includes(id)).map((s) => s.key),
        player.home,
        ...systems
          .filter((s) => Object.keys(s.space).some((p) => Number(p) !== id && totalUnits(s.space[Number(p)]) > 0))
          .map((s) => s.key),
      ])
        .slice(0, 8)
        .map((system) => ({ system }));
    case "technology": {
      const theirs = state.seating.flatMap((p) => (p === id ? [] : state.players[p].technologies));
      const open = researchableTechnologies(state, id).map((t) => t.id);
      return unique([...theirs.filter((t) => open.includes(t)), ...open])
        .slice(0, 8)
        .map((technology) => ({ technology }));
    }
    case "card":
      // Laws to repeal, strategy cards, action cards to discard, technologies to give up.
      return unique([
        ...state.laws.map((l) => l.id),
        ...player.strategyCards.map((c) => c.id),
        ...player.actionCards,
        ...player.technologies,
      ])
        .slice(0, 10)
        .map((card) => ({ card }));
    default:
      return targetValues(state, id, {}, reaction, kind);
  }
}

const sameAction = (a: GameAction, b: GameAction) => JSON.stringify(a) === JSON.stringify(b);

/** The planner's targets for a component action, if it has any. */
function plannerTargets(state: GameState, id: PlayerId, reaction: Reaction) {
  try {
    return effectFor(reaction)?.bot?.(state, id, {});
  } catch {
    return undefined;
  }
}

/**
 * Every component action the player can use on its turn now (action
 * cards, faction abilities, technologies, promissory notes, leaders and
 * relics marked ACTION), each with the target sets the engine accepts:
 * the planner's plays first, then every target it can name. Ones whose
 * choices cannot be enumerated (payments, units) are offered as the
 * planner would play them. One play of each card comes before a second of
 * any, so a long list still shows every card.
 */
export function componentChoices(state: GameState, id: PlayerId): GameAction[] {
  const planned = componentPlays(state, id);
  const perReaction: GameAction[][] = [];
  for (const reaction of componentActions(state, id)) {
    const plays: GameAction[] = [];
    const keep = (action: GameAction) => {
      if (plays.length >= MAX_PER_REACTION || plays.some((p) => sameAction(p, action))) return;
      if (settles(state, id, action)) plays.push(action);
    };
    const own = (action: GameAction) => {
      const play = playOf(action);
      return !!play && sameAction(action, reactionAction(reaction, play.targets));
    };
    for (const action of planned.filter(own)) keep(action);
    const suggested = plannerTargets(state, id, reaction);
    if (suggested) keep(reactionAction(reaction, suggested));
    const kinds = effectFor(reaction)?.targets ?? [];
    const values = kinds.map((kind) => componentTargetValues(state, id, reaction, kind));
    if (values.every((v) => v !== undefined && v.length > 0)) {
      // Best values of every kind first, so the plays kept differ in more than their last choice.
      let combos: { targets: EffectTargets; rank: number }[] = [{ targets: {}, rank: 0 }];
      for (const options of values as EffectTargets[][]) {
        combos = combos.flatMap((combo) =>
          options.map((option, i) => ({ targets: { ...combo.targets, ...option }, rank: combo.rank + i })),
        );
      }
      combos.sort((a, b) => a.rank - b.rank);
      for (const { targets } of combos.slice(0, MAX_COMPONENT_TRIES)) {
        if (plays.length >= MAX_PER_REACTION) break;
        keep(reactionAction(reaction, targets));
      }
    }
    perReaction.push(plays);
  }
  const ordered: GameAction[] = [];
  for (let round = 0; round < MAX_PER_REACTION; round++) {
    for (const plays of perReaction) if (plays[round]) ordered.push(plays[round]);
  }
  return ordered.slice(0, MAX_COMPONENTS);
}

/** The card, ability or note an action plays, and its targets, if it plays one. */
function playOf(action: GameAction): { reaction: Reaction; targets?: EffectTargets } | undefined {
  switch (action.type) {
    case "PLAY_ACTION_CARD":
      return { reaction: { kind: "actionCard", id: action.card }, targets: action.targets };
    case "USE_ABILITY":
      return {
        reaction: action.source ? { kind: action.source, id: action.ability } : { kind: "ability", id: action.ability },
        targets: action.targets,
      };
    case "PLAY_PROMISSORY_NOTE":
      return { reaction: { kind: "promissoryNote", id: action.note, owner: action.owner }, targets: action.targets };
    default:
      return undefined;
  }
}

const reactionOf = (action: GameAction) => playOf(action)?.reaction;

/**
 * Menu text for a component action on the player's own turn, or undefined
 * for any other move: what it is, its targets and its text, and which
 * choices the planner made for it.
 */
export function describeComponent(state: GameState, seat: PlayerId, action: GameAction): string | undefined {
  if (openPrompts(state).length > 0 || state.activePlayer !== seat) return undefined;
  const play = playOf(action);
  if (!play) return undefined;
  const { reaction, targets } = play;
  const planner = (effectFor(reaction)?.targets ?? [])
    .map((kind) => PLANNER_CHOICES[kind])
    .filter((words): words is string => !!words);
  return (
    `Play ${reactionName(reaction)} (${reactionKind(reaction)}) as your action${targetsText(state, targets)}: ` +
    reactionText(state, reaction) +
    (planner.length ? ` (The planner chooses ${planner.join(" and ")}, as it would play it.)` : "")
  );
}

/** The one main-menu option that stands for several component actions. */
export function componentChoice(plays: GameAction[]) {
  const names = unique(
    plays.map((a) => {
      const reaction = reactionOf(a);
      return reaction && `${reactionName(reaction)} (${reactionKind(reaction)})`;
    }),
  );
  return (
    `Use a card or ability as your action (a component action); you then choose which, from ${plays.length} ` +
    `plays of: ${names.join(", ")}`
  );
}

// --- Agenda -----------------------------------------------------------------------

const planetValue = (state: GameState, name: string) =>
  planetResources(state, name) + planetInfluence(state, name);

/**
 * Outcomes in the order worth offering them to a player: for and against,
 * the player, then the others; their own planets, then the most valuable.
 */
function rankedOutcomes(state: GameState, id: PlayerId, outcomes: string[]) {
  const rank = (outcome: string) => {
    const player = playerByName(state, outcome);
    if (player !== undefined) return player === id ? -100 : -victoryPoints(state, player);
    const planet = state.planets[outcome];
    if (planet) return (planet.controller === id ? -100 : 0) - planetValue(state, outcome);
    return 0;
  };
  return outcomes
    .map((outcome, i) => ({ outcome, i, rank: rank(outcome) }))
    .sort((a, b) => a.rank - b.rank || a.i - b.i)
    .map((o) => o.outcome);
}

const representativeGovernment = (state: GameState) =>
  state.laws.some((l) => l.id === "representative_government" && l.outcome !== "Against");

/** Ready planets that give votes, the cheapest to lose first. */
function votingPlanets(state: GameState, id: PlayerId) {
  return controlledPlanets(state, id)
    .filter((p) => !p.exhausted && planetInfluence(state, p.name) > 0)
    .map((p) => p.name)
    .sort(
      (a, b) =>
        planetValue(state, a) - planetValue(state, b) ||
        planetInfluence(state, b) - planetInfluence(state, a) ||
        a.localeCompare(b),
    );
}

/** The fewest planets, taken in this order, worth `needed` votes (all of them if they fall short). */
function fewestPlanets(state: GameState, planets: string[], needed: number) {
  const chosen: string[] = [];
  let votes = 0;
  for (const planet of planets) {
    if (votes >= needed) break;
    chosen.push(planet);
    votes += planetInfluence(state, planet);
  }
  return chosen;
}

type CastVotes = Extract<GameAction, { type: "CAST_VOTES" }>;

/**
 * Votes for each outcome. First the fewest planets that would put it ahead
 * of the votes cast so far, cheapest planets first, and every ready planet.
 * Then other planets to exhaust for the same lead, since exhausted planets
 * pay for nothing in the next round: those with the fewest resources
 * first; keeping ready the planets held for the objective the player is
 * working on; all but those; and the votes the engine counts itself from
 * the player's technology and commander (Predictive Intelligence, trade
 * goods for votes). The menu drops repeats and keeps the first twelve, so
 * agendas with many outcomes show fewer of the later options.
 */
function voteChoices(state: GameState, id: PlayerId): GameAction[] {
  const card = state.agenda?.card;
  if (!card) return [];
  const outcomes = rankedOutcomes(state, id, agendaOutcomes(state, card)).slice(0, MAX_OUTCOMES);
  if (representativeGovernment(state)) {
    return outcomes.map((outcome): GameAction => ({ type: "CAST_VOTES", outcome, planets: [] }));
  }
  const player = state.players[id];
  const planets = votingPlanets(state, id);
  const predictive = hasTech(state, id, "pi") && !player.exhaustedTechnologies.includes("pi");
  const goods = hasCommander(state, id, "hacancommander") ? player.tradeGoods : 0;
  if (planets.length === 0 && !predictive && goods === 0) return [];
  const totals = tallyVotes(state);
  const needed = (outcome: string) => {
    const rival = Math.max(0, ...[...totals].filter(([o]) => o !== outcome).map(([, v]) => v));
    return Math.max(1, rival + 1 - (totals.get(outcome) ?? 0));
  };
  const reserved = new Set(reservationFor(state, id).planets);
  const unreserved = planets.filter((p) => !reserved.has(p));
  const byResources = [...planets].sort(
    (a, b) =>
      planetResources(state, a) - planetResources(state, b) ||
      planetInfluence(state, b) - planetInfluence(state, a) ||
      a.localeCompare(b),
  );
  // Planets in one order, so the same set is the same option.
  const vote = (outcome: string, chosen: string[], extra: Partial<CastVotes> = {}): GameAction[] =>
    chosen.length > 0 || extra.predictive || extra.tradeGoods
      ? [{ type: "CAST_VOTES", outcome, planets: planets.filter((p) => chosen.includes(p)), ...extra }]
      : [];
  const actions: GameAction[] = [];
  for (const outcome of outcomes) {
    const fewest = fewestPlanets(state, planets, needed(outcome));
    actions.push(...vote(outcome, fewest));
    if (fewest.length < planets.length) actions.push(...vote(outcome, [...planets]));
  }
  for (const outcome of outcomes) {
    const need = needed(outcome);
    actions.push(
      ...vote(outcome, fewestPlanets(state, byResources, need)),
      ...vote(outcome, fewestPlanets(state, unreserved, need)),
      ...(reserved.size > 0 ? vote(outcome, unreserved) : []),
      ...(predictive ? vote(outcome, fewestPlanets(state, planets, need - 3), { predictive: true }) : []),
      ...(goods > 0 ? vote(outcome, [], { tradeGoods: Math.min(goods, Math.ceil(need / 2)) }) : []),
    );
  }
  return actions;
}

/**
 * What an outcome of a For/Against agenda does, from its card. An elected
 * outcome does the same whoever is elected, so the agenda says it once.
 */
function outcomeEffect(card: string, outcome: string) {
  const agenda = agendasById[card];
  if (agenda?.target !== "forAgainst") return "";
  return (outcome === "Against" ? agenda.text2 : agenda.text1).replace(/^(For|Against):\s*/, "");
}

/** An outcome by name, with whose it is when it is a player or a planet. */
function outcomeLabel(state: GameState, outcome: string) {
  const player = playerByName(state, outcome);
  if (player !== undefined) return `${outcome} (${playerLabel(state, player)})`;
  const planet = state.planets[outcome];
  if (planet) {
    const owner = planet.controller !== undefined ? `P${planet.controller}'s` : "nobody's";
    return `${outcome} (${owner}, ${planetResources(state, outcome)}/${planetInfluence(state, outcome)})`;
  }
  return outcome;
}

// --- Menu text ---------------------------------------------------------------------

/** What a card, ability or note says, on one line. */
const reactionText = (state: GameState, reaction: Reaction) =>
  cardText(state, reaction).replace(/\s*\n\s*/g, " ");

function cardText(state: GameState, reaction: Reaction) {
  switch (reaction.kind) {
    case "actionCard":
      return actionCardsById[reaction.id]?.text ?? "";
    case "promissoryNote":
      return (promissoryNotesById[reaction.id]?.text ?? "").replace(/<color>/g, `P${reaction.owner}`);
    case "ability":
      return (
        abilitiesById[reaction.id]?.text ??
        technologiesById[reaction.id]?.text ??
        unitsById[reaction.id]?.ability ??
        agendasById[reaction.id]?.text1 ??
        ""
      );
    case "leader":
      return leadersById[reaction.id]?.text ?? "";
    case "relic":
      return relicsById[reaction.id]?.text ?? "";
    case "exploration":
      return explorationsById[reaction.id]?.text ?? "";
    case "planet":
      // The data holds no text for legendary planet abilities.
      return "";
  }
}

function reactionKind(reaction: Reaction) {
  switch (reaction.kind) {
    case "actionCard":
      return "action card";
    case "promissoryNote":
      return `P${reaction.owner}'s promissory note`;
    case "ability":
      return abilitiesById[reaction.id]
        ? "faction ability"
        : technologiesById[reaction.id]
          ? "technology"
          : unitsById[reaction.id]
            ? "unit ability"
            : "law";
    case "leader":
      return leadersById[reaction.id]?.type ?? "leader";
    case "relic":
      return "relic";
    case "exploration":
      return "exploration card";
    case "planet":
      return "legendary planet ability";
  }
}

function targetsText(state: GameState, targets: EffectTargets | undefined) {
  if (!targets) return "";
  const parts = [
    targets.player !== undefined ? `targeting ${playerLabel(state, targets.player)}` : "",
    targets.outcome ? `predicting ${outcomeLabel(state, targets.outcome)}` : "",
    targets.planet ? `on ${targets.planet}` : "",
    targets.planets?.length ? `with ${targets.planets.join(", ")}` : "",
    targets.system !== undefined ? `in ${systemLabel(state, targets.system)}` : "",
    targets.technology ? `taking ${technologiesById[targets.technology]?.name ?? targets.technology}` : "",
    targets.unit ? `choosing a ${UNIT_NAMES[targets.unit] ?? targets.unit}` : "",
    targets.amount !== undefined ? `amount ${targets.amount}` : "",
    targets.choice ? `choosing ${targets.choice}` : "",
    targets.card ? `naming ${cardLabel(targets.card)}` : "",
  ].filter(Boolean);
  return parts.length > 0 ? ` ${parts.join(", ")}` : "";
}

const readyValue = (state: GameState, id: PlayerId, without: string[]) => {
  const ready = controlledPlanets(state, id).filter((p) => !p.exhausted && !without.includes(p.name));
  return {
    resources: ready.reduce((sum, p) => sum + planetResources(state, p.name), 0),
    influence: ready.reduce((sum, p) => sum + planetInfluence(state, p.name), 0),
  };
};

/**
 * Votes a vote would cast, as the engine counts them (abilities such as
 * Zeal add to the planets' influence), or the influence if it cannot say.
 */
function votesCast(state: GameState, seat: PlayerId, action: GameAction & { type: "CAST_VOTES" }) {
  const influence = action.planets.reduce((sum, p) => sum + planetInfluence(state, p), 0);
  try {
    const result = applyAction(state, seat, action);
    if (!result.ok) return influence;
    return result.state.agenda?.votes.find((v) => v.player === seat)?.votes ?? influence;
  } catch {
    return influence;
  }
}

/** Menu text for the moves this module offers, or undefined for any other move. */
export function describeChoice(
  state: GameState,
  seat: PlayerId,
  action: GameAction,
): string | undefined {
  const [prompt] = openPrompts(state);
  if (!prompt) return choiceStep(state, seat) ? describeCombatChoice(state, seat, action) : undefined;
  if (prompt.player !== seat || !CHOICE_PROMPTS.has(prompt.kind)) return undefined;
  const own = describeCombatChoice(state, seat, action) ?? describeUpkeepChoice(state, seat, action);
  if (own) return own;
  const play = (reaction: Reaction, targets?: EffectTargets) =>
    `Play ${reactionName(reaction)} (${reactionKind(reaction)})${targetsText(state, targets)}: ` +
    reactionText(state, reaction);
  switch (action.type) {
    case "PLAY_ACTION_CARD":
      return play({ kind: "actionCard", id: action.card }, action.targets);
    case "USE_ABILITY":
      return play({ kind: "ability", id: action.ability }, action.targets);
    case "PLAY_PROMISSORY_NOTE":
      return play({ kind: "promissoryNote", id: action.note, owner: action.owner }, action.targets);
    case "PASS_WINDOW":
      return "Pass: use nothing now";
    case "CAST_VOTES": {
      const card = state.agenda?.card;
      if (action.outcome === undefined || !card) return "Abstain: cast no votes and keep your planets ready";
      const effect = outcomeEffect(card, action.outcome);
      const outcome = `${outcomeLabel(state, action.outcome)}${effect ? `. Outcome: ${effect}` : ""}`;
      if (action.planets.length === 0 && !action.predictive && !action.tradeGoods) {
        return `Vote with your 1 vote (Representative Government) for ${outcome}`;
      }
      const left = readyValue(state, seat, action.planets);
      const parts = [
        action.planets.length
          ? `exhausting ${action.planets
              .map((p) => `${p} ${planetResources(state, p)}/${planetInfluence(state, p)}`)
              .join(", ")} (they stay exhausted through the next round; ` +
            `${left.resources} resources and ${left.influence} influence stay ready)`
          : "exhausting no planets",
        action.predictive ? "exhausting Predictive Intelligence for 3 more votes" : "",
        action.tradeGoods ? `spending ${action.tradeGoods} trade goods for 2 votes each` : "",
      ].filter(Boolean);
      const votes = votesCast(state, seat, action);
      return `Vote with ${votes} vote${votes === 1 ? "" : "s"}, ${parts.join(", ")}, for ${outcome}`;
    }
    case "BREAK_TIE": {
      const card = state.agenda?.card;
      const effect = card ? outcomeEffect(card, action.outcome) : "";
      return `Choose ${outcomeLabel(state, action.outcome)} as the outcome${effect ? `: ${effect}` : ""}`;
    }
    case "RESEARCH":
      return action.research.length === 0
        ? "Research nothing"
        : `Research ${action.research
            .map((r) => technologiesById[r.technology]?.name ?? r.technology)
            .join(" and ")} for free`;
    default:
      return undefined;
  }
}

// --- The moment -------------------------------------------------------------------

const WINDOW_TEXT: Record<WindowId, string> = {
  actionCardPlayed: "an action card was just played and may be cancelled",
  turnStart: "the start of a turn",
  afterActivate: "a system was just activated",
  afterMove: "ships just moved",
  beforeSpaceCannonHits: "space cannon hits are about to be assigned",
  combatStart: "a combat is starting",
  roundStart: "a combat round is starting",
  afterRolls: "combat dice were just rolled",
  beforeCombatHits: "combat hits are about to be assigned",
  afterSustain: "a ship just used Sustain Damage",
  afterShipDestroyed: "a ship was just destroyed",
  afterUnitDestroyed: "a unit was just destroyed",
  roundEnd: "a combat round just ended",
  afterRetreat: "a retreat was just announced",
  afterCombat: "a combat just ended",
  invasionStart: "an invasion is starting",
  afterCommit: "ground forces were just committed",
  groundCombatStart: "a ground combat is starting",
  afterGainControl: "a planet just changed hands",
  afterProduce: "units were just produced",
  afterPlaceDock: "a space dock was just placed",
  afterTacticalAction: "a tactical action just ended",
  afterAction: "an action just ended",
  afterGainTradeGoods: "a player just gained trade goods",
  afterReplenish: "a player just replenished commodities",
  afterStrategicAction: "a strategic action just ended",
  afterResearch: "a technology was just researched",
  turnEnd: "a turn is ending",
  afterExplore: "a planet was just explored",
  beforeAfb: "anti-fighter barrage is about to be fired",
  announceRetreats: "retreats are about to be announced",
  beforeStrategicAction: "a strategy card is about to be played",
  productionStart: "units are about to be produced",
  beforeHits: "hits are about to be produced",
  unitDestroyedInCombat: "a unit was just destroyed in combat",
  afterAgentExhausted: "an agent was just exhausted",
  afterActionCardDiscarded: "an action card was just discarded",
  beforeMove: "ships are about to move",
  afterSustainAny: "a unit just used Sustain Damage",
  combatEnd: "a combat is ending",
  afterPillage: "Pillage was just used",
  strategyStart: "the strategy phase is starting",
  afterPickStrategyCard: "a strategy card was just picked",
  strategyEnd: "the strategy phase is ending",
  statusStart: "the status phase is starting",
  returnStrategyCards: "strategy cards are about to be returned",
  gainStatusTokens: "command tokens are about to be gained in the status phase",
  statusEnd: "the status phase is ending",
  agendaStart: "the agenda phase is starting",
  agendaRevealed: "an agenda was just revealed",
  afterAgendaRevealed: "an agenda was revealed and voting has not started",
  afterSpeakerVotes: "the speaker has voted, before votes are counted",
  afterVote: "you just voted",
  beforeVote: "you are about to vote",
  whenElected: "you were just elected",
  whenOutcomeResolved: "an agenda outcome is being resolved",
  afterOutcomeResolved: "an agenda outcome was just resolved",
  publicObjectiveRevealed: "a public objective was just revealed",
};

/** A card or other thing a window names, by its name. */
const cardLabel = (card: string) =>
  actionCardsById[card]?.name ??
  agendasById[card]?.name ??
  strategyCardsById[card]?.name ??
  technologiesById[card]?.name ??
  card;

function windowLines(state: GameState, prompt: Window): string[] {
  const context = prompt.context;
  const parts = [
    context.player !== undefined ? `player ${playerLabel(state, context.player)}` : "",
    context.system !== undefined ? `system ${systemLabel(state, context.system)}` : "",
    context.planet ? `planet ${context.planet}` : "",
    context.card ? `card ${cardLabel(context.card)}` : "",
  ].filter(Boolean);
  const lines = [
    `Reaction window: ${WINDOW_TEXT[prompt.window]}${parts.length ? ` (${parts.join(", ")})` : ""}.`,
  ];
  if (prompt.window === "actionCardPlayed" && context.card && context.player !== undefined) {
    lines.push(`${playerLabel(state, context.player)} played ${cardLabel(context.card)}: ${actionCardsById[context.card]?.text ?? ""}`);
  }
  lines.push(
    "You can use these now (each is on your menu where the engine can carry it out):",
    ...prompt.options.map(
      (r) => `- ${reactionName(r)} (${reactionKind(r)}): ${reactionText(state, r)}`,
    ),
  );
  return lines;
}

function agendaLines(state: GameState, seat: PlayerId): string[] {
  const agenda = state.agenda;
  const card = agenda?.card ? agendasById[agenda.card] : undefined;
  if (!agenda || !card) return [];
  const lines = [
    `Agenda ${agenda.number} of 2: ${card.name} (${card.type}). ${card.targetText}.`,
  ];
  if (card.target === "forAgainst") {
    lines.push(`- ${card.text1}`, `- ${card.text2}`);
  } else {
    lines.push(`- Outcome: ${card.text1}`);
  }
  const votes = agenda.votes.map((v) => `P${v.player} ${v.votes} for ${v.outcome}`);
  const abstained = agenda.voted.filter((p) => !agenda.votes.some((v) => v.player === p));
  lines.push(
    `Votes so far: ${votes.join("; ") || "none"}${abstained.length ? `. Abstained: ${abstained.map((p) => `P${p}`).join(", ")}` : ""}.`,
  );
  for (const p of agenda.predictions ?? []) {
    lines.push(`P${p.player} predicted ${p.outcome} with ${p.card}.`);
  }
  const ready = votingPlanets(state, seat).reduce((sum, p) => sum + planetInfluence(state, p), 0);
  lines.push(
    `The outcome with the most votes wins; on a tie, or if nobody votes, the speaker (P${state.speaker}) chooses. ` +
      `You have ${ready} votes in ready planets' influence. Planets exhausted to vote stay exhausted until the next ` +
      "status phase, so they pay for nothing next round (builds, technology, command tokens or spend objectives).",
  );
  return lines;
}

/**
 * What the agent is deciding at a window, a vote, a tie-break, a combat
 * or upkeep choice: the moment, the agenda, and the cards it holds. Empty
 * for any other decision.
 */
export function describeMoment(state: GameState, seat: PlayerId): string {
  const [prompt] = openPrompts(state);
  if (!prompt) {
    if (!choiceStep(state, seat)) return "";
    return ["## This decision", ...combatMoment(state, seat)].join("\n");
  }
  if (prompt.player !== seat || !CHOICE_PROMPTS.has(prompt.kind)) return "";
  const lines = ["## This decision", ...combatMoment(state, seat), ...upkeepMoment(state, seat)];
  if (prompt.kind === "window") lines.push(...windowLines(state, prompt));
  if (prompt.kind === "vote") lines.push("Cast your votes on the agenda, or abstain.");
  if (prompt.kind === "breakTie") lines.push("As speaker, choose the outcome: the vote was tied, or nobody voted.");
  if (prompt.kind === "research") lines.push(`Research up to ${prompt.count} technology for free.`);
  if (state.phase === "agenda") lines.push(...agendaLines(state, seat));
  const hand = state.players[seat].actionCards;
  lines.push(
    `Your action cards: ${hand.map((c) => `${actionCardsById[c]?.name ?? c} (${actionCardsById[c]?.text ?? ""})`).join("; ") || "none"}.`,
  );
  return lines.join("\n");
}
