/**
 * Choosing which planets and trade goods to spend on a cost.
 */
import { PlayerId } from "~/types";
import { GameState, Payment } from "../types";
import { controlledPlanets, planetInfluence, planetResources } from "./board";
import { Currency } from "./economy";

const valueOf = (state: GameState, name: string, currency: Currency) =>
  currency === "resources"
    ? planetResources(state, name)
    : planetInfluence(state, name);

const otherCurrency = (currency: Currency): Currency =>
  currency === "resources" ? "influence" : "resources";

/**
 * A payment worth at least `amount`, spending planets that are good at this
 * currency and poor at the other one first, then trade goods for the rest.
 */
export function findPayment(
  state: GameState,
  id: PlayerId,
  amount: number,
  currency: Currency,
): Payment | undefined {
  if (amount <= 0) return { planets: [], tradeGoods: 0 };
  const value = (name: string) => valueOf(state, name, currency);
  const other = (name: string) => valueOf(state, name, otherCurrency(currency));
  const candidates = controlledPlanets(state, id)
    .filter((p) => !p.exhausted)
    .map((p) => p.name)
    .filter((name) => value(name) > 0)
    .sort(
      (a, b) =>
        value(b) - other(b) - (value(a) - other(a)) ||
        value(b) - value(a) ||
        a.localeCompare(b),
    );

  const chosen: string[] = [];
  let total = 0;
  for (const name of candidates) {
    if (total >= amount) break;
    chosen.push(name);
    total += value(name);
  }
  // Give back planets the payment turned out not to need, smallest first.
  for (const name of [...chosen].sort((a, b) => value(a) - value(b))) {
    if (total - value(name) >= amount) {
      chosen.splice(chosen.indexOf(name), 1);
      total -= value(name);
    }
  }

  const tradeGoods = state.players[id].tradeGoods;
  const short = Math.max(0, amount - total);
  if (short > tradeGoods) return undefined;
  return { planets: chosen, tradeGoods: short };
}
