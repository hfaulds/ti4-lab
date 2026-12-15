/**
 * Differential probe for the Rust port of tactical.ts and adjust.ts (wave 2,
 * tactical agent). For a sample of recorded states it evaluates the read-only
 * functions that need no other wave-2 module (describeSystem, tacticalOf,
 * bombarders, bombardmentTargets with a made-up tactical action) and applies
 * hand adjustments on copies of the state.
 *
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/tactical_probe.ts --out <file> [--every 10]
 */
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { agendas, attachments, relics } from "~/game/data";
import { Adjustment } from "~/game/actions";
import { GameError, GameState } from "~/game/types";
import * as TA from "~/game/engine/tactical";
import { adjust } from "~/game/engine/adjust";
import { digest } from "./canon";

const { values } = parseArgs({
  options: {
    in: { type: "string", default: "engine-rs/traces/states" },
    out: { type: "string", default: "engine-rs/traces/tactical-probe.jsonl" },
    every: { type: "string", default: "10" },
  },
});
const every = Number(values.every);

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
  return {
    result,
    digest: digest(s),
    log: s.log.filter((e) => e.id >= from).map((e) => e.text),
  };
}

/** The adjustments tried for one player; tactical_probe.rs builds the same list. */
export function adjustmentsFor(state: GameState, id: number): Adjustment[] {
  const player = state.players[id];
  const home = state.systems[player.home];
  const owned = Object.values(state.planets).filter((p) => p.controller === id);
  const planet = owned[0]?.name ?? home.planets[0];
  const homeTypes = Object.keys(home.space[id] ?? {});
  const list: Adjustment[] = [
    { type: "tradeGoods", player: id, amount: 2 },
    { type: "tradeGoods", player: id, amount: -100 },
    { type: "commodities", player: id, amount: 1 },
    { type: "commandTokens", player: id, pool: "tactic", amount: -1 },
    { type: "commandTokens", player: id, pool: "fleet", amount: -100 },
    { type: "victoryPoints", player: id, amount: 1 },
    { type: "victoryPoints", player: id, amount: 20 },
    { type: "units", player: id, system: player.home, unit: "fighter", amount: 2 },
    { type: "units", player: id, system: player.home, unit: "warsun", amount: -1 },
    { type: "frontier", system: player.home, present: true },
    { type: "systemToken", player: id, system: player.home, present: true },
    { type: "systemToken", player: id, system: player.home, present: false },
    { type: "wormhole", system: player.home, wormhole: "gamma", present: true },
    { type: "wormhole", system: player.home, wormhole: "Alpha", present: false },
    { type: "wormhole", system: player.home, wormhole: "zeta", present: true },
    { type: "technology", player: id, technology: "gd", owned: true },
    { type: "technology", player: id, technology: player.technologies[0] ?? "nope", owned: false },
    { type: "technology", player: id, technology: "nope", owned: true },
    { type: "discardActionCard", player: id, card: player.actionCards[0] ?? "nope" },
    { type: "relicFragment", player: id, fragment: "cultural", owned: true },
    { type: "relicFragment", player: id, fragment: "cultural", owned: false },
    { type: "speaker", player: id },
    { type: "law", agenda: agendas[id % agendas.length].id, inPlay: true, outcome: "For" },
    { type: "law", agenda: agendas[(id + 3) % agendas.length].id, inPlay: false },
    { type: "law", agenda: "nope", inPlay: true },
    { type: "custodians", present: false },
    { type: "relic", player: id, relic: relics[id % relics.length].id, owned: true },
    { type: "relic", player: id, relic: player.relics[0] ?? relics[0].id, owned: false },
    { type: "relic", player: id, owned: true },
    { type: "relic", player: id, owned: false },
    { type: "note", text: `  hello from ${id}  ` },
    { type: "note", text: "   " },
    { type: "drawActionCards", player: id, count: 0 },
    { type: "drawActionCards", player: id, count: 1 },
    { type: "drawSecret", player: id },
    { type: "units", player: 99, system: player.home, unit: "fighter", amount: 1 },
    { type: "units", player: id, system: 9999, unit: "fighter", amount: 1 },
  ];
  for (const type of homeTypes.slice(0, 2)) {
    list.push({ type: "units", player: id, system: player.home, unit: type as never, amount: -1 });
    list.push({ type: "damage", player: id, system: player.home, unit: type as never, damaged: 1 });
    list.push({ type: "damage", player: id, system: player.home, unit: type as never, damaged: 50 });
  }
  if (planet) {
    list.push({ type: "units", player: id, system: player.home, planet, unit: "infantry", amount: 2 });
    list.push({ type: "planetExhausted", planet, exhausted: true });
    list.push({ type: "attachment", planet, attachment: attachments[id % attachments.length].id, attached: true });
    list.push({ type: "attachment", planet, attachment: "nope", attached: true });
    list.push({ type: "planetControl", planet });
  }
  if (state.publicObjectives.length > 0) {
    list.push({ type: "scorePublic", player: id, objective: state.publicObjectives[0].id, scored: true });
    list.push({ type: "scorePublic", player: id, objective: state.publicObjectives[0].id, scored: false });
  }
  list.push({ type: "scorePublic", player: id, objective: "nope", scored: true });
  return list;
}

function probeState(state: GameState) {
  const describe: Record<string, unknown> = {};
  for (const key of Object.keys(state.systems)) {
    describe[key] = attempt(() => TA.describeSystem(state, Number(key)));
  }
  const players: Record<string, unknown> = {};
  for (const id of state.seating) {
    const bombarders: Record<string, unknown> = {};
    const targets: Record<string, unknown> = {};
    for (const system of Object.values(state.systems)) {
      if (system.planets.length === 0) continue;
      bombarders[system.key] = attempt(() => TA.bombarders(state, id, system.key));
      const s = structuredClone(state);
      s.tactical = {
        player: id,
        system: system.key,
        step: "bombardment",
        invaded: [],
        resolved: [],
        bombarded: false,
        flags: [`disable:${id}`],
      };
      targets[system.key] = attempt(() => TA.bombardmentTargets(s, id));
    }
    players[id] = {
      tacticalOf: attempt(() => TA.tacticalOf(state, id)),
      noTargets: attempt(() => TA.bombardmentTargets(state, id)),
      bombarders,
      targets,
      adjust: adjustmentsFor(state, id).map((a) => mutate(state, (s) => adjust(s, id, a))),
    };
  }
  return { describe, players };
}

const lines: string[] = [];
const files = readdirSync(values.in!)
  .filter((f) => f.endsWith(".jsonl"))
  .sort();
for (const file of files) {
  const states = readFileSync(join(values.in!, file), "utf8").trim().split("\n");
  for (let i = 0; i < states.length; i += every) {
    const state = JSON.parse(states[i]) as GameState;
    lines.push(JSON.stringify({ file, line: i, results: probeState(state) }));
  }
}
writeFileSync(values.out!, lines.join("\n") + "\n");
console.log(`Probed ${lines.length} states into ${values.out}`);
