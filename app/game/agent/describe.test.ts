import { describe, expect, test } from "vitest";
import { testGame } from "../engine/testing";
import { describeGame } from "./describe";
import { draftedSetupFor } from "./setups";

describe("game block", () => {
  const state = testGame({ seed: 2, ...draftedSetupFor(2) });
  const [me, agent, ...bots] = state.seating;

  test("says which other players are bots and which are agents", () => {
    const text = describeGame(state, me, [me, agent]);
    expect(text).toContain(`- Scripted bots: ${bots.map((id) => `P${id}`).join(", ")}. A bot always abstains`);
    expect(text).toContain(`- Agents: P${agent}. Each decides as you do`);
    expect(text).not.toContain("a single vote often decides");
  });

  test("with only bots to vote, a single vote often decides an agenda", () => {
    const text = describeGame(state, me, [me]);
    expect(text).not.toContain("- Agents:");
    expect(text).toContain("a single vote often decides an agenda");
  });

  test("with every seat an agent, mentions no bots", () => {
    const text = describeGame(state, me, [...state.seating]);
    expect(text).not.toContain("Scripted bots");
    expect(text).toContain("- Agents:");
  });
});
