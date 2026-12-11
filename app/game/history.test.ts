import { describe, expect, test } from "vitest";
import { botMove, play, testGame } from "./engine/testing";
import { GameHistory, RecordedMove } from "./history";
import { GameState } from "./types";

/** A bot game of `count` moves, with every state it passed through. */
function botGame(count: number) {
  let state = testGame({ seed: 4 });
  const states: GameState[] = [state];
  const moves: RecordedMove[] = [];
  for (let i = 0; i < count; i++) {
    const move = botMove(state)!;
    state = play(state, move.player, move.action);
    states.push(state);
    moves.push({ ...move, version: state.version });
  }
  return { states, moves };
}

describe("game history", () => {
  test("replaying the moves reaches every state the game passed through", () => {
    const { states, moves } = botGame(300);
    const history = new GameHistory(states[0]);
    history.extend(moves.slice(0, 120));
    history.extend(moves.slice(120));
    for (const state of states) {
      expect(history.stateAt(state.version)).toEqual(state);
    }
    expect(history.stateAt(states[0].version - 1)).toBeUndefined();
  });

  test("a move that no longer follows on is refused", () => {
    const { states, moves } = botGame(5);
    const history = new GameHistory(states[0]);
    expect(() => history.extend([moves[1]])).toThrow(
      /no longer replays|version/,
    );
  });

  test("the timeline lists each move with what it added to the log", () => {
    const { states, moves } = botGame(300);
    const history = new GameHistory(states[0]);
    history.extend(moves);
    const steps = history.timeline(undefined, false);
    expect(steps).toHaveLength(states.length);
    expect(steps[0].version).toBe(states[0].version);
    expect(steps[0].player).toBeUndefined();
    steps.slice(1).forEach((step, i) => {
      expect(step.player).toBe(moves[i].player);
      expect(step.action).toBe(moves[i].action.type);
    });

    const final = states[states.length - 1];
    const written = steps.flatMap((step) => step.events);
    const publicEntries = final.log.filter((entry) => !entry.visibleTo);
    // Everything public in the (capped) log was reported by the move that
    // wrote it, or by the start.
    expect(written.slice(-publicEntries.length)).toEqual(
      publicEntries.map((entry) => entry.text),
    );
  });

  test("moves made while resolving an action group under it", () => {
    const { states, moves } = botGame(300);
    const history = new GameHistory(states[0]);
    history.extend(moves);
    const steps = history.timeline(undefined, true);
    expect(steps[0].section).toBe(steps[0].version);
    steps.forEach((step, i) => {
      const first = steps.find((s) => s.section === step.section)!;
      expect(first.version).toBe(step.section);
      // A section never spans two players' turns.
      expect(step.turn).toBe(first.turn);
      if (i > 0 && ["END_TURN", "PASS"].includes(steps[i - 1].action ?? "")) {
        expect(step.section).toBe(step.version);
      }
    });
    // Another player's secondary sits in the strategic action it answers.
    const secondary = steps.find((s) => s.action === "RESOLVE_SECONDARY");
    expect(secondary).toBeDefined();
    expect(secondary!.player).not.toBe(secondary!.turn);
    expect(
      steps.some(
        (s) =>
          s.section === secondary!.section && s.action === "STRATEGIC_ACTION",
      ),
    ).toBe(true);
  });
});
