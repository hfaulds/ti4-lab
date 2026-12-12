/**
 * Strategy card picks, for learning what each card is worth: which card a
 * player took, in what position, and how they did afterwards.
 *
 * Bots pick from a ranking, so whoever picks first always takes the same
 * card and a card's results would mostly say who picked it. Some picks are
 * therefore made at random (`explorationPick`), and only those show what a
 * card itself is worth.
 */
import { PlayerId } from "~/types";
import { victoryPoints } from "../../engine/control";
import { availableStrategyCards } from "../../engine/phases";
import { strategyKind, StrategyKind } from "../../engine/strategic";
import { GameState } from "../../types";
import { features } from "../net/features";
import { Network, predictRaw } from "../net/mlp";

/** Mixes the bits of a number, for drawing from a game's state without its generator. */
function mix(n: number) {
  n = Math.imul(n ^ (n >>> 16), 0x85ebca6b);
  n = Math.imul(n ^ (n >>> 13), 0xc2b2ae35);
  return ((n ^ (n >>> 16)) >>> 0) / 4294967296;
}

/**
 * The card to take at random, for `share` of picks, or undefined to pick
 * as usual. Decided by the game's state, so it is the same every time the
 * same position is asked about, and whoever records the game can tell
 * which picks were random.
 */
export function explorationPick(
  state: GameState,
  seat: PlayerId,
  share: number,
): string | undefined {
  if (share <= 0) return undefined;
  const key = state.rng ^ Math.imul(seat + 1, 0x9e3779b1) ^ Math.imul(state.round, 0x27d4eb2f);
  if (mix(key) >= share) return undefined;
  const cards = availableStrategyCards(state);
  return cards[Math.floor(mix(key ^ 0x5bd1e995) * cards.length)];
}

export type PickRecord = {
  seed: number;
  rotation: number;
  round: number;
  seat: PlayerId;
  faction: string;
  /** Cards already taken this round when this one was. */
  pickIndex: number;
  /** The cards there were to choose from, with the trade goods on each. */
  available: { card: StrategyKind; bonus: number }[];
  card: StrategyKind;
  bonus: number;
  random: boolean;
  /** The position before the pick, as the value network's features. */
  x: number[];
  /** Public objectives revealed when the card was picked. */
  publicObjectives: string[];
  /** Victory points and blended value when picked... */
  vp0: number;
  value0: number;
  /** ...when the next round began (or the game ended)... */
  vp1?: number;
  value1?: number;
  /** ...and when the round after that began (or the game ended). */
  vp2?: number;
  value2?: number;
  finalVp?: number;
  won?: boolean;
};

/**
 * The value a bot using `network` blended half and half with the
 * hand-written value would see, in victory points.
 */
export function blendedValue(network: Network, state: GameState, seat: PlayerId) {
  const x = features(state, seat);
  const handWritten = x[x.length - 1];
  return 0.5 * predictRaw(network, x) + 0.5 * handWritten;
}

/**
 * Watches a game and records every strategy card pick, filling in how the
 * picker did over the following rounds as the game goes on.
 */
export function pickRecorder(
  job: { seed: number; rotation: number },
  network: Network,
  explore: number,
) {
  const records: PickRecord[] = [];
  let previous: GameState | undefined;
  let round = 0;

  const settle = (state: GameState, upTo: number) => {
    for (const record of records) {
      const value = () => blendedValue(network, state, record.seat);
      if (record.vp1 === undefined && record.round <= upTo - 1) {
        record.vp1 = victoryPoints(state, record.seat);
        record.value1 = value();
      }
      if (record.vp2 === undefined && record.round <= upTo - 2) {
        record.vp2 = victoryPoints(state, record.seat);
        record.value2 = value();
      }
    }
  };

  return {
    records,
    observe(state: GameState) {
      const before = previous;
      previous = state;
      if (state.round > round) {
        round = state.round;
        settle(state, round);
      }
      if (!before || before.phase !== "strategy") return;
      const seat = before.activePlayer;
      if (seat === undefined) return;
      const had = new Set(before.players[seat].strategyCards.map((c) => c.id));
      const picked = state.players[seat].strategyCards.find((c) => !had.has(c.id));
      if (!picked) return;
      const available = availableStrategyCards(before);
      records.push({
        seed: job.seed,
        rotation: job.rotation,
        round: before.round,
        seat,
        faction: before.players[seat].faction,
        pickIndex: before.seating.reduce(
          (n, id) => n + before.players[id].strategyCards.length,
          0,
        ),
        available: available.map((card) => ({
          card: strategyKind(card),
          bonus: before.strategyCardBonus[card] ?? 0,
        })),
        card: strategyKind(picked.id),
        bonus: before.strategyCardBonus[picked.id] ?? 0,
        random: explorationPick(before, seat, explore) === picked.id,
        x: Array.from(features(before, seat)),
        publicObjectives: before.publicObjectives
          .filter((o) => o.revealed)
          .map((o) => o.id),
        vp0: victoryPoints(before, seat),
        value0: blendedValue(network, before, seat),
      });
    },
    /** Fills in what the end of the game decides, and returns the records. */
    finish() {
      const final = previous;
      if (!final) return records;
      settle(final, Infinity);
      for (const record of records) {
        record.finalVp = victoryPoints(final, record.seat);
        record.won = final.winner === record.seat;
      }
      return records;
    },
  };
}
