import { describe, expect, it } from "vitest";
import { compare, GameResult, playGame, schedule, summarize } from "./arena";
import { bots } from "./bots";

describe("schedule", () => {
  it("seats every bot in every seat equally often across rotations", () => {
    const jobs = schedule(["a", "b", "c"], [7]);
    expect(jobs.map((j) => j.lineup.join(""))).toEqual([
      "abcabc",
      "bcabca",
      "cabcab",
    ]);
    for (let seat = 0; seat < 6; seat++) {
      expect(new Set(jobs.map((j) => j.lineup[seat]))).toEqual(
        new Set(["a", "b", "c"]),
      );
    }
  });
});

describe("playGame", () => {
  it("plays a whole game and accounts for every seat", async () => {
    const [job] = schedule(["baseline", "passive"], [3]);
    const result = await playGame(job, {
      victoryPoints: 10,
      maxMoves: 20_000,
      saveMoves: true,
    });

    expect(["victory", "objectives"]).toContain(result.endReason);
    expect(result.seats.map((s) => s.bot)).toEqual(job.lineup);
    expect(result.seats.filter((s) => s.won)).toHaveLength(1);
    expect(result.seats.every((s) => s.fallbacks === 0)).toBe(true);
    expect(result.recorded).toHaveLength(result.moves);
    for (const seat of result.seats) {
      expect(seat.vpByRound).toHaveLength(result.rounds);
      expect(seat.vpByRound.at(-1)).toBe(seat.vp);
    }
  });

  it("replays the same game from the same seed", async () => {
    const [job] = schedule(["baseline"], [4]);
    const options = { victoryPoints: 10, maxMoves: 300, saveMoves: true };
    const first = await playGame(job, options);
    const second = await playGame(job, options);
    expect(second.recorded).toEqual(first.recorded);
  });

  it("plays the baseline move for a bot whose move is rejected", async () => {
    bots.broken = {
      name: "broken",
      description: "Always ends its turn, which is rarely legal.",
      decide: () => ({ type: "END_TURN" }),
    };
    try {
      const result = await playGame(
        { seed: 1, rotation: 0, lineup: Array(6).fill("broken") },
        { victoryPoints: 10, maxMoves: 50, saveMoves: false },
      );
      expect(result.endReason).toBe("moveLimit");
      const fallbacks = result.seats.reduce((n, s) => n + s.fallbacks, 0);
      expect(fallbacks).toBeGreaterThan(0);
      expect(result.errors[0]).toMatch(/END_TURN rejected/);
    } finally {
      delete bots.broken;
    }
  });
});

describe("summarize", () => {
  it("compares bots by their mean victory points per game", async () => {
    const options = { victoryPoints: 10, maxMoves: 20_000, saveMoves: false };
    const games = await Promise.all(
      schedule(["baseline", "passive"], [1]).map((job) =>
        playGame(job, options),
      ),
    );
    const summary = summarize(games);
    expect(summary.games).toBe(2);
    expect(summary.bots.map((b) => b.seats)).toEqual([6, 6]);
    expect(summary.bots.reduce((n, b) => n + b.wins, 0)).toBe(2);
    expect(summary.comparisons).toEqual([
      expect.objectContaining({
        a: "baseline",
        b: "passive",
        games: 2,
        seeds: 1,
      }),
    ]);
  });
});

describe("compare", () => {
  /** A finished two-bot game where each bot's seats scored the given points. */
  const game = (seed: number, a: number, b: number) =>
    ({
      seed,
      rotation: 0,
      lineup: ["a", "b"],
      seats: [
        { bot: "a", vp: a },
        { bot: "b", vp: b },
      ],
    }) as unknown as GameResult;

  it("averages each seed's rotations before comparing across seeds", () => {
    // Seed 1 favours whoever holds its strong chair: +4 and −2 average to +1.
    const games = [game(1, 6, 2), game(1, 3, 5), game(2, 4, 3), game(2, 4, 3)];
    const c = compare(games, "a", "b");
    expect(c).toMatchObject({ games: 4, seeds: 2, vpDiff: 1 });
    // Both seeds differ by exactly 1, so the seeds agree perfectly.
    expect(c.stdErr).toBe(0);
  });
});
