import { describe, expect, test } from "vitest";
import OpenAI from "openai";
import { GameAction } from "../actions";
import { GameState } from "../types";
import { applyAction } from "../engine/index";
import { play, testGame } from "../engine/testing";
import { agentBoundaryProblem, agentToMove, buildMenu, checkCustomAction, playAgentGame } from "./harness";
import { actionKey, keepsEverything } from "./moves";
import { ChatPolicy, Decision, DecisionRequest, noUsage, Policy } from "./policy";
import { scriptedMove } from "./scriptedBot";
import { setupFor } from "./setups";
import { parseChoose } from "./tools";

const newGame = (seed: number) => testGame({ seed, ...setupFor(seed) });

const answer = (label: string | undefined, extra: Partial<Decision> = {}): Decision => ({
  label,
  rationale: "Testing.",
  planNote: "",
  citations: [],
  steps: [],
  usage: noUsage(),
  ...extra,
});

describe("movement and landing menus", () => {
  test("put the planner's move first, then distinct legal variants that lose nothing", () => {
    let state = newGame(1);
    let movement = 0;
    let landing = 0;
    for (let i = 0; i < 1500 && state.round <= 2; i++) {
      const tactical = state.tactical;
      const seat = agentToMove(state, state.seating);
      if (seat !== undefined && tactical && (tactical.step === "movement" || tactical.step === "commit")) {
        const menu = buildMenu(state, seat);
        expect(menu[0].action).toEqual(scriptedMove(state)!.action);
        expect(new Set(menu.map((c) => actionKey(c.action))).size).toBe(menu.length);
        for (const [n, { action }] of menu.entries()) {
          expect(applyAction(state, seat, action).ok).toBe(true);
          expect(agentBoundaryProblem(state, seat, action)).toBeUndefined();
          if (n > 0 && action.type === "MOVE_SHIPS") expect(keepsEverything(state, seat, action)).toBe(true);
        }
        if (menu.length > 1 && tactical.step === "movement") movement++;
        if (menu.length > 1 && tactical.step === "commit") landing++;
      }
      const move = scriptedMove(state)!;
      state = play(state, move.player, move.action);
    }
    expect(movement).toBeGreaterThan(0);
    expect(landing).toBeGreaterThan(0);
  });
});

describe("repositioning", () => {
  test("is one menu option, then a choice of move, played when the ships move", async () => {
    let asked = 0;
    // Repositions whenever it can, with the last move offered.
    const mover: Policy = {
      name: "mover",
      async decide(request: DecisionRequest) {
        const option = request.menu.find((m) => m.text.startsWith("Reposition:"));
        if (option) return answer(option.label);
        if (request.turn.includes("You chose to reposition")) {
          asked++;
          return answer(request.menu.at(-1)!.label);
        }
        return answer(request.menu[0].label);
      },
    };
    const log = await playAgentGame({
      state: newGame(1),
      agentSeats: [0, 1, 2, 3, 4, 5],
      policy: mover,
      until: (s) => s.round > 2,
    });
    const moved = log.decisions.filter((d) => d.reposition);
    expect(moved.length).toBeGreaterThan(0);
    expect(asked).toBe(moved.filter((d) => d.reposition!.menu.length > 1).length);
    for (const decision of moved) {
      expect(decision.menu.filter((m) => m.text.startsWith("Reposition:"))).toHaveLength(1);
      expect(log.actions[decision.move].action.type).toBe("ACTIVATE_SYSTEM");
      // Once the activation's windows close, its ships move as chosen.
      const next = log.decisions.find(
        (d) => d.player === decision.player && d.move > decision.move && log.actions[d.move].action.type === "MOVE_SHIPS",
      )!;
      expect(next.rationale).toBe("Carries out the reposition chosen with the activation.");
      const played = log.actions[next.move].action;
      expect(played.type === "MOVE_SHIPS" && played.moves.length).toBeGreaterThan(0);
    }
    expect(log.decisions.every((d) => !d.fallback)).toBe(true);
  });
});

describe("free-form moves", () => {
  test("are read with tile numbers and checked like menu moves", () => {
    let state = newGame(2);
    for (let i = 0; i < 2000 && !(state.phase === "action" && state.prompts.length === 0); i++) {
      const move = scriptedMove(state)!;
      state = play(state, move.player, move.action);
    }
    const seat = state.activePlayer!;
    const free = Object.values(state.systems).find(
      (s) => s.onBoard && applyAction(state, seat, { type: "ACTIVATE_SYSTEM", system: s.key }).ok,
    )!;
    const checked = checkCustomAction(state, seat, `{"type":"ACTIVATE_SYSTEM","system":"#${free.systemId}"}`);
    expect(checked).toEqual({ ok: true, action: { type: "ACTIVATE_SYSTEM", system: free.key } });
    expect(checkCustomAction(state, seat, "not json")).toMatchObject({ ok: false });
    expect(checkCustomAction(state, seat, { type: "END_TURN" })).toMatchObject({ ok: false });
    expect(checkCustomAction(state, seat, { type: "ADJUST" })).toMatchObject({ ok: false, error: expect.stringContaining("not available") });
  });

  test("choose takes one instead of a candidate", () => {
    expect(parseChoose('{"action":{"type":"PASS"},"rationale":"x","plan_note":""}', ["A"])).toMatchObject({
      ok: true,
      value: { candidate: "", action: { type: "PASS" } },
    });
    expect(parseChoose('{"rationale":"x","plan_note":""}', ["A"]).ok).toBe(false);
  });

  test("an illegal one goes back to the model, which can choose again", async () => {
    const calls = [
      '{"action":"{\\"type\\":\\"END_TURN\\"}","rationale":"x","plan_note":""}',
      '{"action":{"type":"PASS"},"rationale":"Done.","plan_note":""}',
    ];
    let i = 0;
    const client = {
      chat: {
        completions: {
          create: async () => ({
            choices: [
              {
                message: {
                  role: "assistant",
                  content: null,
                  tool_calls: [{ id: `c${i}`, type: "function", function: { name: "choose", arguments: calls[i++] } }],
                },
              },
            ],
            usage: { prompt_tokens: 1, completion_tokens: 1 },
          }),
        },
      },
    } as unknown as Pick<OpenAI, "chat">;
    const policy = new ChatPolicy({ model: "m", apiKey: "k", client });
    const decision = await policy.decide({
      game: "",
      turn: "",
      planNote: "",
      menu: [{ label: "A", text: "Pass" }],
      lookup: () => "",
      custom: (raw) =>
        (raw as GameAction).type === "PASS" || String(raw).includes("PASS")
          ? { ok: true, action: { type: "PASS" } }
          : { ok: false, error: "Not now." },
    });
    expect(decision.custom).toEqual({ type: "PASS" });
    expect(decision.label).toBeUndefined();
    expect(decision.steps.map((s) => s.result)).toEqual(["Error: Not now.", "Move recorded."]);
  });

  test("are played and recorded, and after repeated failures only the menu is accepted", async () => {
    let current: GameState = newGame(3);
    let turns = 0;
    let used = 0;
    let refused = 0;
    // On its first turn, asks for a bad move until refused; on its second, a stall the menu lacks.
    const writer: Policy = {
      name: "writer",
      async decide(request) {
        const turn = current.phase === "action" && !current.tactical && current.prompts.length === 0;
        if (!turn || !request.custom || used > 0) return answer(request.menu[0].label);
        const seat = current.activePlayer!;
        const offered = new Set(buildMenu(current, seat).flatMap((c) => [c.action, ...(c.stalls ?? [])]).map((a) => JSON.stringify(a)));
        const free = Object.values(current.systems).find((s) => {
          const action = { type: "ACTIVATE_SYSTEM" as const, system: s.key };
          return s.onBoard && !offered.has(JSON.stringify(action)) && applyAction(current, seat, action).ok;
        });
        if (!free) return answer(request.menu[0].label);
        if (turns++ === 0) {
          for (let n = 0; n < 3; n++) {
            if (!request.custom({ type: "END_TURN" }).ok) refused++;
          }
          // Even a legal one is refused now: the menu is all that is left.
          const late = request.custom({ type: "ACTIVATE_SYSTEM", system: `#${free.systemId}` });
          expect(late).toMatchObject({ ok: false, error: expect.stringContaining("no longer accepted") });
          return answer(request.menu[0].label);
        }
        const checked = request.custom({ type: "ACTIVATE_SYSTEM", system: `#${free.systemId}` });
        if (!checked.ok) throw new Error(checked.error);
        used++;
        return answer(undefined, { custom: checked.action });
      },
    };
    const log = await playAgentGame({
      state: current,
      agentSeats: [0],
      policy: writer,
      until: (s) => s.round > 1,
      onMove: async (_, after) => {
        current = after;
      },
    });
    expect(refused).toBe(3);
    const custom = log.decisions.filter((d) => d.custom);
    expect(custom).toHaveLength(1);
    expect(custom[0].chosen).toBe("custom");
    expect(custom[0].customText).toMatch(/^Tactical action in/);
    expect(log.actions[custom[0].move].action.type).toBe("ACTIVATE_SYSTEM");
    expect(log.decisions.every((d) => !d.fallback)).toBe(true);
  });
});
