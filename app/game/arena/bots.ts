/**
 * The players the arena can seat. Add a bot here to make it available to
 * `yarn arena --bots ...`.
 */
import { PlayerId } from "~/types";
import { GameAction } from "../actions";
import { applyAction } from "../engine";
import { botMove } from "../engine/testing";
import { GameState } from "../types";
import { DEFAULT_SCORER, ScorerOptions, scorerBot } from "../bots/scorer";
import { DEFAULT_WEIGHTS, Weights } from "../bots/value";
import { CARD_VALUES } from "../bots/plans";
import { networkNamed } from "../bots/net/models";
import { cardModelNamed } from "../bots/cards/models";

/**
 * A player the arena can seat. `decide` is asked for a move whenever the game
 * is waiting on `seat`; returning nothing, or a move the rules reject, makes
 * the arena play the engine's baseline move for it and count a fallback.
 *
 * It is handed the whole state, but must only use what `viewFor(state, seat)`
 * shows that seat: other hands, deck order and the dice generator are off
 * limits. The arena does not enforce this yet.
 *
 * Bots should be deterministic given the state (draw any randomness from
 * `state.version` or similar, never `Math.random`), so that a seed always
 * replays the same game.
 */
export type Bot = {
  name: string;
  description: string;
  decide(
    state: GameState,
    seat: PlayerId,
  ): GameAction | undefined | Promise<GameAction | undefined>;
};

/** The engine's own test bot: legal, but makes no attempt to win. */
const baseline: Bot = {
  name: "baseline",
  description: "The engine's test bot (botMove): random targets, never builds.",
  decide(state, seat) {
    const move = botMove(state);
    return move?.player === seat ? move.action : undefined;
  },
};

/** A floor to measure against: plays like baseline but never attacks. */
const passive: Bot = {
  name: "passive",
  description:
    "Baseline, but passes instead of activating systems whenever it may.",
  decide(state, seat) {
    const action = baseline.decide(state, seat) as GameAction | undefined;
    if (action?.type !== "ACTIVATE_SYSTEM") return action;
    const pass: GameAction = { type: "PASS" };
    return applyAction(state, seat, pass).ok ? pass : action;
  },
};

export const bots: Record<string, Bot> = Object.fromEntries(
  [
    baseline,
    passive,
    scorerBot(
      "scorer",
      "Simulates each candidate action one step ahead and takes the best by a weighted value function.",
    ),
  ].map((bot) => [bot.name, bot]),
);

/**
 * Named scorer settings. "tuned" is the SPSA run of 12–13 Dec 2026
 * (arena-results/tune/run1, block 3): +0.77 ± 0.07 VP per seat against
 * "scorer:net=v4-td-large,netShare=0.5" over 600 games. More settings can
 * follow it: "tuned:replies=0.5".
 */
export const PRESETS: Record<string, string> = {
  tuned:
    "net=v4-td-large,vp=13.77,objectiveMet=5.298,objectiveProgress=2.702,planetValue=0.9592,planet=0.4765,specialty=0.552,ready=0.1619,tradeGood=0.8216,commodity=0.2426,units=0.6731,tacticToken=0.8704,fleetToken=1.332,strategyToken=3.338,technology=3.152,actionCard=0.6118,secret=1.316,enemyUnits=0.6973,homeThreat=0.3268,extraProgress=0.8907,netShare=0.3076,attackOdds=0.4977,fleet=2,strategy=2,planCards=2.878",
};

/**
 * A bot by name. A scorer can be given different weights and options in its
 * name, so variants can be compared without code changes:
 * "scorer:units=1,ready=0.3" or "scorer:attacks=0,retreat=0,vote=0".
 */
export function botNamed(name: string): Bot {
  const [preset, extra] = name.split(":");
  if (preset in PRESETS)
    name = `scorer:${PRESETS[preset]}${extra ? `,${extra}` : ""}`;
  const [base, overrides] = name.split(":");
  if (base === "scorer" && overrides) {
    const weights: Weights = { ...DEFAULT_WEIGHTS };
    const options: Partial<ScorerOptions> = {};
    for (const pair of overrides.split(",")) {
      const [key, raw] = pair.split("=");
      if (key === "net") {
        options.network = networkNamed(raw);
        continue;
      }
      if (key === "cards") {
        options.cardModel = cardModelNamed(raw);
        continue;
      }
      const value = Number(raw);
      if (!Number.isFinite(value))
        throw new Error(`Bad scorer setting "${pair}".`);
      if (key in DEFAULT_WEIGHTS) weights[key as keyof Weights] = value;
      else if (
        [
          "targets",
          "attacks",
          "attackOdds",
          "followUp",
          "netShare",
          "explorePicks",
          "plan",
          "planCards",
          "replies",
        ].includes(key)
      ) {
        options[
          key as
            | "targets"
            | "attacks"
            | "attackOdds"
            | "followUp"
            | "netShare"
            | "explorePicks"
            | "plan"
            | "planCards"
            | "replies"
        ] = value;
      } else if (
        key === "retreat" ||
        key === "vote" ||
        key === "trade" ||
        key === "planCosts" ||
        key === "planResearch"
      )
        options[key] = value !== 0;
      else if (key in CARD_VALUES) {
        options.cards = { ...(options.cards ?? CARD_VALUES), [key]: value };
      } else if (key === "fleet" || key === "strategy") {
        options.tokens = {
          ...(options.tokens ?? DEFAULT_SCORER.tokens),
          [key]: value,
        };
      } else {
        throw new Error(
          `Unknown scorer setting "${key}". Settings: net (a model's name), netShare, cards (a card model's name), explorePicks, plan, planCosts, planCards, planResearch, replies, targets, attacks, attackOdds, followUp, retreat, vote, trade, fleet, strategy, a strategy card's name (its value), ${Object.keys(DEFAULT_WEIGHTS).join(", ")}.`,
        );
      }
    }
    return scorerBot(name, `The scorer with ${overrides}.`, {
      ...options,
      weights,
    });
  }
  const bot = bots[name];
  if (!bot) {
    throw new Error(
      `Unknown bot "${name}". Known bots: ${Object.keys(bots).join(", ")}, or scorer:<setting>=<value>,...`,
    );
  }
  return bot;
}
