/**
 * Differential probe for the wave-2 "agenda" port (agenda, transactions,
 * setup, testing). Writes JSON lines that engine/tests/agenda_probe.rs replays
 * through the Rust engine:
 *
 * - "setup": createGame (before settle) for the recorded traces' starting
 *   games (seed, factionsFor(seed, "all"), draftedMap(seed)) and for extra
 *   expansion and faction mixes, or the setup problem.
 * - "testMap": testMap(n) for 3..8 players.
 * - "state": for sampled recorded states, the read-only agenda helpers and the
 *   mutating agenda and transaction functions run on copies, with the result,
 *   the error message, or a digest of the state after.
 *
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/agenda_probe.ts --out <file> [--every 4]
 */
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { agendas } from "~/game/data";
import { GameError, GameState } from "~/game/types";
import { FactionId } from "~/types";
import { factionsFor } from "~/game/arena/arena";
import { draftedMap } from "~/game/arena/maps";
import * as A from "~/game/engine/agenda";
import * as X from "~/game/engine/transactions";
import { createGame, GameSetup } from "~/game/engine/setup";
import { testMap, TEST_FACTIONS } from "~/game/engine/testing";
import { digest } from "./canon";

const { values } = parseArgs({
  options: {
    traces: { type: "string", default: "engine-rs/traces/base" },
    states: { type: "string", default: "engine-rs/traces/states" },
    out: { type: "string" },
    every: { type: "string", default: "4" },
  },
});
if (!values.out) throw new Error("--out FILE is required");
const every = Number(values.every);
const lines: string[] = [];
const emit = (value: unknown) => lines.push(JSON.stringify(value));

function attempt(fn: () => unknown): { ok: unknown } | { error: string } {
  try {
    return { ok: fn() ?? null };
  } catch (e) {
    if (e instanceof GameError) return { error: e.message };
    return { error: `BUG: ${(e as Error).message}` };
  }
}

/** Runs a mutation on a copy: its error, or a digest of the state after. */
function mutate(state: GameState, fn: (s: GameState) => unknown) {
  const copy = structuredClone(state);
  const result = attempt(() => fn(copy));
  if ("error" in result) return result;
  return { digest: digest(copy), log: copy.log.slice(state.log.length).map((l) => l.text) };
}

// --- Setup ------------------------------------------------------------------

function setupFor(factions: FactionId[], map: GameSetup["map"], expansions: string[], seed: number): GameSetup {
  return {
    players: factions.map((faction, id) => ({
      id,
      name: `Player ${id + 1}`,
      faction,
      factionVariant: faction === "keleres" ? ("mentak" as FactionId) : undefined,
      speakerOrder: id,
    })),
    map,
    options: { expansions: expansions as never, victoryPoints: 10 },
    seed,
  };
}

function probeSetup(setup: GameSetup) {
  const json = JSON.parse(JSON.stringify(setup));
  try {
    emit({ kind: "setup", setup: json, created: createGame(setup) });
  } catch (e) {
    if (!(e instanceof GameError)) throw e;
    emit({ kind: "setup", setup: json, problem: e.message });
  }
}

for (const file of readdirSync(values.traces!).filter((f) => f.endsWith(".jsonl")).sort()) {
  const header = JSON.parse(readFileSync(join(values.traces!, file), "utf8").split("\n", 1)[0]);
  probeSetup(setupFor(factionsFor(header.seed, "all"), draftedMap(header.seed), [], header.seed));
}
const POK_FACTIONS = ["creuss", "keleres", "mahact", "nekro", "argent", "naazrokha"] as FactionId[];
const MIXES: [FactionId[], string[]][] = [
  [TEST_FACTIONS, []],
  [TEST_FACTIONS, ["pok"]],
  [TEST_FACTIONS, ["pok", "te"]],
  [TEST_FACTIONS, ["pok", "codex1", "codex2", "codex3", "codex4"]],
  [POK_FACTIONS, ["pok"]],
  [POK_FACTIONS, ["pok", "codex3"]],
  [POK_FACTIONS, ["pok", "codex3", "te"]],
  [["mahact", "nekro", "argent", "creuss", "winnu"] as FactionId[], ["pok", "te"]],
  [["empyrean", "vulraith", "titans", "nomad", "sol", "hacan"] as FactionId[], ["pok", "codex3"]],
  [["sol", "hacan", "jolnar"] as FactionId[], []],
  [TEST_FACTIONS.slice(0, 2), []],
  [TEST_FACTIONS, ["codex2"]],
  [POK_FACTIONS, []],
  [["sol", "sol", "hacan"] as FactionId[], []],
];
for (const [i, [factions, expansions]] of MIXES.entries()) {
  for (const seed of [1, 7 + i, 123456789]) {
    probeSetup(setupFor(factions, testMap(Math.max(factions.length, 3)), expansions, seed));
  }
  probeSetup(setupFor(factions, draftedMap(3 + i), expansions, 99 + i));
}
// Keleres problems.
{
  const base = setupFor(["keleres", "sol", "mentak"] as FactionId[], testMap(3), ["pok", "codex3"], 5);
  probeSetup(base);
  probeSetup({ ...base, players: base.players.map((p) => ({ ...p, factionVariant: undefined })) });
  probeSetup({ ...base, players: base.players.map((p, i) => (i === 0 ? { ...p, factionVariant: "hacan" as FactionId } : p)) });
  probeSetup({ ...base, players: base.players.map((p) => ({ ...p, color: "Teal" })) });
  probeSetup({ ...base, players: base.players.map((p) => ({ ...p, speakerOrder: 5 - p.id })) });
  probeSetup({ ...base, map: testMap(2) });
}
for (let n = 3; n <= 8; n++) emit({ kind: "testMap", players: n, map: testMap(n) });

// --- Recorded states ----------------------------------------------------------

const RIDERS = [
  "Trade Rider",
  "Imperial Rider",
  "Leadership Rider",
  "Politics Rider",
  "Technology Rider",
  "Keleres Rider",
  "Galactic Threat",
  "Odlynn Myrr",
  "Construction Rider",
  "Diplomacy Rider",
  "Warfare Rider",
];

for (const file of readdirSync(values.states!).filter((f) => f.endsWith(".jsonl")).sort()) {
  const states = readFileSync(join(values.states!, file), "utf8").trim().split("\n");
  states.forEach((line, index) => {
    if (index % every !== 0) return;
    const state = JSON.parse(line) as GameState;
    const out: Record<string, unknown> = { kind: "state", file, index };
    const seated = state.seating;

    const targets = new Map<string, string>();
    for (const agenda of agendas) if (!targets.has(agenda.target)) targets.set(agenda.target, agenda.id);
    out.outcomes = [...targets.values()].map((card) => ({ card, outcomes: A.agendaOutcomes(state, card) }));
    out.tally = [...A.tallyVotes(state).entries()];
    out.byName = [...seated.map((id) => state.players[id].name), "For", "Nobody"].map((name) => ({
      name,
      id: A.playerByName(state, name) ?? null,
    }));
    out.nextEffects = (["exhaustPerTech", "exhaustSpecialty", "exhaustHome", "exhaustCultural"] as const).flatMap(
      (kind) => [undefined, [seated[1], seated[0]]].map((players) => ({
        kind,
        players: players ?? null,
        result: mutate(state, (s) => {
          s.nextStrategyEffects = [{ kind, players } as never];
          A.applyNextStrategyEffects(s);
        }),
      })),
    );
    out.discardLaw = [...state.laws.map((l) => l.id), "nope"].map((law) => ({
      law,
      result: mutate(state, (s) => A.discardLaw(s, law)),
    }));
    out.resolveFor = mutate(state, (s) => {
      if (!s.agenda?.card) return;
      A.resolveAgenda(s, "For");
    });

    // Promissory notes.
    const notes: unknown[] = [];
    for (const id of seated) {
      for (const note of state.players[id].promissoryNotes.slice(0, 4)) {
        notes.push({ op: "play", id, note, result: mutate(state, (s) => X.playPromissoryNote(s, id, note)) });
      }
      for (const note of state.players[id].promissoryNotesInPlay) {
        notes.push({ op: "return", id, note, result: mutate(state, (s) => X.returnPromissoryNote(s, id, note)) });
      }
      const fake = { id: "sftt", owner: seated[(seated.indexOf(id) + 1) % seated.length] };
      notes.push({ op: "return", id, note: fake, result: mutate(state, (s) => X.returnPromissoryNote(s, id, fake)) });
      notes.push({ op: "receive", id, note: fake, result: mutate(state, (s) => X.receiveNote(s, id, fake)) });
    }
    out.notes = notes;

    // Transactions.
    const deals: unknown[] = [];
    const active = state.activePlayer ?? seated[0];
    for (const to of seated) {
      const giver = state.players[active];
      const receiver = state.players[to];
      const sides = [
        [{ tradeGoods: 1 }, { commodities: 1 }],
        [{ tradeGoods: giver.tradeGoods, commodities: giver.commodities }, {}],
        [{ promissoryNotes: giver.promissoryNotes.slice(0, 1) }, { tradeGoods: receiver.tradeGoods + 1 }],
        [{ actionCards: giver.actionCards.slice(0, 1) }, { relicFragments: receiver.relicFragments.slice(0, 1) }],
        [{ promissoryNotes: giver.promissoryNotes.slice(0, 2) }, {}],
        [{ tradeGoods: -1 }, {}],
      ];
      for (const [give, receive] of sides) {
        deals.push({
          from: active,
          to,
          give,
          receive,
          result: mutate(state, (s) => {
            X.proposeTransaction(s, active, to, give, receive);
            const offer = s.transactions[s.transactions.length - 1];
            if (offer && offer.from === active && offer.to === to) X.answerTransaction(s, to, offer.id, true);
          }),
        });
      }
    }
    for (const t of state.transactions) {
      for (const [who, accept] of [[t.to, true], [t.to, false], [t.from, false], [t.from, true]] as const) {
        deals.push({ answer: t.id, who, accept, result: mutate(state, (s) => X.answerTransaction(s, who, t.id, accept)) });
      }
    }
    deals.push({ answer: -5, who: seated[0], accept: true, result: mutate(state, (s) => X.answerTransaction(s, seated[0], -5, true)) });
    out.deals = deals;

    // Outcomes: each agenda decided on a synthetic vote.
    if (index % (every * 2) === 0) {
      const resolved: unknown[] = [];
      const active = seated.filter((id) => !state.players[id].eliminated);
      agendas.forEach((card, k) => {
        const outs = A.agendaOutcomes(state, card.id);
        const outcome = outs.length > 0 ? outs[(index + k) % outs.length] : "For";
        const other = outs.length > 1 ? outs[(index + k + 1) % outs.length] : "Against";
        const agenda = {
          number: 1,
          card: card.id,
          votes: active.map((player, i) => ({ player, outcome: i % 2 === 0 ? outcome : other, votes: (i * 3) % 4 })),
          voted: [...active],
          result: outcome,
          step: "outcome",
          predictions: [
            { player: active[0], card: RIDERS[k % RIDERS.length], outcome },
            { player: active[1], card: RIDERS[(k + 3) % RIDERS.length], outcome, planet: "Mecatol Rex", system: state.players[active[1]].home },
            { player: active[2], card: "Trade Rider", outcome: other },
          ],
          predictive: [active[1], active[2]],
        };
        resolved.push({
          agenda,
          result: mutate(state, (s) => {
            s.phase = "agenda";
            s.agenda = structuredClone(agenda) as never;
            return A.continueAgendaPhase(s);
          }),
        });
      });
      out.resolved = resolved;
    }
    emit(out);
  });
}

writeFileSync(values.out!, lines.join("\n") + "\n");
console.log(`${lines.length} lines`);
