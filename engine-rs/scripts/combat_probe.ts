/**
 * Differential probe for the Rust port of combat.ts. For a sample of the
 * recorded states it evaluates the read-only functions (shooters, sustain,
 * absorbable, suggested hit assignments) for every player, system and
 * planet, and runs the rolls and the fleet supply removals on copies of the
 * state, recording results and a digest of the state after.
 * engine/tests/combat_probe.rs computes the same in Rust.
 *
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/combat_probe.ts <out.jsonl> [every]
 */
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { isGroundForce, isShip, UnitType } from "~/game/data";
import { GameError, GameState, HitSource, Prompt } from "~/game/types";
import * as C from "~/game/engine/combat";
import { unitTypes } from "~/game/engine/helpers";
import { digest } from "./canon";

const out = process.argv[2];
const every = Number(process.argv[3] ?? 10);
const dir = "engine-rs/traces/states";

function attempt<T>(fn: () => T): { ok: T | null } | { error: string } {
  try {
    return { ok: fn() ?? null };
  } catch (e) {
    if (e instanceof GameError) return { error: e.message };
    throw e;
  }
}

function mutate(state: GameState, fn: (s: GameState) => unknown) {
  const s = structuredClone(state);
  const from = s.nextId;
  const result = attempt(() => fn(s));
  return { result, digest: digest(s), log: s.log.filter((e) => e.id >= from).map((e) => e.text) };
}

const pairs = (counts: Record<string, number | undefined>) => Object.entries(counts);
const ABILITIES = ["combat", "afb", "bombardment", "spaceCannon"] as const;
const SPACE: HitSource[] = [
  "spaceCannonOffense",
  "antiFighterBarrage",
  "spaceCombat",
  "destroyShips",
  "destroyNonFighterShips",
  "barrageAllShips",
];
const GROUND: HitSource[] = ["groundCombat", "bombardment", "spaceCannonDefense"];

function suggest(state: GameState, prompt: Extract<Prompt, { kind: "assignHits" }>) {
  return attempt(() => {
    const a = C.suggestAssignment(state, prompt);
    return { sustain: a.sustain, destroy: pairs(a.destroy) };
  });
}

/** applyHits on assignments that destroy nothing, or fail before destroying. */
function applies(state: GameState, base: Record<string, unknown>, sources: HitSource[], group: Record<string, { count: number }>) {
  const types = Object.keys(group).filter((t) => group[t].count > 0) as UnitType[];
  const outs: unknown[] = [];
  for (const source of sources) {
    for (const hits of [1, 2]) {
      const prompt = { kind: "assignHits", id: 0, group: 0, hits, source, ...base } as never;
      const suggested = attempt(() => C.suggestAssignment(state, prompt));
      const sustain = "ok" in suggested && suggested.ok ? suggested.ok.sustain : [];
      const assignments = [
        { sustain, destroy: {} },
        { sustain: types.slice(0, 1), destroy: {} },
        { sustain: [...types.slice(0, 1), ...types.slice(0, 1)], destroy: {} },
        { sustain: [], destroy: types.length ? { [types[0]]: group[types[0]].count + 1 } : {} },
        { sustain: [], destroy: types.length > 1 ? { [types[1]]: 99 } : {} },
      ];
      for (const a of assignments) outs.push(mutate(state, (s) => C.applyHits(s, prompt, a as never)));
    }
  }
  return outs;
}

function rolls(s: GameState, id: number, key: number) {
  const group = s.systems[key].space[id];
  const r1 = C.rollAbility(s, id, C.shootersIn(s, id, group, "combat"), "combat", {});
  const r2 = C.rollAbility(s, id, C.shootersIn(s, id, group, "combat"), "combat", {
    modifier: 1,
    bonusDice: 1,
    unitModifier: (t) => (t === "fighter" ? 1 : 0),
    diceFor: (t) => (t === "cruiser" ? 2 : undefined),
    extraDice: (t) => (t === "dreadnought" ? 1 : 0),
  });
  const r3 = C.rollUnitAbility(s, id, C.shootersIn(s, id, group, "afb"), "afb");
  const r4 = C.rollUnitAbility(s, id, C.shootersIn(s, id, group, "spaceCannon"), "spaceCannon", {
    modifier: -1,
    bonusDice: 1,
  });
  const misses: string[] = [];
  C.rerollMisses(s, r1.rolls, (r) => r.unit !== "fighter", (r) => misses.push(r.unit));
  C.rerollAll(s, r2.rolls);
  return { r1, r2, r3, r4, misses, hits: r1.rolls.map((r) => C.rollHits(s, r)) };
}

function probeState(state: GameState) {
  const players = state.seating;
  const perPlayer = players.map((id) => ({
    plasma: C.plasmaScoring(state, id),
    perSustain: C.hitsPerSustain(state, id),
    zgrav: C.zgravFights(state, id),
    enforce: mutate(state, (s) => C.enforceFleetSupply(s, id)),
  }));
  const systems: unknown[] = [];
  for (const key of Object.keys(state.systems).map(Number)) {
    const system = state.systems[key];
    for (const id of players) {
      const group = system.space[id];
      if (!group) continue;
      const types = unitTypes(group);
      systems.push({
        key,
        id,
        shooters: ABILITIES.map((a) => C.shootersIn(state, id, group, a).map((s) => [s.type, s.count])),
        absorbable: [
          attempt(() => C.absorbable(state, id, group, isShip, true, key)),
          attempt(() => C.absorbable(state, id, group, isShip, false, key)),
          attempt(() => C.absorbable(state, id, group, (t) => t !== "fighter", true, undefined)),
        ],
        canSustain: types.map((t) => [attempt(() => C.canSustain(state, id, t, key)), attempt(() => C.canSustain(state, id, t))]),
        naalu: attempt(() => C.naaluFightersLand(state, id, key)),
        suggest: SPACE.flatMap((source) =>
          [1, 3, 7].flatMap((hits) =>
            [undefined, 2].map((nonFighter) =>
              suggest(state, { kind: "assignHits", id: 0, group: 0, player: id, hits, source, system: key, nonFighter } as never),
            ),
          ),
        ),
        rolls: mutate(state, (s) => rolls(s, id, key)),
        excessShips: mutate(state, (s) => C.removeExcessShips(s, key, id)),
        excessCargo: mutate(state, (s) => C.removeExcessCargo(s, key, id)),
        shrunk: mutate(state, (s) => {
          s.players[id].pools.fleet = 1;
          C.enforceFleetSupply(s, id);
        }),
        unloaded: mutate(state, (s) => {
          delete s.systems[key].space[id].carrier;
          C.removeExcessCargo(s, key, id);
          C.removeExcessShips(s, key, id);
        }),
        apply: applies(state, { player: id, system: key }, ["spaceCombat", "antiFighterBarrage", "spaceCannonOffense", "destroyShips"], group as never),
      });
    }
  }
  const planets: unknown[] = [];
  for (const name of Object.keys(state.planets)) {
    const units = state.planets[name].units;
    const key = Number(Object.keys(state.systems).find((k) => state.systems[Number(k)].planets.includes(name)) ?? 0);
    for (const id of players) {
      const group = units[id];
      if (!group) continue;
      planets.push({
        name,
        id,
        canSustain: unitTypes(group).map((t) => attempt(() => C.canSustain(state, id, t))),
        absorbable: attempt(() => C.absorbable(state, id, group, isGroundForce, true)),
        apply: applies(state, { player: id, system: key, planet: name }, ["groundCombat", "bombardment"], group as never),
        suggest: GROUND.flatMap((source) =>
          [1, 2, 5].map((hits) =>
            suggest(state, { kind: "assignHits", id: 0, group: 0, player: id, hits, source, system: key, planet: name } as never),
          ),
        ),
      });
    }
  }
  return { perPlayer, systems, planets };
}

const lines: string[] = [];
const files = readdirSync(dir).filter((f) => f.endsWith(".jsonl")).sort();
for (const file of files) {
  const states = readFileSync(join(dir, file), "utf8").trim().split("\n");
  for (let i = 0; i < states.length; i += every) {
    const state = JSON.parse(states[i]) as GameState;
    lines.push(JSON.stringify({ file, line: i, results: probeState(state) }));
  }
}
writeFileSync(out, lines.join("\n") + "\n");
console.log(`Probed ${lines.length} states`);
