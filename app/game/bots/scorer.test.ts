import { describe, expect, it } from "vitest";
import { produce as immer } from "immer";
import { playGame, waitingOn } from "../arena/arena";
import { adjacentSystems, neighborsOf } from "../engine/board";
import { applyAction } from "../engine";
import { victoryPoints } from "../engine/control";
import { objectiveProgress } from "../engine/objectives";
import { openPrompts, totalTokens } from "../engine/helpers";
import { botMove, play, testGame } from "../engine/testing";
import { GameState } from "../types";
import {
  landingTargets,
  movementFor,
  poolsAfterGaining,
  scoringActions,
  tacticalTargets,
  technologyChoices,
} from "./plans";
import { scorerBot } from "./scorer";
import { closingCardBonus, evaluate } from "./value";

/** Plays baseline moves until the active player starts an action-phase turn. */
function toActionTurn(state: GameState): GameState {
  let current = state;
  while (
    !(
      current.phase === "action" &&
      !current.tactical &&
      openPrompts(current).length === 0 &&
      current.actionsThisTurn === 0
    )
  ) {
    const move = botMove(current)!;
    current = play(current, move.player, move.action);
  }
  return current;
}

describe("plans", () => {
  it("moves ground forces towards planets it can take", () => {
    const state = toActionTurn(testGame({ seed: 1 }));
    const id = state.activePlayer!;
    const target = tacticalTargets(state, id, 8).find(
      (key) => landingTargets(state, id, key).length > 0,
    )!;
    const activated = play(state, id, {
      type: "ACTIVATE_SYSTEM",
      system: target,
    });

    const move = movementFor(activated, id);
    expect(move.type).toBe("MOVE_SHIPS");
    if (move.type !== "MOVE_SHIPS") return;
    expect(move.moves.length).toBeGreaterThan(0);
    expect(move.cargo.length).toBeGreaterThan(0);
    expect(applyAction(activated, id, move).ok).toBe(true);
  });

  it("adds gained command tokens without exceeding the supply", () => {
    const state = testGame({ seed: 1 });
    const player = state.players[0];
    const pools = poolsAfterGaining(state, 0, 2);
    expect(pools.tactic + pools.fleet + pools.strategy).toBe(
      totalTokens(player) + 2,
    );
  });
});

describe("attacks", () => {
  it("sends a fleet against a weaker one, fighters riding as cargo", () => {
    const start = toActionTurn(testGame({ seed: 1 }));
    const id = start.activePlayer!;
    const enemy = start.seating.find((other) => other !== id)!;
    const home = start.players[id].home;
    const target = adjacentSystems(start, home).find(
      (key) => start.systems[key].planets.length === 0,
    )!;
    const state = immer(start, (draft) => {
      draft.systems[target].space[enemy] = { destroyer: { count: 1, damaged: 0 } };
      draft.systems[home].space[id].fighter = { count: 2, damaged: 0 };
    });
    expect(tacticalTargets(state, id, 8)).toContain(target);

    const activated = play(state, id, { type: "ACTIVATE_SYSTEM", system: target });
    const move = movementFor(activated, id);
    if (move.type !== "MOVE_SHIPS") throw new Error(move.type);
    expect(move.moves.some((m) => m.ships.fighter)).toBe(false);
    expect(move.cargo.some((c) => c.units.fighter)).toBe(true);
    expect(applyAction(activated, id, move).ok).toBe(true);
  });
});

describe("value", () => {
  it("values a planet gained", () => {
    const state = toActionTurn(testGame({ seed: 1 }));
    const id = state.activePlayer!;
    const unowned = Object.values(state.planets).find(
      (p) => p.controller === undefined,
    )!;
    const richer = {
      ...state,
      planets: {
        ...state.planets,
        [unowned.name]: { ...unowned, controller: id },
      },
    };
    expect(evaluate(richer, id)).toBeGreaterThan(evaluate(state, id));
  });
});

/** An action-phase turn where the active player and a neighbour both hold commodities. */
function withCommodities() {
  const start = toActionTurn(testGame({ seed: 1 }));
  const id = start.activePlayer!;
  const partner = start.seating.find((other) => other !== id)!;
  // A destroyer next to the partner's home makes them neighbours.
  const near = adjacentSystems(start, start.players[partner].home)[0];
  const state = immer(start, (draft) => {
    draft.systems[near].space[id] = { destroyer: { count: 1, damaged: 0 } };
    draft.players[id].commodities = 2;
    draft.players[partner].commodities = 2;
  });
  expect(neighborsOf(state, id)).toContain(partner);
  return { id, partner, state };
}

describe("trading", () => {
  it("waits on the player an offer is made to", () => {
    const { state, id, partner } = withCommodities();
    const proposed = play(state, id, {
      type: "PROPOSE_TRANSACTION",
      to: partner,
      give: {},
      receive: {},
    });
    expect(waitingOn(proposed)).toBe(partner);
  });

  it("offers a commodity swap that the partner accepts", async () => {
    const { state, id } = withCommodities();
    const bot = scorerBot("trader", "test");
    const offer = await bot.decide(state, id);
    expect(offer).toMatchObject({
      type: "PROPOSE_TRANSACTION",
      give: { commodities: 2 },
      receive: { commodities: 2 },
    });
    if (offer?.type !== "PROPOSE_TRANSACTION") return;
    const proposed = play(state, id, offer);
    expect(await bot.decide(proposed, offer.to)).toMatchObject({
      type: "ANSWER_TRANSACTION",
      accept: true,
    });
  });

  it("declines every offer when trading is off", async () => {
    const { state, id, partner } = withCommodities();
    const proposed = play(state, id, {
      type: "PROPOSE_TRANSACTION",
      to: partner,
      give: { commodities: 2 },
      receive: { commodities: 2 },
    });
    const bot = scorerBot("loner", "test", { trade: false });
    expect(await bot.decide(proposed, partner)).toMatchObject({
      type: "ANSWER_TRANSACTION",
      accept: false,
    });
  });
});

describe("Support for the Throne", () => {
  /** The trading position, in a given round, with chosen victory points. */
  function inRound(round: number, vp: { mine?: number; theirs?: number } = {}) {
    const { state, id, partner } = withCommodities();
    return {
      id,
      partner,
      state: immer(state, (draft) => {
        draft.round = round;
        draft.players[id].bonusVictoryPoints = vp.mine ?? 0;
        draft.players[partner].bonusVictoryPoints = vp.theirs ?? 0;
      }),
    };
  }
  const swap = (id: number, partner: number) => ({
    type: "PROPOSE_TRANSACTION" as const,
    to: partner,
    give: { promissoryNotes: [{ id: "sftt", owner: id }] },
    receive: { promissoryNotes: [{ id: "sftt", owner: partner }] },
  });

  it("swaps late in the game, a point for each side", async () => {
    const { state, id } = inRound(5);
    const bot = scorerBot("swapper", "test");
    const offer = await bot.decide(state, id);
    expect(offer).toMatchObject({ type: "PROPOSE_TRANSACTION" });
    if (offer?.type !== "PROPOSE_TRANSACTION") return;
    expect(offer.give.promissoryNotes).toEqual([{ id: "sftt", owner: id }]);
    const proposed = play(state, id, offer);
    const answer = await bot.decide(proposed, offer.to);
    expect(answer).toMatchObject({ type: "ANSWER_TRANSACTION", accept: true });
    const swapped = play(proposed, offer.to, answer!);
    expect(victoryPoints(swapped, id)).toBe(victoryPoints(state, id) + 1);
    expect(victoryPoints(swapped, offer.to)).toBe(victoryPoints(state, offer.to) + 1);
  });

  it("keeps its note early, and declines a swap then", async () => {
    const { state, id, partner } = inRound(2);
    const bot = scorerBot("keeper", "test");
    expect(await bot.decide(state, id)).not.toMatchObject({
      give: { promissoryNotes: [{ id: "sftt" }] },
    });
    const proposed = play(state, id, swap(id, partner));
    expect(await bot.decide(proposed, partner)).toMatchObject({
      type: "ANSWER_TRANSACTION",
      accept: false,
    });
  });

  it("swaps early once it is near winning", async () => {
    const { state, id, partner } = inRound(2, { mine: 7, theirs: 7 });
    const proposed = play(state, id, swap(id, partner));
    expect(await scorerBot("closer", "test").decide(proposed, partner)).toMatchObject({
      type: "ANSWER_TRANSACTION",
      accept: true,
    });
  });

  it("gives no point to a partner it would put on the winning total", async () => {
    const { state, id, partner } = inRound(5, { mine: 8, theirs: 9 });
    const offered = play(state, partner, swap(partner, id));
    expect(await scorerBot("wary", "test").decide(offered, id)).toMatchObject({
      type: "ANSWER_TRANSACTION",
      accept: false,
    });
  });
});

describe("scorer", () => {
  it("plays a whole game legally and outscores the baseline", async () => {
    const result = await playGame(
      {
        seed: 5,
        rotation: 0,
        lineup: [
          "scorer",
          "baseline",
          "scorer",
          "baseline",
          "scorer",
          "baseline",
        ],
      },
      { victoryPoints: 10, maxMoves: 20_000, saveMoves: false },
    );
    const of = (bot: string) => result.seats.filter((s) => s.bot === bot);
    expect(of("scorer").every((s) => s.fallbacks === 0)).toBe(true);
    const meanVp = (bot: string) =>
      of(bot).reduce((sum, s) => sum + s.vp, 0) / of(bot).length;
    expect(meanVp("scorer")).toBeGreaterThan(meanVp("baseline") + 2);
  }, 120_000);
});

describe("status scoring", () => {
  it("scores a public objective and a paid secret together", () => {
    let state = testGame({ seed: 3 });
    while (!openPrompts(state).some((p) => p.kind === "scoreObjectives")) {
      const move = botMove(state)!;
      state = play(state, move.player, move.action);
    }
    const id = openPrompts(state).find((p) => p.kind === "scoreObjectives")!
      .player;
    state = immer(state, (draft) => {
      const player = draft.players[id];
      player.secretObjectives = ["fsn"];
      player.tradeGoods = 5;
      player.actionCards = draft.decks.actionCards.draw.splice(0, 5);
      draft.publicObjectives.push({
        id: "trade_routes",
        revealed: true,
        scoredBy: [],
      });
    });

    const [first] = scoringActions(state, id);
    expect(first).toMatchObject({
      publicObjective: expect.any(String),
      secretObjective: "fsn",
    });
    const next = play(state, id, first);
    expect(next.players[id].scoredSecrets).toContain("fsn");
    expect(next.players[id].actionCards).toHaveLength(0);
  });
});

describe("closing out the game", () => {
  /** A player on `points` who can pay for Negotiate Trade Routes (1 point). */
  function nearWin(points: number, tradeGoods = 5) {
    const state = toActionTurn(testGame({ seed: 3 }));
    const id = state.activePlayer!;
    return {
      id,
      state: immer(state, (draft) => {
        draft.players[id].bonusVictoryPoints = points;
        draft.players[id].tradeGoods = tradeGoods;
        draft.publicObjectives.push({
          id: "trade_routes",
          revealed: true,
          scoredBy: [],
        });
      }),
    };
  }
  it("prefers Imperial, then early initiative, when it can win this round", () => {
    const { state, id } = nearWin(9);
    expect(closingCardBonus(state, id, "pok8imperial")).toBe(1);
    expect(closingCardBonus(state, id, "pok1leadership")).toBe(1);
    expect(closingCardBonus(state, id, "pok7technology")).toBeCloseTo(2 / 8);
    const short = nearWin(8);
    expect(closingCardBonus(short.state, short.id, "pok8imperial")).toBe(0);
    expect(closingCardBonus(short.state, short.id, "pok1leadership")).toBe(0);
  });
});

describe("aiming at objectives", () => {
  /** Progress towards an objective as a fraction. */
  const fraction = (state: GameState, id: number, objective: string) => {
    const progress = objectiveProgress(state, id, objective)!;
    return Math.min(1, progress.have / progress.need);
  };

  it("simulates empty systems that advance a held secret", () => {
    const state = toActionTurn(testGame({ seed: 1 }));
    const id = state.activePlayer!;
    let found = 0;
    for (const secret of ["lsc", "btgk", "te"]) {
      const holding = immer(state, (draft) => {
        draft.players[id].secretObjectives = [secret];
        draft.publicObjectives = [];
      });
      const plain = tacticalTargets(holding, id, 8, 0, 0.5, 0);
      for (const key of tacticalTargets(holding, id, 8, 0, 0.5, 1)) {
        if (plain.includes(key)) continue;
        const withShip = immer(holding, (draft) => {
          draft.systems[key].space[id] = { destroyer: { count: 1, damaged: 0 } };
        });
        expect(fraction(withShip, id, secret)).toBeGreaterThan(
          fraction(holding, id, secret),
        );
        found++;
      }
    }
    expect(found).toBeGreaterThan(0);
  });

  it("researches towards four technologies of one colour", () => {
    const state = toActionTurn(testGame({ seed: 1 }));
    const id = state.activePlayer!;
    const holding = immer(state, (draft) => {
      draft.players[id].secretObjectives = ["mlp"];
      draft.publicObjectives = [];
    });
    const advances = (tech: string) =>
      fraction(
        immer(holding, (draft) => {
          draft.players[id].technologies.push(tech);
        }),
        id,
        "mlp",
      ) > fraction(holding, id, "mlp");
    // Technologies of a colour rise above unit upgrades of equal standing.
    const firstAdvancing = (aim: number) =>
      technologyChoices(holding, id, aim).findIndex(advances);
    expect(firstAdvancing(1)).toBeGreaterThanOrEqual(0);
    expect(firstAdvancing(1)).toBeLessThan(firstAdvancing(0));
  });
});
