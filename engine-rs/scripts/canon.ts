import { createHash } from "node:crypto";

/** JSON with object keys sorted and undefined dropped, as the Rust engine writes it. */
export function canonical(value: unknown): string {
  return JSON.stringify(sortKeys(value));
}

function sortKeys(value: unknown): unknown {
  if (Array.isArray(value)) return value.map((v) => (v === undefined ? null : sortKeys(v)));
  if (value && typeof value === "object") {
    const out: Record<string, unknown> = {};
    for (const key of Object.keys(value).sort()) {
      const v = (value as Record<string, unknown>)[key];
      if (v !== undefined) out[key] = sortKeys(v);
    }
    return out;
  }
  return value;
}

/** A short digest of a game state, the same in both engines. */
export const digest = (state: unknown) =>
  createHash("sha256").update(canonical(state)).digest("hex").slice(0, 16);
