import { describe, expect, it } from "vitest";
import { botNamed } from "../../arena/bots";
import { DEFAULT_SCORER } from "../scorer";
import { DEFAULT_WEIGHTS } from "../value";
import { initialTheta, PARAMS, specFor } from "./params";

describe("specFor", () => {
  it("starts from the default settings, which the arena can parse", () => {
    const spec = specFor(initialTheta());
    expect(spec.startsWith("scorer:net=v4-td-large,")).toBe(true);
    expect(spec).toContain(`netShare=${DEFAULT_SCORER.netShare}`);
    expect(spec).toContain(`vp=${DEFAULT_WEIGHTS.vp}`);
    expect(spec).toContain(`planCards=${DEFAULT_SCORER.planCards}`);
    expect(() => botNamed(spec)).not.toThrow();
  });

  it("names every tuned setting once", () => {
    const keys = specFor(initialTheta()).split(":")[1].split(",").map((pair) => pair.split("=")[0]);
    expect(keys.slice(1)).toEqual(PARAMS.map((p) => p.key));
  });
});
