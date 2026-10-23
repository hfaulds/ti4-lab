import { describe, expect, test } from "vitest";
import { GameState } from "../types";
import { openPrompts } from "../engine/helpers";
import { play, testGame } from "../engine/testing";
import { applyAction } from "../engine/index";
import { componentActions } from "../engine/reactions";
import { agentBoundaryProblem, agentToMove, buildMenu, playAgentGame } from "./harness";
import { componentChoices, describeComponent, describeMoment } from "./choices";
import { TableTalk } from "./talk";
import { FirstCandidatePolicy } from "./policy";
import { scriptedMove } from "./scriptedBot";
import { setupFor } from "./setups";

const newGame = (seed: number) => testGame({ seed, ...setupFor(seed) });

/** Every state of a bot game up to its end, with the move that left it. */
function botGame(seed: number) {
  let state = newGame(seed);
  const states: GameState[] = [];
  for (let i = 0; i < 20000 && state.phase !== "finished"; i++) {
    states.push(state);
    const move = scriptedMove(state)!;
    state = play(state, move.player, move.action);
  }
  return states;
}

const states = botGame(5);
const openKind = (s: GameState) => openPrompts(s)[0]?.kind;

describe("reactions and votes", () => {
  test("go to the agent only when it has more than one thing to do", () => {
    let routed = 0;
    for (const state of states.filter((s) => openKind(s) === "window")) {
      const [prompt] = openPrompts(state);
      const menu = buildMenu(state, prompt.player);
      expect(agentToMove(state, [prompt.player])).toBe(menu.length > 1 ? prompt.player : undefined);
      if (menu.length > 1) routed++;
    }
    expect(routed).toBeGreaterThan(5);

    // With nothing left to use, a window is the bot's to pass.
    const window = states.find(
      (s) => openKind(s) === "window" && agentToMove(s, [openPrompts(s)[0].player]) !== undefined,
    )!;
    const emptied = structuredClone(window);
    const [prompt] = openPrompts(emptied);
    if (prompt.kind === "window") prompt.options = [];
    expect(agentToMove(emptied, [prompt.player])).toBe(undefined);
  });

  test("menus put the bot's choice first, then Pass, then each usable play", () => {
    for (const state of states.filter((s) => openKind(s) === "window")) {
      const [prompt] = openPrompts(state);
      const menu = buildMenu(state, prompt.player);
      if (menu.length < 2) continue;
      expect(menu[0].action).toEqual(scriptedMove(state)!.action);
      expect(menu.some((c) => c.action.type === "PASS_WINDOW")).toBe(true);
      for (const c of menu.filter((c) => c.action.type !== "PASS_WINDOW")) {
        expect(c.text).toMatch(/^Play .+: \S/);
      }
      expect(describeMoment(state, prompt.player)).toMatch(/Reaction window/);
    }
  });

  test("vote menus offer abstaining first and votes for real outcomes", () => {
    const votes = states.filter((s) => openKind(s) === "vote");
    expect(votes.length).toBeGreaterThan(0);
    let offered = 0;
    for (const state of votes) {
      const [prompt] = openPrompts(state);
      const menu = buildMenu(state, prompt.player);
      expect(menu[0].action).toEqual({ type: "CAST_VOTES", planets: [] });
      expect(menu[0].text).toMatch(/^Abstain/);
      for (const c of menu.slice(1)) {
        if (c.action.type !== "CAST_VOTES") throw new Error("Not a vote.");
        expect(c.action.outcome).toBeDefined();
        expect(c.action.planets.length).toBeGreaterThan(0);
        expect(c.text).toMatch(/^Vote with \d+ votes, exhausting .+ stay exhausted through the next round/);
        offered++;
      }
      const moment = describeMoment(state, prompt.player);
      expect(moment).toContain(`Agenda ${state.agenda!.number} of 2`);
      expect(moment).toMatch(/speaker \(P\d\) chooses/);
    }
    expect(offered).toBeGreaterThan(0);
  });

  test("tie-breaks offer the speaker each outcome, the bot's first", () => {
    const ties = states.filter((s) => openKind(s) === "breakTie");
    expect(ties.length).toBeGreaterThan(0);
    for (const state of ties) {
      const [prompt] = openPrompts(state);
      const menu = buildMenu(state, prompt.player);
      expect(menu[0].action).toEqual(scriptedMove(state)!.action);
      if (prompt.kind !== "breakTie") throw new Error("Not a tie.");
      expect(menu.length).toBe(Math.min(new Set(prompt.outcomes).size, 12));
      expect(menu.every((c) => c.action.type === "BREAK_TIE")).toBe(true);
    }
  });

  test(
    "an agent at every seat that takes the first option plays the bot's whole game",
    async () => {
      const log = await playAgentGame({
        state: newGame(5),
        agentSeats: [0, 1, 2, 3, 4, 5],
        policy: new FirstCandidatePolicy(),
      });
      let state = newGame(5);
      const talk = new TableTalk([0, 1, 2, 3, 4, 5]);
      const scripted = [];
      for (let i = 0; state.phase !== "finished"; i++) {
        talk.move = i;
        const move = scriptedMove(state, talk)!;
        scripted.push({ player: move.player, action: move.action });
        talk.observe(state, move.player, move.action);
        state = play(state, move.player, move.action);
        talk.settle(state);
      }
      expect(log.result.phase).toBe("finished");
      expect(log.actions).toEqual(scripted);
      expect(log.decisions.filter((d) => d.fallback)).toEqual([]);
      const prompts = log.decisions.map((d) => d.menu[0].text);
      expect(prompts.some((t) => t.startsWith("Abstain"))).toBe(true);
      expect(log.decisions.some((d) => d.menu.some((m) => m.text.startsWith("Pass: ")))).toBe(true);
    },
    300_000,
  );
});

describe("component actions", () => {
  test("in a Prophecy of Kings game, every play offered on a turn is legal, leaders' among them", () => {
    let state = testGame({ seed: 7, expansions: ["pok"], ...setupFor(7) });
    const kinds = new Set<string>();
    for (let i = 0; i < 3000 && state.round <= 3; i++) {
      const seat = state.activePlayer;
      if (
        seat !== undefined &&
        state.phase === "action" &&
        !state.tactical &&
        state.actionsThisTurn === 0 &&
        openPrompts(state).length === 0 &&
        state.transactions.length === 0
      ) {
        const plays = componentChoices(state, seat);
        expect(plays.length).toBeLessThanOrEqual(componentActions(state, seat).length * 4);
        for (const action of plays) {
          expect(agentBoundaryProblem(state, seat, action)).toBeUndefined();
          expect(applyAction(state, seat, action).ok).toBe(true);
          kinds.add(action.type === "USE_ABILITY" ? (action.source ?? "ability") : action.type);
          expect(describeComponent(state, seat, action)).toMatch(/^Play .+ as your action/);
        }
      }
      const move = scriptedMove(state)!;
      state = play(state, move.player, move.action);
    }
    expect(kinds.has("leader")).toBe(true);
  });
});
