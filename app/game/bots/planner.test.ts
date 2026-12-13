import { describe, expect, it } from "vitest";
import { produce as immer } from "immer";
import { controlledPlanets, planetInfluence } from "../engine/board";
import { testGame } from "../engine/testing";
import { GameState } from "../types";
import {
  planCardBonus,
  planProgress,
  planRound,
  planStands,
  readyCostProgress,
} from "./planner";

/** A game with only these public objectives revealed, and no secrets held. */
function withPublics(objectives: string[]): GameState {
  return immer(testGame({ seed: 3 }), (draft) => {
    draft.publicObjectives = objectives.map((id) => ({
      ...draft.publicObjectives[0],
      id,
      revealed: true,
      scoredBy: [],
    }));
    for (const player of Object.values(draft.players)) player.secretObjectives = [];
  });
}

const influenceOf = (state: GameState, id: number) =>
  controlledPlanets(state, id).reduce((sum, p) => sum + planetInfluence(state, p.name), 0);

describe("readyCostProgress", () => {
  it("counts only ready planets and trade goods, as the status phase does", () => {
    const state = withPublics(["sway_council"]);
    const id = state.seating[0];
    const cost = { influence: 8 };
    const full = readyCostProgress(state, id, cost);
    expect(full).toBeCloseTo(Math.min(1, influenceOf(state, id) / 8));

    const exhausted = immer(state, (draft) => {
      for (const planet of Object.values(draft.planets))
        if (planet.controller === id) planet.exhausted = true;
    });
    expect(readyCostProgress(exhausted, id, cost)).toBe(0);

    const rich = immer(exhausted, (draft) => {
      draft.players[id].tradeGoods = 4;
    });
    expect(readyCostProgress(rich, id, cost)).toBeCloseTo(0.5);
    const richer = immer(exhausted, (draft) => {
      draft.players[id].tradeGoods = 20;
    });
    expect(readyCostProgress(richer, id, cost)).toBe(1);
  });
});

describe("planRound", () => {
  it("aims for the public objective nearest to being scored", () => {
    const state = withPublics(["sway_council", "expand_borders"]);
    const id = state.seating[0];
    // At the start, home planets alone go some way to 8 influence, none to 6 planets away from home.
    const plan = planRound(state, id);
    expect(plan.targets).toEqual(["sway_council"]);
    expect(plan.round).toBe(state.round);
    expect(planStands(state, id, plan)).toBe(true);
  });

  it("values a target by its progress, and in full once scored", () => {
    const state = withPublics(["sway_council"]);
    const id = state.seating[0];
    const plan = planRound(state, id);
    const before = planProgress(state, id, plan);
    expect(before).toBeCloseTo(Math.min(1, influenceOf(state, id) / 8));

    const spent = immer(state, (draft) => {
      for (const planet of Object.values(draft.planets))
        if (planet.controller === id) planet.exhausted = true;
    });
    expect(planProgress(spent, id, plan)).toBe(0);

    const scored = immer(spent, (draft) => {
      draft.publicObjectives[0].scoredBy.push(id);
    });
    expect(planProgress(scored, id, plan)).toBe(1);
  });

  it("stops standing in a new round", () => {
    const state = withPublics(["sway_council"]);
    const id = state.seating[0];
    const plan = planRound(state, id);
    const later = immer(state, (draft) => {
      draft.round += 1;
    });
    expect(planStands(later, id, plan)).toBe(false);
  });
});

describe("planCardBonus", () => {
  it("credits cards that help towards an unmet target", () => {
    const state = withPublics(["sway_council"]);
    const id = state.seating[0];
    const plan = planRound(state, id);
    const reach = planProgress(state, id, plan);
    expect(reach).toBeLessThan(1);
    expect(planCardBonus(state, id, plan, "trade")).toBeCloseTo(1 - reach);
    expect(planCardBonus(state, id, plan, "diplomacy")).toBeCloseTo(1 - reach);
    expect(planCardBonus(state, id, plan, "warfare")).toBe(0);
    expect(planCardBonus(state, id, plan, "technology")).toBe(0);
  });
});
