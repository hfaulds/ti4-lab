/**
 * The agent's upkeep choices: where its new command tokens go, which
 * action cards it discards at the hand limit, which secret objective it
 * gives back over the limit, and, after playing Politics, which agenda
 * goes on top. The scripted bot's own choice always comes first.
 */
import { PlayerId } from "~/types";
import { actionCardsById, agendasById } from "../data";
import { GameAction } from "../actions";
import { CommandPools, GameState, Prompt } from "../types";
import { nonFighterShips } from "../engine/board";
import {
  COMMAND_TOKEN_LIMIT,
  handLimit,
  openPrompts,
  secretObjectiveLimit,
  tokensOnBoard,
  totalTokens,
} from "../engine/helpers";
import { fleetPoolLimit } from "../engine/strategic";

/** Token splits and discards offered beyond the bot's own. */
const MAX_SPLITS = 8;
const MAX_DISCARDS = 11;

// --- Command tokens -------------------------------------------------------------

/** Tokens the player actually receives: the gain, up to the 16-token limit. */
const received = (state: GameState, id: PlayerId, gained: number) =>
  Math.max(0, Math.min(gained, COMMAND_TOKEN_LIMIT - totalTokens(state.players[id]) - tokensOnBoard(state, id)));

/**
 * The new tokens split every way between the pools, the existing tokens
 * left where they are (any over the fleet limit go to tactics, as the bot
 * moves them): balanced splits first, then the lopsided ones.
 */
function poolChoices(state: GameState, id: PlayerId, gained: number): GameAction[] {
  const limit = fleetPoolLimit(state);
  const base = { ...state.players[id].pools };
  if (base.fleet > limit) {
    base.tactic += base.fleet - limit;
    base.fleet = limit;
  }
  const count = received(state, id, gained);
  const splits: CommandPools[] = [];
  for (let tactic = count; tactic >= 0; tactic--) {
    for (let fleet = count - tactic; fleet >= 0; fleet--) {
      if (base.fleet + fleet > limit) continue;
      splits.push({ tactic, fleet, strategy: count - tactic - fleet });
    }
  }
  const widest = (s: CommandPools) => Math.max(s.tactic, s.fleet, s.strategy);
  return splits
    .sort((a, b) => widest(a) - widest(b))
    .slice(0, MAX_SPLITS)
    .map((s): GameAction => ({
      type: "REDISTRIBUTE",
      pools: { tactic: base.tactic + s.tactic, fleet: base.fleet + s.fleet, strategy: base.strategy + s.strategy },
    }));
}

// --- Action cards ---------------------------------------------------------------

/**
 * Sets of `count` cards from the hand to discard, up to a cap. When there
 * are more sets than that, each next set is the one whose cards were
 * offered least so far, so every card can be let go of somewhere.
 */
function discardChoices(state: GameState, id: PlayerId, count: number): GameAction[] {
  const hand = state.players[id].actionCards;
  const sets: number[][] = [];
  const pick = (from: number, chosen: number[]) => {
    if (chosen.length === count) {
      sets.push(chosen);
      return;
    }
    for (let i = from; i < hand.length && sets.length < 500; i++) pick(i + 1, [...chosen, i]);
  };
  pick(0, []);
  const offered = hand.map(() => 0);
  const chosen: number[][] = [];
  while (chosen.length < MAX_DISCARDS && sets.length > 0) {
    const use = (set: number[]) => set.reduce((sum, i) => sum + offered[i], 0);
    const best = sets.reduce((a, b) => (use(b) < use(a) ? b : a));
    sets.splice(sets.indexOf(best), 1);
    for (const i of best) offered[i]++;
    chosen.push(best);
  }
  return chosen.map((set): GameAction => ({ type: "DISCARD_ACTION_CARDS", cards: set.map((i) => hand[i]) }));
}

// --- Agenda order ---------------------------------------------------------------

/** Each way to put the agendas back: both on top in either order, one on top, or both at the bottom. */
function agendaOrders(cards: string[]): GameAction[] {
  const order = (top: string[], bottom: string[]): GameAction => ({ type: "ORDER_AGENDAS", top, bottom });
  if (cards.length === 1) return [order(cards, []), order([], cards)];
  const [a, b] = cards;
  return [order([a, b], []), order([b, a], []), order([a], [b]), order([b], [a]), order([], [a, b])];
}

/** The prompt's moves for the agent: the bot's choice first, then the others. */
export function withUpkeepChoices(state: GameState, prompt: Prompt, top: GameAction): GameAction[] {
  switch (prompt.kind) {
    case "redistribute":
      return [top, ...poolChoices(state, prompt.player, prompt.gained)];
    case "discardActionCards":
      return [top, ...discardChoices(state, prompt.player, prompt.count)];
    case "politicsAgenda":
      return [top, ...agendaOrders(prompt.cards)];
    default:
      return [top];
  }
}

// --- Menu text ------------------------------------------------------------------

const agendaName = (id: string) => agendasById[id]?.name ?? id;
const cardName = (id: string) => actionCardsById[id]?.name ?? id;

/** Menu text for the upkeep moves this module offers, or undefined for any other move. */
export function describeUpkeepChoice(state: GameState, seat: PlayerId, action: GameAction): string | undefined {
  switch (action.type) {
    case "REDISTRIBUTE": {
      const now = state.players[seat].pools;
      const added = (["tactic", "fleet", "strategy"] as const)
        .map((pool) => ({ pool, n: action.pools[pool] - now[pool] }))
        .filter((p) => p.n !== 0)
        .map((p) => `${p.n > 0 ? "+" : ""}${p.n} ${p.pool}`);
      return `Command tokens ${added.join(", ") || "unchanged"}: pools become ` +
        `${action.pools.tactic} tactic, ${action.pools.fleet} fleet, ${action.pools.strategy} strategy`;
    }
    case "DISCARD_ACTION_CARDS":
      return `Discard ${action.cards.map(cardName).join(" and ")}`;
    case "ORDER_AGENDAS": {
      const [first, second] = action.top;
      if (action.top.length === 0) return `Put ${action.bottom.map(agendaName).join(" and ")} on the bottom of the agenda deck`;
      const top = second
        ? `Put ${agendaName(first)} on top of the agenda deck (revealed first), then ${agendaName(second)}`
        : `Put ${agendaName(first)} on top of the agenda deck (revealed first)`;
      return top + (action.bottom.length ? ` and ${action.bottom.map(agendaName).join(" and ")} on the bottom` : "");
    }
    default:
      return undefined;
  }
}

/** Non-fighter ships in the player's largest fleet, which the fleet pool must cover. */
const largestFleet = (state: GameState, id: PlayerId) =>
  Math.max(0, ...Object.keys(state.systems).map((key) => nonFighterShips(state, Number(key), id)));

/** What the agent is deciding in an upkeep prompt, or empty. */
export function upkeepMoment(state: GameState, seat: PlayerId): string[] {
  const [prompt] = openPrompts(state);
  const player = state.players[seat];
  switch (prompt?.kind) {
    case "redistribute": {
      const count = received(state, seat, prompt.gained);
      return [
        `Place ${count} new command token${count === 1 ? "" : "s"}${count < prompt.gained ? ` (${prompt.gained} gained, but you hold the limit of ${COMMAND_TOKEN_LIMIT})` : ""}. ` +
          `Your pools: ${player.pools.tactic} tactic, ${player.pools.fleet} fleet, ${player.pools.strategy} strategy.`,
        `The tactic pool pays for activations; the fleet pool caps the non-fighter ships you may have in one system ` +
          `(your largest fleet has ${largestFleet(state, seat)}; at most ${fleetPoolLimit(state) === Infinity ? "any number of" : fleetPoolLimit(state)} tokens there); ` +
          "the strategy pool pays for secondaries. Some abilities and cards are also paid with tokens from pools.",
      ];
    }
    case "discardActionCards":
      return [
        prompt.reason === "scheming"
          ? `Scheming: you drew one action card more than asked, and now discard ${prompt.count} of the ${player.actionCards.length} you hold.`
          : `You hold ${player.actionCards.length} action cards, over your hand limit of ${handLimit(state, seat)}: discard ${prompt.count}.`,
      ];
    case "returnSecret":
      return [
        `You hold more secret objectives (scored and unscored) than your limit of ${secretObjectiveLimit(state, seat)}: return one unscored secret to the deck.`,
      ];
    case "politicsAgenda":
      return [
        "Politics: you looked at the top of the agenda deck. Place each agenda on the top or the bottom; the top one is revealed first in the next agenda phase" +
          (state.custodians ? " (the agenda phase only happens once the custodians token is off Mecatol Rex; it is still there)." : "."),
        ...prompt.cards.map((id) => {
          const agenda = agendasById[id];
          return `- ${agendaName(id)} (${agenda?.type ?? "agenda"}): ${[agenda?.text1, agenda?.text2].filter(Boolean).join(" ")}`;
        }),
      ];
    default:
      return [];
  }
}
