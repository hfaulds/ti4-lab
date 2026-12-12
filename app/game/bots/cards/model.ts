/**
 * What a strategy card is worth to a player, learned from random picks: for
 * each card, a base value, how it changes with a few things about the
 * player's position, and an adjustment for their faction; plus what a
 * trade good on the card adds. Values are in victory points of the bot's
 * value a round later.
 */
import { StrategyKind } from "../../engine/strategic";
import { FEATURE_NAMES } from "../net/features";

/** Things about a position that may change what a card is worth. */
export const CONTEXT_FEATURES = [
  "round",
  "vp",
  "vpLead",
  "resources",
  "influence",
  "tacticTokens",
  "fleetTokens",
  "strategyTokens",
  "technologies",
  "tradeGoods",
  "commodities",
  "neighbours",
  "publicMetPoints",
  "publicProgress",
  "secretProgress",
  "mecatol",
  "actionCards",
  "planets",
  "homeThreat",
] as const satisfies readonly (typeof FEATURE_NAMES)[number][];

export type CardModel = {
  cards: StrategyKind[];
  context: string[];
  /** Standardisation of the context features. */
  means: number[];
  deviations: number[];
  /** Per card: base value. */
  base: number[];
  /** Per card, per context feature: change per standard deviation. */
  slopes: number[][];
  /** Per faction, per card: adjustment. */
  factions: Record<string, number[]>;
  /** Value of one trade good on a card. */
  bonus: number;
  /** How the model was fitted, for the record. */
  fit?: Record<string, unknown>;
};

const featureIndex = (name: string) => {
  const i = (FEATURE_NAMES as readonly string[]).indexOf(name);
  if (i < 0) throw new Error(`Unknown feature ${name}`);
  return i;
};

/** The standardised context of a position, from the value network's features. */
export function contextOf(model: CardModel, x: ArrayLike<number>): number[] {
  return model.context.map(
    (name, k) => (x[featureIndex(name)] - model.means[k]) / model.deviations[k],
  );
}

/** What taking `card` is worth, given the position's standardised context. */
export function cardValue(
  model: CardModel,
  context: number[],
  faction: string,
  card: StrategyKind,
  bonus: number,
) {
  const c = model.cards.indexOf(card);
  if (c < 0) return 0;
  let value = model.base[c] + model.bonus * bonus;
  for (let k = 0; k < context.length; k++) value += model.slopes[c][k] * context[k];
  value += model.factions[faction]?.[c] ?? 0;
  return value;
}
