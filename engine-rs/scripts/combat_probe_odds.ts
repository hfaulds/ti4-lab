/**
 * Differential probe for the Rust port of odds.ts: evaluates spaceCombatOdds
 * and groundCombatOdds over pseudo-random inputs and writes one JSON line per
 * case: {kind, attacker, defender, options, result}.
 *
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/combat_probe_odds.ts <out.jsonl> [count]
 */
import { writeFileSync } from "node:fs";
import { Expansion, UnitCounts, UnitType, unitFor } from "~/game/data";
import { FactionId } from "~/types";
import { groundCombatOdds, OddsSide, spaceCombatOdds } from "~/game/engine/odds";

const out = process.argv[2];
const count = Number(process.argv[3] ?? 400);
let seed = 12345;
const rand = () => {
  seed = (seed * 1103515245 + 12345) % 2147483648;
  return seed / 2147483648;
};
const int = (n: number) => Math.floor(rand() * n);
const pick = <T>(xs: T[]) => xs[int(xs.length)];
const shuffled = <T>(xs: T[]) => {
  const a = [...xs];
  for (let i = a.length - 1; i > 0; i--) {
    const j = int(i + 1);
    [a[i], a[j]] = [a[j], a[i]];
  }
  return a;
};

const FACTIONS: FactionId[] = [
  "hacan", "sardakk", "jolnar", "l1z1x", "barony", "mentak", "naalu", "nekro", "muaat",
  "titans", "nomad", "argent", "winnu", "yin", "saar", "sol", "xxcha", "arborec",
] as FactionId[];
const TECHS = ["cr2", "cv2", "dd2", "dn2", "ff2", "inf2", "pds2", "ws", "ps", "amd", "gf2"];
const EXPANSION_SETS: (Expansion[] | undefined)[] = [undefined, [], ["pok"], ["pok", "te"]];

function side(space: boolean, attacker: boolean): OddsSide {
  const faction = pick(FACTIONS);
  const technologies = TECHS.filter(() => rand() < 0.3);
  const can = (t: UnitType) => !!unitFor(faction, t, technologies, expansions ?? ["pok", "te", "codex1", "codex2", "codex3", "codex4"]);
  const units: UnitCounts = {};
  const damaged: UnitCounts = {};
  const types: UnitType[] = space
    ? ["warsun", "flagship", "dreadnought", "carrier", "cruiser", "destroyer", "fighter", "infantry"]
    : ["infantry", "mech", "fighter"];
  for (const t of shuffled(types)) {
    if (!can(t) || rand() < 0.45) continue;
    const max = t === "fighter" || t === "infantry" ? 5 : t === "flagship" || t === "warsun" ? 1 : 3;
    units[t] = int(max + 1);
    if (rand() < 0.25 && units[t]! > 0) damaged[t] = 1 + int(units[t]!);
  }
  const support: UnitCounts = {};
  const supportTypes: UnitType[] = space
    ? ["pds", "spacedock", "warsun"]
    : attacker
      ? ["dreadnought", "warsun", "flagship", "pds"]
      : ["pds", "spacedock"];
  for (const t of shuffled(supportTypes)) {
    if (!can(t) || rand() < 0.5) continue;
    support[t] = int(3);
  }
  const result: OddsSide = { faction, units };
  if (rand() < 0.8) result.technologies = technologies;
  else if (technologies.length === 0) delete result.technologies;
  else result.technologies = technologies;
  if (Object.keys(damaged).length > 0 || rand() < 0.3) result.damaged = damaged;
  if (Object.keys(support).length > 0 || rand() < 0.3) result.support = support;
  return result;
}

let expansions: Expansion[] | undefined;
const lines: string[] = [];
let attempts = 0;
while (lines.length < count && attempts < count * 5) {
  attempts++;
  expansions = pick(EXPANSION_SETS);
  const space = rand() < 0.6;
  const attacker = side(space, true);
  const defender = side(space, false);
  const options: { expansions?: Expansion[]; nebula?: boolean } = {};
  if (expansions) options.expansions = expansions;
  if (space && rand() < 0.3) options.nebula = rand() < 0.7;
  try {
    const result = space
      ? spaceCombatOdds(attacker, defender, options)
      : groundCombatOdds(attacker, defender, options);
    lines.push(JSON.stringify({ kind: space ? "space" : "ground", attacker, defender, options, result }));
  } catch (e) {
    // Fleets that cannot hit each other; skipped.
  }
}
writeFileSync(out, lines.join("\n") + "\n");
console.log(`${lines.length} cases`);
