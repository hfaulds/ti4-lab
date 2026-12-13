import { describe, expect, it } from "vitest";
import { botNamed } from "../../arena/bots";
import { initialTheta, PARAMS, specFor } from "./params";

describe("specFor", () => {
  it("starts from the default settings, which the arena can parse", () => {
    const spec = specFor(initialTheta());
    expect(spec.startsWith("scorer:net=v4-td-large,")).toBe(true);
    expect(spec).toContain("netShare=0.5");
    expect(spec).toContain("vp=10");
    expect(spec).toContain("planCards=0");
    expect(() => botNamed(spec)).not.toThrow();
  });

  it("names every tuned setting once", () => {
    const keys = specFor(initialTheta()).split(":")[1].split(",").map((pair) => pair.split("=")[0]);
    expect(keys.slice(1)).toEqual(PARAMS.map((p) => p.key));
  });
});
