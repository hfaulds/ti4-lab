import { describe, expect, test } from "vitest";
import { GameAction } from "../actions";
import { GameState } from "../types";
import { adjacentSystems, MECATOL_REX } from "../engine/board";
import { totalUnits } from "../engine/helpers";
import { strategyKind } from "../engine/strategic";
import { play, testGame } from "../engine/testing";
import { CHECKS, CheckId, emptiedPlanetWarning, runChecks } from "./checks";
import { isStall, systemRef } from "./describe";
import { loggedChoice, readLog, rebuildDecision } from "./evals";
import { bestPlan, scriptedMove } from "./scriptedBot";
import { setupFor } from "./setups";

const newGame = (seed: number) => testGame({ seed, ...setupFor(seed) });

function advance(state: GameState, until: (s: GameState) => boolean) {
  let current = state;
  for (let i = 0; i < 5000 && !until(current); i++) {
    const move = scriptedMove(current)!;
    current = play(current, move.player, move.action);
  }
  return current;
}

const actionPhase = (seed: number) =>
  advance(newGame(seed), (s) => s.phase === "action" && s.prompts.length === 0);

const fired = (state: GameState, seat: number, action: GameAction, check: CheckId) =>
  runChecks(state, seat, action, [check]).map((f) => f.warning);

/** A decision rebuilt from a fixture log, with the option the log played. */
function fixture(file: string, move: number, seat: number) {
  const log = readLog(`evals/fixtures/${file}`);
  const rebuilt = rebuildDecision(log, move, seat);
  return { ...rebuilt, played: loggedChoice(log, rebuilt)! };
}

describe("checks", () => {
  test("each has a distinct id and a description", () => {
    expect(new Set(CHECKS.map((c) => c.id)).size).toBe(CHECKS.length);
    for (const check of CHECKS) expect(check.description.length).toBeGreaterThan(0);
  });
});

describe("stranded ground forces", () => {
  const base = actionPhase(1);
  const seat = base.activePlayer!;
  const home = base.players[seat].home;
  const planet = base.systems[home].planets[0];
  const build = (units: { type: "infantry" | "carrier"; count: number }[]): GameAction => ({
    type: "PRODUCE",
    units: units.map((u) => ({ ...u, planet: u.type === "infantry" ? planet : undefined })),
    payment: { planets: [], tradeGoods: 0 },
  });

  test("fire when the ships there cannot carry what is built", () => {
    const state = structuredClone(base);
    state.systems[home].space[seat] = {};
    const [warning] = fired(state, seat, build([{ type: "infantry", count: 4 }]), "stranded-ground-forces");
    expect(warning).toMatch(
      /adds 4 ground forces .* room for 0 more and no ship of yours could come for them next round, so 4 cannot move/,
    );
  });

  test("count ships that could come next round, and new garrisons for empty planets", () => {
    const state = structuredClone(base);
    state.systems[home].space[seat] = {};
    // A carrier one system away, with a command token on it, still comes next round.
    const adjacent = adjacentSystems(state, home).find((k) => state.systems[k]?.onBoard)!;
    state.systems[adjacent].space[seat] = { carrier: { count: 1, damaged: 0 } };
    state.systems[adjacent].commandTokens = [seat];
    expect(fired(state, seat, build([{ type: "infantry", count: 4 }]), "stranded-ground-forces")).toEqual([]);
    const [six] = fired(state, seat, build([{ type: "infantry", count: 6 }]), "stranded-ground-forces");
    expect(six).toMatch(/ships that could come next round have room for 4, so 2 cannot move/);
    // Without the carrier, infantry for a planet with none are its garrison.
    state.systems[adjacent].space[seat] = {};
    for (const p of state.systems[home].planets) {
      const units = state.planets[p].units[seat];
      if (units) state.planets[p].units[seat] = { ...units, infantry: undefined, mech: undefined };
    }
    const empty = state.systems[home].planets.length;
    const [garrisoned] = fired(state, seat, build([{ type: "infantry", count: empty + 2 }]), "stranded-ground-forces");
    expect(garrisoned).toMatch(new RegExp(`${empty} would garrison your empty planets there, so 2 cannot move`));
  });

  test("do not fire when a carrier there has room, or for one infantry too many", () => {
    const state = structuredClone(base);
    state.systems[home].space[seat] = { carrier: { count: 1, damaged: 0 } };
    expect(fired(state, seat, build([{ type: "infantry", count: 4 }]), "stranded-ground-forces")).toEqual([]);
    expect(fired(state, seat, build([{ type: "infantry", count: 5 }]), "stranded-ground-forces")).toEqual([]);
    expect(fired(state, seat, build([{ type: "infantry", count: 6 }]), "stranded-ground-forces")).toHaveLength(1);
    // A carrier built with them carries them.
    state.systems[home].space[seat] = {};
    expect(
      fired(state, seat, build([{ type: "carrier", count: 1 }, { type: "infantry", count: 4 }]), "stranded-ground-forces"),
    ).toEqual([]);
  });

  test("fire for a carrier built where there is nothing to carry", () => {
    const state = structuredClone(base);
    state.systems[home].space[seat] = {};
    for (const p of state.systems[home].planets) {
      const units = state.planets[p].units[seat];
      if (units) state.planets[p].units[seat] = { ...units, infantry: undefined, mech: undefined };
    }
    const [warning] = fired(state, seat, build([{ type: "carrier", count: 1 }]), "stranded-ground-forces");
    expect(warning).toMatch(/adds 1 carrier .* no ground forces for it to carry/);
  });

  test("fire on the logged builds that stranded infantry", () => {
    const creuss = fixture("2026-10-21T15-16-16-185Z-seed5-p0.json.gz", 223, 0);
    // One of the four garrisons Creuss's empty planet; no ship could come for the rest.
    expect(fired(creuss.state, 0, creuss.played.action, "stranded-ground-forces")[0]).toMatch(/1 would garrison .* 3 cannot move/);
    // Nekro's 6 infantry have room for 1 aboard and 4 on the carrier one system away at Saudor.
    const nekro = fixture("2026-10-21T21-07-44-470Z-seed2-all.json.gz", 468, 3);
    expect(fired(nekro.state, 3, nekro.played.action, "stranded-ground-forces")).toEqual([]);
  });
});

describe("objective budget", () => {
  test("fires when a secondary spends the influence Sway the Council needs", () => {
    const { state, menu, played } = fixture("2026-10-21T16-10-17-691Z-seed5-p0.json.gz", 261, 0);
    const [warning] = fired(state, 0, played.action, "objective-budget");
    expect(warning).toMatch(/unable to pay for Sway the Council \(needs 8 influence; you would have 2 influence ready/);
    const skip = menu.find((c) => c.text.startsWith("Skip"))!;
    expect(fired(state, 0, skip.action, "objective-budget")).toEqual([]);
  });

  test("does not fire when the spending meets another objective in its place", () => {
    const { state, menu, played } = fixture("2026-10-21T16-10-17-691Z-seed5-p0.json.gz", 292, 0);
    // Dimensional Splicer meets Diversify Research.
    expect(played.text).toMatch(/Dimensional Splicer/);
    expect(fired(state, 0, played.action, "objective-budget")).toEqual([]);
    const other = menu.find((c) => c.text.includes("Neural Motivator"))!;
    expect(fired(state, 0, other.action, "objective-budget")[0]).toMatch(/Negotiate Trade Routes/);
  });
});

describe("empty planet under threat", () => {
  // Seed 2's first player to act lifts both infantry off Maaluuk, its home planet.
  const base = actionPhase(2);
  const seat = base.activePlayer!;
  const home = base.players[seat].home;
  const activate: GameAction = { type: "ACTIVATE_SYSTEM", system: 9 };

  test("does not fire with no one in reach", () => {
    expect(totalUnits(base.planets.Maaluuk.units[seat])).toBeGreaterThan(0);
    expect(fired(base, seat, activate, "empty-planet-threat")).toEqual([]);
  });

  test("fires when another player's carrier can reach the emptied planet", () => {
    const state = structuredClone(base);
    const other = state.seating.find((id) => id !== seat)!;
    const next = adjacentSystems(state, home).find(
      (k) => k !== 9 && state.systems[k].onBoard && state.seating.every((id) => !totalUnits(state.systems[k].space[id])),
    )!;
    state.systems[next].space[other] = { carrier: { count: 1, damaged: 0 } };
    // The bot keeps a garrison once it sees the carrier, so lift what it
    // planned without it, as an agent's own choice might.
    const cargo = bestPlan(base, seat, 9)!.cargo;
    const warning = emptiedPlanetWarning(state, seat, cargo);
    expect(warning).toMatch(
      new RegExp(`leaves Maaluuk with no ground forces, while P${other} \\(1 carrier\\) can reach ${systemRef(state, home)}`),
    );
    expect(warning).toMatch(/anyone who lands there takes the planet/);
    expect(emptiedPlanetWarning(base, seat, cargo)).toBeUndefined();
  });
});

describe("Imperial to the Mecatol Rex holder", () => {
  const base = advance(newGame(1), (s) => s.phase === "strategy");
  const seat = base.activePlayer!;
  const later = base.seating[(base.seating.indexOf(seat) + 1) % base.seating.length];
  const imperial = base.strategyCards.find((c) => strategyKind(c) === "imperial")!;
  const other = base.strategyCards.find((c) => strategyKind(c) !== "imperial")!;
  const pick = (card: string): GameAction => ({ type: "PICK_STRATEGY_CARD", card });
  const held = (holder: number) => {
    const state = structuredClone(base);
    state.planets[MECATOL_REX].controller = holder;
    return state;
  };

  test("fires when a pick leaves Imperial to a holder yet to pick", () => {
    const [warning] = fired(held(later), seat, pick(other), "imperial-to-mecatol-holder");
    expect(warning).toMatch(new RegExp(`P${later} .* holds Mecatol Rex and has yet to pick`));
  });

  test("does not fire for taking Imperial, holding Mecatol, or a holder who has picked", () => {
    expect(fired(held(later), seat, pick(imperial), "imperial-to-mecatol-holder")).toEqual([]);
    expect(fired(held(seat), seat, pick(other), "imperial-to-mecatol-holder")).toEqual([]);
    expect(fired(base, seat, pick(other), "imperial-to-mecatol-holder")).toEqual([]);
    const picked = held(later);
    picked.players[later].strategyCards = [{ id: other, exhausted: false }];
    expect(fired(picked, seat, pick(other), "imperial-to-mecatol-holder")).toEqual([]);
  });
});

describe("early stall", () => {
  const base = actionPhase(1);
  const seat = base.activePlayer!;
  const key = Object.values(base.systems).find(
    (s) => s.onBoard && totalUnits(s.space[seat]) === 0 && isStall(base, seat, s.key),
  )!.key;
  const stall: GameAction = { type: "ACTIVATE_SYSTEM", system: key };

  test("fires for a do-nothing activation in the first three rounds", () => {
    expect(fired(base, seat, stall, "early-stall")[0]).toMatch(/is a stall:.* In round 1/);
  });

  test("does not fire later, or for a move that does something", () => {
    expect(fired({ ...base, round: 4 }, seat, stall, "early-stall")).toEqual([]);
    expect(fired(base, seat, { type: "ACTIVATE_SYSTEM", system: base.players[seat].home }, "early-stall")).toEqual([]);
  });
});

describe("gravity rift cargo", () => {
  test("fires for ground forces carried through a rift with a way around", () => {
    const { state, menu, played } = fixture("2026-10-21T21-07-44-470Z-seed2-all.json.gz", 477, 4);
    const [warning] = fired(state, 4, played.action, "gravity-rift-cargo");
    expect(warning).toMatch(
      /carries 1 ground force from #51 through the gravity rift at #41 .* takes 3 moves, one turn more at your ships' move of 2/,
    );
    const others = menu.filter((c) => c !== played && !c.text.includes("gravity rift"));
    for (const option of others) expect(fired(state, 4, option.action, "gravity-rift-cargo")).toEqual([]);
  });

  test("does not fire when the way around takes more than one more turn", () => {
    // Round 1, Jol-Nar's move-1 carriers can reach #37 only through the rift
    // at #41; going around takes 3 moves, three turns at move 1.
    const { state, played } = fixture("2026-10-22T13-31-37-796Z-seed4-all.json.gz", 60, 3);
    expect(played.text).toContain("via the gravity rift");
    expect(fired(state, 3, played.action, "gravity-rift-cargo")).toEqual([]);
  });
});

describe("unpaid deal debt", () => {
  // Round 4, Letnev passes owing Jol-Nar the trade good of an X-1 refresh,
  // with 2 commodities and Jol-Nar a neighbour.
  const FILE = "2026-10-22T17-45-40-256Z-seed1-all.json.gz";

  test("fires when passing leaves a payable debt due this round unpaid", () => {
    const { state, played, talk } = fixture(FILE, 366, 3);
    expect(played.action.type).toBe("PASS");
    const [warning] = runChecks(state, 3, played.action, ["unpaid-deal-debt"], talk).map((f) => f.warning);
    expect(warning).toMatch(/^You owe P2 .* 1 trade good under deal #2, due by the end of this round, and can pay it now/);
  });

  test("stays quiet for other moves, without the table, or once nothing is owed", () => {
    const { state, played, menu, talk } = fixture(FILE, 366, 3);
    for (const option of menu.filter((c) => c.action.type !== "PASS")) {
      expect(runChecks(state, 3, option.action, ["unpaid-deal-debt"], talk)).toEqual([]);
    }
    expect(runChecks(state, 3, played.action, ["unpaid-deal-debt"])).toEqual([]);
    const paid = talk.deals.find((d) => d.id === 2)!;
    paid.paid = 1;
    expect(runChecks(state, 3, played.action, ["unpaid-deal-debt"], talk)).toEqual([]);
  });
});
