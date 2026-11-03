import { describe, expect, test } from "vitest";
import OpenAI from "openai";
import { GameState, Prompt } from "../types";
import { GameAction } from "../actions";
import { objectivesById, strategyCardsById } from "../data";
import { totalUnits } from "../engine/helpers";
import { neighborsOf } from "../engine/board";
import { objectiveStatus } from "../engine/objectives";
import { play, testGame } from "../engine/testing";
import { activationCosts, describeGame, describeTurn } from "./describe";
import {
  agentBoundaryProblem,
  agentToMove,
  BLOCKED,
  buildMenu,
  moveNote,
  playAgentGame,
} from "./harness";
import { TableTalk } from "./talk";
import { readLog, rebuildDecision } from "./evals";
import { describeComponent } from "./choices";
import { ChatPolicy, DecisionRequest, FirstCandidatePolicy, noUsage, Policy } from "./policy";
import { scriptedMove, secondarySkipReason } from "./scriptedBot";
import { setupFor } from "./setups";
import { lookup, parseChoose, parseLessonSearch } from "./tools";

const newGame = (seed: number) => testGame({ seed, ...setupFor(seed) });

/** Plays the scripted bot forward until `until` holds. */
function advance(state: GameState, until: (s: GameState) => boolean) {
  let current = state;
  for (let i = 0; i < 5000 && !until(current); i++) {
    const move = scriptedMove(current)!;
    current = play(current, move.player, move.action);
  }
  return current;
}

describe("agent harness", () => {
  test("an agent that takes the bot's top candidate plays the bot's game", async () => {
    const moves = 400;
    const mirrored: number[] = [];
    const log = await playAgentGame({
      state: newGame(3),
      agentSeats: [0],
      policy: new FirstCandidatePolicy(),
      maxMoves: moves,
      onMove: async (_, after) => {
        mirrored.push(after.version);
      },
    });
    let state = newGame(3);
    const scripted = [];
    // The bots keep the table's deals as the harness's do.
    const talk = new TableTalk([0]);
    for (let i = 0; i < moves; i++) {
      talk.move = i;
      const move = scriptedMove(state, talk)!;
      scripted.push({ player: move.player, action: move.action });
      talk.observe(state, move.player, move.action);
      state = play(state, move.player, move.action);
      talk.settle(state);
    }
    expect(log.actions).toEqual(scripted);
    // Every move is handed on, in order, with the state it produced.
    expect(mirrored).toHaveLength(moves);
    expect(mirrored.at(-1)).toBe(state.version);
    expect(log.decisions.length).toBeGreaterThan(10);
  });

  test("agent decisions are strategy picks, turns and prompts with real choices", () => {
    const state = advance(newGame(2), (s) => s.phase === "action" && s.prompts.length === 0);
    const seat = state.activePlayer!;
    expect(agentToMove(state, [seat])).toBe(seat);
    expect(agentToMove(state, [(seat + 1) % 6])).toBe(undefined);
  });

  test("menus offer legal, labelled moves and nothing blocked", () => {
    let state = newGame(4);
    for (let i = 0; i < 600; i++) {
      const seat = agentToMove(state, state.seating);
      if (seat !== undefined) {
        const menu = buildMenu(state, seat);
        expect(new Set(menu.map((c) => c.label)).size).toBe(menu.length);
        for (const candidate of menu) {
          expect(BLOCKED.has(candidate.action.type)).toBe(false);
          expect(candidate.text.length).toBeGreaterThan(0);
        }
      }
      const move = scriptedMove(state);
      if (!move) break;
      state = play(state, move.player, move.action);
    }
  });

  test("the boundary rejects rule bypasses, manual objectives and asking for hidden cards", () => {
    const state = advance(newGame(5), (s) => s.phase === "action");
    const seat = state.activePlayer!;
    const adjust = {
      type: "ADJUST" as const,
      adjustment: { type: "victoryPoints" as const, player: seat, amount: 10 },
    };
    expect(agentBoundaryProblem(state, seat, adjust)).toMatch(/not available/);

    const manual = Object.keys(objectivesById).find(
      (o) => objectiveStatus(state, seat, o).met === "manual",
    )!;
    expect(
      agentBoundaryProblem(state, seat, { type: "SCORE_OBJECTIVE", objective: manual }),
    ).toMatch(/cannot check/);

    // Any note may be offered; another player's hidden action cards may not be asked for.
    const note = state.players[seat].promissoryNotes[0];
    const other = (seat + 1) % 6;
    expect(
      agentBoundaryProblem(state, seat, {
        type: "PROPOSE_TRANSACTION",
        to: other,
        give: { promissoryNotes: [note] },
        receive: {},
      }),
    ).toBeUndefined();
    expect(
      agentBoundaryProblem(state, seat, {
        type: "PROPOSE_TRANSACTION",
        to: other,
        give: {},
        receive: { actionCards: ["sabotage"] },
      }),
    ).toMatch(/hand is hidden/);
  });

  test("the turn description shows no other player's hidden cards", () => {
    const state = advance(newGame(6), (s) => s.round === 2 && s.phase === "action");
    const seat = state.seating[0];
    const text = describeTurn(state, seat);
    for (const other of state.seating.filter((id) => id !== seat)) {
      for (const secret of state.players[other].secretObjectives) {
        if (state.players[seat].secretObjectives.includes(secret)) continue;
        expect(text).not.toContain(objectivesById[secret].name);
      }
    }
    for (const secret of state.players[seat].secretObjectives) {
      expect(text).toContain(objectivesById[secret].name);
    }
  });
});

describe("building", () => {
  test("the agent chooses what to build, the bot's build first", async () => {
    const log = await playAgentGame({
      state: newGame(3),
      agentSeats: [0],
      policy: new FirstCandidatePolicy(),
      until: (s) => s.round > 2,
    });
    const builds = log.decisions.filter(
      (d) => !d.forced && d.menu.some((m) => m.text.startsWith("Build ")),
    );
    expect(builds.length).toBeGreaterThan(0);
    for (const decision of builds) {
      expect(decision.menu.every((m) => m.text.startsWith("Build"))).toBe(true);
      expect(decision.menu.length).toBeGreaterThan(1);
    }
  });
});

describe("planning", () => {
  test("does not happen before answering a trade, which is not a turn of the agent's own", async () => {
    // A bot's turn, with a neighbour to trade with; it offers that neighbour an even swap.
    let state = newGame(3);
    for (let i = 0; i < 3000; i++) {
      const p = state.activePlayer;
      const ready = state.phase === "action" && state.prompts.length === 0 && state.transactions.length === 0 &&
        !state.tactical && state.actionsThisTurn === 0 && p !== undefined && neighborsOf(state, p).length > 0;
      if (ready) break;
      const move = scriptedMove(state)!;
      state = play(state, move.player, move.action);
    }
    const from = state.activePlayer!;
    const to = neighborsOf(state, from)[0];
    state = structuredClone(state);
    state.players[from].commodities = 2;
    state.players[to].commodities = 2;
    state = play(state, from, { type: "PROPOSE_TRANSACTION", to, give: { commodities: 2 }, receive: { commodities: 2 } });
    let plans = 0;
    const answerer: Policy = {
      name: "answerer",
      async plan() {
        plans++;
        return { text: "x".repeat(300), citations: [], steps: [], usage: noUsage() };
      },
      async decide(req) {
        return { label: req.menu[0].label, rationale: "First.", planNote: "", citations: [], steps: [], usage: noUsage() };
      },
    };
    const log = await playAgentGame({ state, agentSeats: [to], policy: answerer, planning: true, until: (s) => s.transactions.length === 0 });
    expect(log.decisions[0].menu.map((m) => m.text.split(" ")[0])).toEqual(expect.arrayContaining(["Accept", "Decline"]));
    expect(plans).toBe(0);
  });

  test("happens before each of the agent's own turns, and its plan is the note", async () => {
    const planned: string[] = [];
    let plans = 0;
    const planner: Policy = {
      name: "planner",
      async plan(req) {
        plans++;
        planned.push(req.menu[0].text);
        // Every third plan is a non-answer, which must not replace the last plan.
        const text = plans % 3 === 0 ? "See the plan above." : `Plan ${plans}: ${"keep influence ready for Sway the Council. ".repeat(6)}`;
        return { text, citations: [], steps: [], usage: noUsage() };
      },
      async decide(req) {
        return { label: req.menu[0].label, rationale: "First.", planNote: "ignored", citations: [], steps: [], usage: noUsage() };
      },
    };
    const log = await playAgentGame({
      state: newGame(3),
      agentSeats: [0],
      policy: planner,
      planning: true,
      until: (s) => s.round > 1,
    });
    const own = log.decisions.filter((d) => !d.forced && (d.phase === "strategy" || d.steps.some((s) => s.tool === "plan")));
    expect(plans).toBeGreaterThan(3);
    // Every note in force is a real plan, never the non-answer.
    expect(log.decisions.every((d) => !d.planNote.startsWith("See the plan above"))).toBe(true);
    // Secondaries, builds and answers to trades are not own turns, so they are not planned.
    expect(planned.every((text) => !text.startsWith("Use the secondary") && !text.startsWith("Build"))).toBe(true);

    for (const decision of own.filter((d) => d.steps.some((s) => s.tool === "plan"))) {
      expect(decision.planNote).toMatch(/^Plan \d+: /);
    }
  });

  test("happens once a turn, not again after a trade offered in it", async () => {
    // Every decision offers a trade when it can, so a turn has several decisions.
    const turns: string[] = [];
    const trader: Policy = {
      name: "trader",
      async plan(req) {
        turns.push(req.turn.split("\n")[0]);
        return { text: "x".repeat(300), citations: [], steps: [], usage: noUsage() };
      },
      async decide(req) {
        const offer = req.menu.find((m) => m.text.startsWith("Offer"));
        return { label: (offer ?? req.menu[0]).label, rationale: "Trade first.", planNote: "", citations: [], steps: [], usage: noUsage() };
      },
    };
    // On seed 3, P3 has neighbours to offer trades to in rounds 1 and 2.
    const log = await playAgentGame({ state: newGame(3), agentSeats: [3], policy: trader, planning: true, until: (s) => s.round > 2 });
    const offered = log.decisions.filter((d) => d.menu.find((m) => m.label === d.chosen)?.text.startsWith("Offer"));
    expect(offered.length).toBeGreaterThan(0);
    // Between two plans someone else took a turn, or the phase or round changed:
    // answering the agent's trade does not count.
    const planned = log.decisions.filter((d) => d.steps.some((s) => s.tool === "plan"));
    expect(planned.length).toBeGreaterThan(2);
    for (const [prev, next] of planned.slice(1).map((d, i) => [planned[i], d] as const)) {
      const between = log.actions.slice(prev.move + 1, next.move);
      const others = between.some((a) => a.player !== 3 && a.action.type !== "ANSWER_TRANSACTION");
      expect(others || prev.phase !== next.phase || prev.round !== next.round).toBe(true);
    }
  }, 60_000);
});

describe("garrisons", () => {
  test("a home with one infantry on each planet can still send them out on a carrier", () => {
    // Round 1, seed 1: Jol-Nar's second action, enemy ships near its home.
    // The bot keeps one infantry on each home planet, which left only empty carriers on the menu.
    const log = readLog("evals/fixtures/2026-11-02T20-28-27-505Z-seed1-all.json.gz");
    const { state, menu } = rebuildDecision(log, 55, 2);
    for (const target of ["#33 Corneeq / Resculon", "#34 Centauri / Gral"]) {
      const option = menu.find((c) => c.text.startsWith(`Tactical action in ${target}`));
      expect(option?.text).toContain("carrying 2 ground forces (from Nar, Jol); leaves Nar and Jol with no ground forces");
      // And the movement step offers that move.
      const activated = play(state, 2, option!.action);
      expect(buildMenu(activated, 2).some((c) => c.text.includes("carrying 2 ground forces (from Nar, Jol)"))).toBe(true);
    }
  });
});

describe("trade offers", () => {
  test("the menu stops offering trades to a player who has declined enough this round", () => {
    // Seed 3's P3 offers trades in round 1 (see planning, above).
    let state = newGame(3);
    const talk = new TableTalk([3]);
    const offerIn = (menu: { text: string; action: { type: string } }[]) =>
      menu.find((c) => c.action.type === "PROPOSE_TRANSACTION" && c.text.startsWith("Offer") && !c.text.includes("points swap"));
    for (let i = 0; i < 3000 && !(agentToMove(state, [3]) === 3 && offerIn(buildMenu(state, 3, talk))); i++) {
      const move = scriptedMove(state, talk)!;
      talk.observe(state, move.player, move.action);
      state = play(state, move.player, move.action);
      talk.settle(state);
    }
    const offer = offerIn(buildMenu(state, 3, talk))!.action as Extract<GameAction, { type: "PROPOSE_TRANSACTION" }>;
    for (let declined = 0; declined < 2; declined++) {
      expect(buildMenu(state, 3, talk).some((c) => c.action.type === "PROPOSE_TRANSACTION" && (c.action as typeof offer).to === offer.to)).toBe(true);
      state = play(state, 3, offer);
      const answer: GameAction = { type: "ANSWER_TRANSACTION", transaction: state.transactions[0].id, accept: false };
      talk.observe(state, offer.to, answer);
      state = play(state, offer.to, answer);
      talk.settle(state);
    }
    expect(buildMenu(state, 3, talk).some((c) => c.action.type === "PROPOSE_TRANSACTION" && (c.action as typeof offer).to === offer.to)).toBe(false);
  });
});

describe("asking ahead", () => {
  test("asks agents with prompts open at once together, and plays the same game", async () => {
    let inFlight = 0;
    let most = 0;
    const slow: Policy = {
      name: "slow-first",
      async decide(req) {
        inFlight++;
        most = Math.max(most, inFlight);
        await new Promise((r) => setTimeout(r, 1));
        inFlight--;
        return { label: req.menu[0].label, rationale: "First.", planNote: "", citations: [], steps: [], usage: noUsage() };
      },
    };
    const seats = [0, 1, 2, 3, 4, 5] as const;
    const until = (s: GameState) => s.round > 1;
    const together = await playAgentGame({ state: newGame(3), agentSeats: [...seats], policy: slow, until });
    const alone = await playAgentGame({ state: newGame(3), agentSeats: [...seats], policy: slow, until, parallel: false });
    expect(together.actions).toEqual(alone.actions);
    expect(together.decisions.some((d) => d.askedAhead)).toBe(true);
    expect(alone.decisions.some((d) => d.askedAhead)).toBe(false);
    expect(most).toBeGreaterThan(1);
  }, 60_000);
});

describe("outages", () => {
  test("are waited out, and a model without a usable answer is asked until it gives one", async () => {
    let calls = 0;
    let waits = 0;
    // Fails twice like a sleeping laptop, then answers with no usable label
    // five times running, then answers.
    const flaky: Policy = {
      name: "flaky",
      async decide(req) {
        calls++;
        if (calls <= 2) throw new TypeError("fetch failed");
        const label = calls <= 7 ? "Z" : req.menu[0].label;
        return { label, rationale: "", planNote: "", citations: [], steps: [], usage: noUsage() };
      },
    };
    const log = await playAgentGame({
      state: newGame(3),
      agentSeats: [0],
      policy: flaky,
      firstWaitMs: 1,
      onWait: () => waits++,
      until: (s) => s.phase === "action",
    });
    // Two outages, then two quick tries and three waits for the unusable answers.
    expect(waits).toBe(2 + 3);
    expect(log.decisions.filter((d) => !d.forced).every((d) => !d.fallback)).toBe(true);
  });

  test("a usage limit is waited out, not handed to the bot", async () => {
    let calls = 0;
    let waits = 0;
    // The subscription's limit, reported as the answer's error, for a while.
    const limited: Policy = {
      name: "limited",
      async decide(req) {
        calls++;
        if (calls <= 4) {
          const error = "Error: Claude Code returned an error result: You've hit your session limit · resets 6pm";
          return { label: undefined, rationale: "", planNote: "", citations: [], steps: [], usage: noUsage(), error };
        }
        return { label: req.menu[0].label, rationale: "", planNote: "", citations: [], steps: [], usage: noUsage() };
      },
    };
    const log = await playAgentGame({
      state: newGame(3),
      agentSeats: [0],
      policy: limited,
      firstWaitMs: 1,
      onWait: () => waits++,
      until: (s) => s.phase === "action",
    });
    expect(waits).toBe(4);
    expect(log.decisions.filter((d) => !d.forced).every((d) => !d.fallback)).toBe(true);
  });
});

describe("stalling", () => {
  test("is one menu option, then a choice of where", async () => {
    let asked = 0;
    // Stalls whenever it can, in the last place offered.
    const staller: Policy = {
      name: "staller",
      async decide(request) {
        const stall = request.menu.find((m) => m.text.startsWith("Stall:"));
        const where = request.menu.at(-1)!;
        if (request.menu.every((m) => m.text.startsWith("Stall in"))) asked++;
        return {
          label: stall?.label ?? (asked ? where.label : request.menu[0].label),
          rationale: "Stalling.",
          planNote: "",
          citations: [],
          steps: [],
          usage: noUsage(),
        };
      },
    };
    const log = await playAgentGame({
      state: newGame(3),
      agentSeats: [0],
      policy: staller,
      until: (s) => s.round > 1,
    });
    const stalled = log.decisions.filter((d) => d.stall);
    expect(stalled.length).toBeGreaterThan(0);
    for (const decision of stalled) {
      expect(decision.menu.filter((m) => m.text.startsWith("Stall:"))).toHaveLength(1);
      expect(decision.stall!.menu.length).toBeGreaterThan(1);
      expect(decision.stall!.chosen).toBe(decision.stall!.menu.at(-1)!.label);
    }
    expect(asked).toBe(stalled.length);
  });
});

describe("component actions", () => {
  /** Seat 0 at the start of its first action-phase turn, holding these action cards. */
  const holding = (cards: string[]) => {
    const state = structuredClone(
      advance(newGame(3), (s) => s.phase === "action" && s.activePlayer === 0 && s.prompts.length === 0),
    );
    state.players[0].actionCards = cards;
    return state;
  };

  test("every card the seat can play is offered, as one option leading to a choice of which", () => {
    const state = holding(["plague", "insub", "spy", "mining_initiative"]);
    const menu = buildMenu(state, 0);
    expect(menu[0].action).toEqual(scriptedMove(state)!.action);
    const grouped = menu.filter((m) => m.components);
    expect(grouped).toHaveLength(1);
    expect(grouped[0].text).toMatch(/^Use a card or ability as your action/);
    const plays = [...menu.map((m) => m.action), ...grouped[0].components!];
    const cards = new Set(plays.flatMap((a) => (a.type === "PLAY_ACTION_CARD" ? [a.card] : [])));
    expect([...cards].sort()).toEqual(["insub", "mining_initiative", "plague", "spy"]);
    for (const action of grouped[0].components!) {
      expect(agentBoundaryProblem(state, 0, action)).toBeUndefined();
      expect(play(state, 0, action)).toBeDefined();
      // None of them is already on the main menu.
      expect(menu.some((m) => !m.components && JSON.stringify(m.action) === JSON.stringify(action))).toBe(false);
    }
  });

  test("each play says what it is, whom it targets and what the card does", () => {
    const state = holding(["spy"]);
    const [spy] = buildMenu(state, 0).find((m) => m.components)!.components!;
    expect(describeComponent(state, 0, spy)).toMatch(
      /^Play Spy \(action card\) as your action targeting P\d .*: Choose 1 player/,
    );
  });

  test("the agent chooses which play in a second menu, and the log keeps it", async () => {
    const state = holding(["plague", "insub", "spy", "mining_initiative"]);
    let asked = 0;
    // Takes the component action option whenever offered, and the last play listed.
    const player: Policy = {
      name: "card player",
      async decide(request) {
        const use = request.menu.find((m) => m.text.startsWith("Use a card or ability"));
        const second = request.menu.every((m) => m.text.startsWith("Play "));
        if (second) asked++;
        return {
          label: (use ?? (second ? request.menu.at(-1)! : request.menu[0])).label,
          rationale: "Playing a card.",
          planNote: "",
          citations: [],
          steps: [],
          usage: noUsage(),
        };
      },
    };
    const log = await playAgentGame({ state, agentSeats: [0], policy: player, until: (s) => s.round > 1 });
    const used = log.decisions.filter((d) => d.component);
    expect(used.length).toBeGreaterThan(0);
    expect(asked).toBe(used.length);
    for (const decision of used) {
      expect(decision.component!.chosen).toBe(decision.component!.menu.at(-1)!.label);
      expect(moveNote(decision)!.chosen).toMatch(/Chose: Play /);
    }
  });
});

describe("strategy card primaries", () => {
  test("offer other ways to play each card after the planner's own, all legal", () => {
    let state = newGame(4);
    const variants = new Map<string, number>();
    for (let i = 0; i < 3000 && state.round <= 3; i++) {
      const seat = state.activePlayer;
      const ownTurn =
        seat !== undefined &&
        state.phase === "action" &&
        !state.tactical &&
        state.actionsThisTurn === 0 &&
        state.prompts.length === 0 &&
        state.transactions.length === 0;
      if (ownTurn) {
        const menu = buildMenu(state, seat);
        expect(menu[0].action).toEqual(scriptedMove(state)!.action);
        const primaries = menu.flatMap((m, at) => (m.action.type === "STRATEGIC_ACTION" ? [{ at, action: m.action }] : []));
        // The ways to play a card sit together on the menu.
        if (primaries.length > 0) expect(primaries.at(-1)!.at - primaries[0].at).toBe(primaries.length - 1);
        for (const { action } of primaries) {
          expect(play(state, seat, action)).toBeDefined();
          if (action.type === "STRATEGIC_ACTION") {
            variants.set(action.payload.card, Math.max(variants.get(action.payload.card) ?? 0, primaries.length));
          }
        }
      }
      const move = scriptedMove(state)!;
      state = play(state, move.player, move.action);
    }
    // The planner offers two or three; the menu offers more for most cards.
    expect([...variants.values()].filter((n) => n > 3).length).toBeGreaterThanOrEqual(4);
  });
});

describe("activation costs", () => {
  test("say when activating returns Support for the Throne", () => {
    const state = structuredClone(advance(newGame(3), (s) => s.phase === "action" && s.activePlayer === 0 && s.prompts.length === 0));
    const giver = state.seating.find((id) => id !== 0)!;
    state.players[0].promissoryNotesInPlay.push({ id: "sftt", owner: giver });
    const costs = activationCosts(state, 0, state.players[giver].home);
    expect(costs).toContain(`returns Support for the Throne to P${giver}, losing its victory point`);
    // A system holding no one's units costs nothing.
    const empty = Object.values(state.systems).find(
      (s) => s.onBoard && s.planets.length === 0 && state.seating.every((id) => totalUnits(s.space[id]) === 0),
    )!;
    expect(activationCosts(state, 0, empty.key)).toEqual([]);
  });
});

describe("skipped secondaries", () => {
  type SecondaryPrompt = Extract<Prompt, { kind: "secondary" }>;
  const secondary = (state: GameState, player: number, card: string): SecondaryPrompt => ({
    id: 999,
    group: 999,
    kind: "secondary",
    player,
    card,
    from: (player + 1) % 6,
  });

  test("offer every affordable use, the bot's choice first", () => {
    const state = advance(newGame(2), (s) => s.phase === "action" && s.prompts.length === 0);
    const seat = state.activePlayer!;
    const politics = state.strategyCards.find((id) => strategyCardsById[id]?.name === "Politics")!;
    const prompt = secondary(state, seat, politics);
    const withPrompt = { ...state, prompts: [prompt] };
    const menu = buildMenu(withPrompt, seat);
    // The bot never uses Politics' secondary, so its choice, Skip, stays first.
    const whose = `of Politics (P${prompt.from} played it)`;
    expect(menu[0].text).toBe(`Skip the secondary ${whose}`);
    expect(menu.map((c) => c.text)).toContain(
      `Use the secondary ${whose}: draw 2 action cards (costs 1 strategy token)`,
    );
  });

  test("say what the player lacked when only skipping is possible", () => {
    const state = structuredClone(advance(newGame(2), (s) => s.phase === "action"));
    const seat = state.activePlayer!;
    const card = (name: string) =>
      state.strategyCards.find((id) => strategyCardsById[id]?.name === name)!;

    state.players[seat].pools.strategy = 0;
    expect(secondarySkipReason(state, seat, secondary(state, seat, card("Technology")))).toBe(
      "You have no strategy token to pay for the Technology secondary.",
    );
    state.players[seat].pools.strategy = 2;
    for (const planet of Object.values(state.planets)) {
      if (planet.controller === seat) planet.exhausted = true;
    }
    state.players[seat].tradeGoods = 0;
    expect(secondarySkipReason(state, seat, secondary(state, seat, card("Technology")))).toBe(
      "Technology's secondary costs 4 resources; you have 0 ready.",
    );
  });

  test("a game's skip-only secondaries all carry their reason", async () => {
    const log = await playAgentGame({
      state: newGame(3),
      agentSeats: [0],
      policy: new FirstCandidatePolicy(),
      maxMoves: 600,
    });
    const skipOnly = log.decisions.filter(
      (d) => d.forced && d.menu[0].text.startsWith("Skip the secondary"),
    );
    expect(skipOnly.length).toBeGreaterThan(0);
    for (const decision of skipOnly) {
      expect(decision.rationale.length).toBeGreaterThan(0);
      expect(moveNote(decision)).toMatchObject({ forced: true, rationale: decision.rationale });
    }
  });
});

describe("lookup", () => {
  test("finds every strategy card in the game, whichever set it comes from", () => {
    const state = newGame(1);
    for (const id of ["Diplomacy", "Construction (4)", "construction", "Leadership"]) {
      expect(lookup(state, { kind: "strategy_card", id })).toMatch(/initiative \d\)\./);
    }
    expect(lookup(state, { kind: "strategy_card", id: "Bureaucracy" })).toMatch(
      /Cards in this game: .*Diplomacy/,
    );
  });

  test("the game block describes the strategy cards in play", () => {
    const text = describeGame(newGame(1), 0);
    expect(text).toMatch(/- Diplomacy \(initiative 2\)\. Primary: .+ Secondary: /);
  });
});

describe("tool arguments", () => {
  test("choose needs a listed candidate and a rationale", () => {
    expect(parseChoose('{"candidate":"b","rationale":"x","plan_note":""}', ["A", "B"])).toMatchObject({
      ok: true,
      value: { candidate: "B" },
    });
    expect(parseChoose('{"candidate":"Z","rationale":"x"}', ["A", "B"]).ok).toBe(false);
    expect(parseChoose('{"candidate":"A"}', ["A"]).ok).toBe(false);
    expect(parseChoose("not json", ["A"]).ok).toBe(false);
  });

  test("a lesson search needs a query", () => {
    expect(parseLessonSearch('{"query":" bare planets "}')).toEqual({ ok: true, value: { query: "bare planets" } });
    expect(parseLessonSearch('{"query":""}')).toEqual({ ok: false, error: "query is required." });
    expect(parseLessonSearch("[]").ok).toBe(false);
  });
});

describe("chat policy", () => {
  type Reply = {
    content?: string;
    calls?: { name: string; args: string }[];
    /** Fail the request with this error instead of replying. */
    fail?: Error;
    /** Never answer, until the request is aborted. */
    hang?: boolean;
  };

  /** A fake chat API that replies with a fixed script and records requests. */
  function fakeClient(replies: Reply[]) {
    const requests: unknown[] = [];
    let i = 0;
    const client = {
      chat: {
        completions: {
          create: async (body: unknown, options?: { signal?: AbortSignal }) => {
            requests.push(JSON.parse(JSON.stringify(body)));
            const reply = replies[Math.min(i++, replies.length - 1)];
            if (reply.fail) throw reply.fail;
            if (reply.hang) {
              await new Promise((_, reject) =>
                options?.signal?.addEventListener("abort", () => reject(options.signal!.reason)),
              );
            }
            return {
              choices: [
                {
                  message: {
                    role: "assistant",
                    content: reply.content ?? null,
                    tool_calls: reply.calls?.map((c, n) => ({
                      id: `call_${i}_${n}`,
                      type: "function",
                      function: { name: c.name, arguments: c.args },
                    })),
                  },
                },
              ],
              usage: {
                prompt_tokens: 100,
                completion_tokens: 10,
                prompt_cache_hit_tokens: 80,
              },
            };
          },
        },
      },
    } as unknown as Pick<OpenAI, "chat">;
    return { client, requests };
  }

  const request: DecisionRequest = {
    game: "GAME",
    turn: "TURN",
    planNote: "",
    menu: [
      { label: "A", text: "Pass" },
      { label: "B", text: "Build" },
    ],
    lookup: (args) => `data for ${args.id}`,
  };

  test("looks things up, then chooses", async () => {
    const { client, requests } = fakeClient([
      { calls: [{ name: "lookup", args: '{"kind":"planet","id":"Lodor"}' }] },
      { calls: [{ name: "choose", args: '{"candidate":"B","rationale":"More ships.","plan_note":"Build up."}' }] },
    ]);
    const policy = new ChatPolicy({ model: "m", apiKey: "k", client });
    const decision = await policy.decide(request);
    expect(decision).toMatchObject({ label: "B", planNote: "Build up." });
    expect(decision.steps.map((s) => s.tool)).toEqual(["lookup", "choose"]);
    expect(decision.steps[0].result).toBe("data for Lodor");
    expect(decision.usage).toMatchObject({ requests: 2, inputTokens: 200, cachedInputTokens: 160 });
    // The system prompt and game block lead every request, so they cache.
    const messages = (requests[1] as { messages: { role: string; content: string }[] }).messages;
    expect(messages.slice(0, 2).map((m) => m.role)).toEqual(["system", "user"]);
    expect(messages[1].content).toBe("GAME");
  });

  test("asks again when the model answers without choosing, then gives up", async () => {
    const { client } = fakeClient([{ content: "I would build." }]);
    const policy = new ChatPolicy({ model: "m", apiKey: "k", client });
    const decision = await policy.decide(request);
    expect(decision.label).toBe(undefined);
    expect(decision.error).toMatch(/No valid choice/);
    expect(decision.usage.requests).toBe(2);
  });

  test("returns invalid arguments to the model as an error", async () => {
    const { client } = fakeClient([
      { calls: [{ name: "choose", args: '{"candidate":"Q","rationale":"?"}' }] },
      { calls: [{ name: "choose", args: '{"candidate":"A","rationale":"Safe.","plan_note":""}' }] },
    ]);
    const policy = new ChatPolicy({ model: "m", apiKey: "k", client });
    const decision = await policy.decide(request);
    expect(decision.label).toBe("A");
    expect(decision.steps[0].result).toMatch(/Error: candidate must be one of A, B/);
  });

  const choose = {
    calls: [{ name: "choose", args: '{"candidate":"A","rationale":"Safe.","plan_note":""}' }],
  };

  test("sends a request again when the connection drops", async () => {
    const { client, requests } = fakeClient([{ fail: new TypeError("terminated") }, choose]);
    const policy = new ChatPolicy({ model: "m", apiKey: "k", client });
    const decision = await policy.decide(request);
    expect(decision.label).toBe("A");
    expect(decision.usage).toMatchObject({ requests: 1, retries: 1 });
    expect(requests).toHaveLength(2);
  });

  test("abandons a request that takes too long, then tries once more", async () => {
    const { client } = fakeClient([{ hang: true }, choose]);
    const policy = new ChatPolicy({ model: "m", apiKey: "k", client, requestTimeoutMs: 20 });
    const decision = await policy.decide(request);
    expect(decision.label).toBe("A");
    expect(decision.usage.retries).toBe(1);

    const stuck = fakeClient([{ hang: true }]);
    const patient = new ChatPolicy({ model: "m", apiKey: "k", client: stuck.client, requestTimeoutMs: 20 });
    await expect(patient.decide(request)).rejects.toThrow();
    expect(stuck.requests).toHaveLength(2);
  });

  test("searches the guides and keeps only citations it was shown", async () => {
    const { client, requests } = fakeClient([
      { calls: [{ name: "search_guides", args: '{"query":"diplo round one","faction":"P1"}' }] },
      {
        calls: [
          {
            name: "choose",
            args: '{"candidate":"B","rationale":"Guide says so.","plan_note":"","citations":["[7-2]","9-9"]}',
          },
        ],
      },
    ]);
    const searches: unknown[] = [];
    const policy = new ChatPolicy({ model: "m", apiKey: "k", client });
    const decision = await policy.decide({
      ...request,
      searchGuides: (args) => {
        searches.push(args);
        return { text: "[7-2] Take Diplomacy.", ids: ["7-2"] };
      },
    });
    expect(searches).toEqual([{ query: "diplo round one", faction: "P1" }]);
    expect(decision.steps[0].result).toBe("[7-2] Take Diplomacy.");
    // "9-9" was never shown, so it is not a citation.
    expect(decision.citations).toEqual(["7-2"]);
    type Body = { tools: { function: { name: string } }[] };
    expect((requests[0] as Body).tools.map((t) => t.function.name)).toEqual([
      "lookup",
      "search_guides",
      "choose",
    ]);
  });

  test("lets the agent cite passages from a briefing", async () => {
    const { client } = fakeClient([
      {
        calls: [
          { name: "choose", args: '{"candidate":"B","rationale":"Per the guide.","plan_note":"","citations":["7-2"]}' },
        ],
      },
    ]);
    const decision = await new ChatPolicy({ model: "m", apiKey: "k", client }).decide({
      ...request,
      briefing: { text: "[7-2] Take Diplomacy.", ids: ["7-2"] },
    });
    expect(decision.citations).toEqual(["7-2"]);
  });

  test("searches lessons when offered and lets the agent cite them", async () => {
    const { client, requests } = fakeClient([
      { calls: [{ name: "search_lessons", args: '{"query":"bare planets"}' }] },
      {
        calls: [
          { name: "choose", args: '{"candidate":"B","rationale":"Per L3.","plan_note":"","citations":["L3","L9"]}' },
        ],
      },
    ]);
    const decision = await new ChatPolicy({ model: "m", apiKey: "k", client }).decide({
      ...request,
      searchLessons: () => ({ text: "[L3] Garrison your planets.", ids: ["L3"] }),
    });
    expect(decision.steps[0].result).toBe("[L3] Garrison your planets.");
    expect(decision.citations).toEqual(["L3"]);
    type Body = { tools: { function: { name: string } }[] };
    expect((requests[0] as Body).tools.map((t) => t.function.name)).toEqual(["lookup", "search_lessons", "choose"]);
  });

  test("a plan can cite lessons it was shown", async () => {
    const { client } = fakeClient([{ content: "Garrison Lodor first [L3], and mind [L9]." }]);
    const plan = await new ChatPolicy({ model: "m", apiKey: "k", client }).plan({
      ...request,
      briefing: { text: "[L3] Garrison your planets.", ids: ["L3"] },
    });
    expect(plan.citations).toEqual(["L3"]);
  });

  test("plans in plain text after looking things up, citing what it was shown", async () => {
    const { client, requests } = fakeClient([
      { calls: [{ name: "search_guides", args: '{"query":"opening"}' }] },
      { content: "Score Sway the Council this round, per [7-2]; ignore [9-9]." },
    ]);
    const plan = await new ChatPolicy({ model: "m", apiKey: "k", client }).plan({
      ...request,
      searchGuides: () => ({ text: "[7-2] Take Diplomacy.", ids: ["7-2"] }),
    });
    expect(plan.text).toBe("Score Sway the Council this round, per [7-2]; ignore [9-9].");
    expect(plan.citations).toEqual(["7-2"]);
    type Body = { tools?: { function: { name: string } }[] };
    // Planning offers lookups and searches, never choose.
    expect((requests[0] as Body).tools!.map((t) => t.function.name)).toEqual(["lookup", "search_guides"]);
  });

  test("offers no guide search without a knowledge base", async () => {
    const { client, requests } = fakeClient([choose]);
    await new ChatPolicy({ model: "m", apiKey: "k", client }).decide(request);
    type Body = { tools: { function: { name: string } }[] };
    expect((requests[0] as Body).tools.map((t) => t.function.name)).toEqual(["lookup", "choose"]);
  });

  test("does not resend a request the API rejected", async () => {
    const rejected = new OpenAI.BadRequestError(400, undefined, "bad request", new Headers());
    const { client, requests } = fakeClient([{ fail: rejected }, choose]);
    const policy = new ChatPolicy({ model: "m", apiKey: "k", client });
    await expect(policy.decide(request)).rejects.toThrow("bad request");
    expect(requests).toHaveLength(1);
  });

  test("stops lookups at the limit and leaves only choose on the last request", async () => {
    const lookupCall = { calls: [{ name: "lookup", args: '{"kind":"planet","id":"Lodor"}' }] };
    const { client, requests } = fakeClient([lookupCall, lookupCall, lookupCall, choose]);
    const policy = new ChatPolicy({ model: "m", apiKey: "k", client, maxLookups: 2 });
    const decision = await policy.decide(request);
    expect(decision.label).toBe("A");
    expect(decision.steps.map((s) => s.result)).toEqual([
      "data for Lodor",
      "data for Lodor",
      "Lookup limit reached for this decision. Call choose now.",
      "Move recorded.",
    ]);
    type Body = { tools: { function: { name: string } }[] };
    const toolNames = (body: unknown) => (body as Body).tools.map((t) => t.function.name);
    expect(toolNames(requests[0])).toEqual(["lookup", "choose"]);
    expect(toolNames(requests[3])).toEqual(["choose"]);
  });
});
