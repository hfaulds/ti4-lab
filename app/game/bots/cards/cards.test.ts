import { describe, expect, it } from "vitest";
import { playGame } from "../../arena/arena";
import { availableStrategyCards } from "../../engine/phases";
import { testGame } from "../../engine/testing";
import { BASE_FACTIONS, factionsFor } from "../../arena/arena";
import { networkNamed } from "../net/models";
import { cardValue, CardModel, CONTEXT_FEATURES, contextOf } from "./model";
import { explorationPick, pickRecorder } from "./picks";

describe("explorationPick", () => {
  it("decides the same way for the same position, picking an available card", () => {
    const state = testGame({ seed: 4 });
    const picks = state.seating.map((seat) => explorationPick(state, seat, 1));
    expect(picks).toEqual(state.seating.map((seat) => explorationPick(state, seat, 1)));
    for (const card of picks) expect(availableStrategyCards(state)).toContain(card);
    expect(state.seating.every((seat) => explorationPick(state, seat, 0) === undefined)).toBe(true);
  });
});

describe("factionsFor", () => {
  it("draws six different base-game factions per seed, the same each time", () => {
    const drawn = factionsFor(12, "all");
    expect(new Set(drawn).size).toBe(6);
    expect(drawn.every((f) => BASE_FACTIONS.includes(f))).toBe(true);
    expect(factionsFor(12, "all")).toEqual(drawn);
    expect(factionsFor(13, "all")).not.toEqual(drawn);
  });
});

describe("pickRecorder", () => {
  it("records every pick of a game with what came after", async () => {
    const job = { seed: 9, rotation: 0, lineup: Array(6).fill("baseline") };
    const recorder = pickRecorder(job, networkNamed("v4-td-large"), 0.25);
    const result = await playGame(
      job,
      { victoryPoints: 10, maxMoves: 20_000, saveMoves: false },
      recorder.observe,
    );
    const picks = recorder.finish();
    // Six players take one card each per round.
    expect(picks.length).toBe(6 * result.rounds);
    for (const pick of picks) {
      expect(pick.available.map((a) => a.card)).toContain(pick.card);
      expect(pick.vp1).toBeGreaterThanOrEqual(pick.vp0);
      expect(pick.value1).toBeDefined();
      expect(pick.finalVp).toBeDefined();
    }
    // The baseline never explores, so no pick should look random unless
    // the baseline happened to take the same card.
    expect(picks.filter((p) => p.random).length).toBeLessThan(picks.length / 2);
  });
});

describe("cardValue", () => {
  it("adds the base, the context's slopes, the faction and the trade goods", () => {
    const model: CardModel = {
      cards: ["leadership", "warfare"],
      context: ["round"],
      means: [3],
      deviations: [2],
      base: [1, 0],
      slopes: [[0.5], [-1]],
      factions: { sol: [0, 0.25] },
      bonus: 0.1,
    };
    const x = new Float32Array(CONTEXT_FEATURES.length + 60);
    x[0] = 5; // round is the first feature: one deviation above the mean
    const context = contextOf(model, x);
    expect(context).toEqual([1]);
    expect(cardValue(model, context, "sol", "leadership", 0)).toBeCloseTo(1.5);
    expect(cardValue(model, context, "sol", "warfare", 2)).toBeCloseTo(-1 + 0.25 + 0.2);
  });
});
