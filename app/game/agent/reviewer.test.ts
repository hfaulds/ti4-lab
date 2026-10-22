import { describe, expect, test } from "vitest";
import type { Flagged } from "./batch";
import { readLog } from "./evals";
import { parseReview, reviewPrompt } from "./reviewer";

// Creuss builds 4 infantry and a destroyer at home with no ships there (move 223).
const STRANDED = "evals/fixtures/2026-10-21T15-16-16-185Z-seed5-p0.json.gz";

const flagged: Flagged = {
  id: "s5-m223",
  file: STRANDED,
  kind: "decision",
  move: 223,
  round: 2,
  player: 0,
  faction: "creuss",
  why: ["A. Build ... trips stranded-ground-forces"],
  tripped: ["stranded-ground-forces"],
};

const valid = {
  verdict: "mistake",
  failure: "judgment",
  summary: "Builds infantry it cannot move.",
  reasoning: "No carrier at home.",
  better: "B",
  checks: [{ check: "stranded-ground-forces", call: "right", why: "Nothing carries them." }],
  newCheck: null,
  case: { id: "creuss-strands-infantry-r2", description: "...", checks: ["stranded-ground-forces"] },
  lesson: { text: "Build a carrier before infantry you mean to move.", why: "...", topics: ["expansion"] },
};

describe("reviewer", () => {
  test("the prompt shows the seat's view, the menu with its checks, and what the agent did", () => {
    const { prompt } = reviewPrompt(readLog(STRANDED), flagged);
    expect(prompt).toContain("# Review: s5-m223");
    expect(prompt).toContain("## What P0 was shown");
    // The played option is starred and marked with the check it trips.
    expect(prompt).toMatch(/^\* [A-Z]\. .*\[trips [^\]]*stranded-ground-forces/m);
    expect(prompt).toContain("## What the agent did");
  });

  test("parse the last JSON block, and say what is wrong with a bad one", () => {
    const answer = `Thinking...\n\`\`\`json\n{"verdict": "fine"}\n\`\`\`\nFinal:\n\`\`\`json\n${JSON.stringify(valid)}\n\`\`\``;
    expect(parseReview(answer).review?.case?.id).toBe("creuss-strands-infantry-r2");
    expect(parseReview(JSON.stringify({ ...valid, failure: "bad luck" })).error).toMatch(/failure/);
    expect(parseReview("no json here").error).toMatch(/No JSON/);
  });
});
