import { describe, expect, it } from "vitest";
import { draftConfig } from "~/draft";
import { systemData } from "~/data/systemData";
import { calculateSliceValue, getSliceValueConfig } from "~/stats";
import { testGame } from "../engine/testing";
import { draftedMap } from "./maps";

describe("drafted maps", () => {
  it("are the same for the same seed and differ between seeds", () => {
    expect(draftedMap(5)).toEqual(draftedMap(5));
    expect(draftedMap(5)).not.toEqual(draftedMap(6));
  });

  it("give every seat a slice valued 9 to 13, and start a game", () => {
    const config = draftConfig.milty;
    for (const seed of [1, 2, 3, 4]) {
      const map = draftedMap(seed);
      const homes = map.flatMap((t) =>
        t.type === "HOME" && t.playerId !== undefined ? [t] : [],
      );
      expect(homes).toHaveLength(6);
      for (const home of homes) {
        const systems = config.seatTilePlacement[home.seat!].map(([x, y]) => {
          const tile = map.find(
            (t) =>
              t.position.x === home.position.x + x &&
              t.position.y === home.position.y + y,
          );
          return systemData[(tile as { systemId: string }).systemId];
        });
        const value = calculateSliceValue(
          systems,
          getSliceValueConfig(undefined, [3], config.mecatolPathSystemIndices),
        );
        expect(value).toBeGreaterThanOrEqual(9);
        expect(value).toBeLessThanOrEqual(13);
      }
      const state = testGame({ seed, map });
      expect(state.seating).toHaveLength(6);
    }
  });
});
