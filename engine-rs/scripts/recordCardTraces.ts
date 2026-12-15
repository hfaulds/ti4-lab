/**
 * Records arena games in which players play action cards, promissory notes
 * and abilities, as traces for the Rust engine's parity tests. Same format
 * and replay check as recordTraces.ts; the arena's bots only ever pass
 * reaction windows, so these games exercise the card effects instead.
 *
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/recordCardTraces.ts \
 *     --out engine-rs/traces/cards --seeds 6 [--first-seed 1] [--bots scorer]
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/recordCardTraces.ts --tally engine-rs/traces/cards
 *
 * Every seat is the named bot wrapped so that, with a seeded PRNG (the
 * recording is reproducible):
 * - in a reaction window it plays a random option half the time, with the
 *   effect's own bot targets (or none), instead of passing;
 * - on its turn it sometimes takes a random component action;
 * - on its turn it sometimes gives a neighbour one of its promissory notes,
 *   and accepts notes it is given, so notes get played;
 * - it answers effect prompts with the effect's bot targets or a decline.
 * Anything the engine rejects falls back to the wrapped bot's choice.
 */
import { mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { PlayerId } from "~/types";
import { DEFAULT_OPTIONS, factionsFor, schedule, waitingOn } from "~/game/arena/arena";
import { Bot, botNamed } from "~/game/arena/bots";
import { draftedMap } from "~/game/arena/maps";
import { GameAction } from "~/game/actions";
import { actionCardsById, technologies } from "~/game/data";
import { applyAction } from "~/game/engine";
import { availableStrategyCards } from "~/game/engine/phases";
import { openPrompts } from "~/game/engine/helpers";
import { componentActions, effectAnswers, effectFor, reactionAction } from "~/game/engine/reactions";
import { botMove, testGame } from "~/game/engine/testing";
import { EffectTargets, GameState, Reaction, WindowContext } from "~/game/types";
import { digest } from "./canon";

const { values } = parseArgs({
  options: {
    out: { type: "string" },
    seeds: { type: "string", default: "6" },
    "first-seed": { type: "string", default: "1" },
    bots: { type: "string", default: "scorer" },
    play: { type: "string", default: "0.7" },
    component: { type: "string", default: "0.5" },
    gift: { type: "string", default: "0.2" },
    tally: { type: "string" },
  },
});

// --- Tally ---------------------------------------------------------------------

function reactionOf(action: GameAction): string | undefined {
  switch (action.type) {
    case "PLAY_ACTION_CARD":
      return `card:${actionCardsById[action.card]?.name ?? action.card}`;
    case "PLAY_PROMISSORY_NOTE":
      return `note:${action.note}`;
    case "USE_ABILITY":
      return `${action.source ?? "ability"}:${action.ability}`;
  }
  return undefined;
}

function tally(dir: string) {
  const counts = new Map<string, number>();
  for (const file of readdirSync(dir).filter((f) => f.endsWith(".jsonl"))) {
    const lines = readFileSync(join(dir, file), "utf8").trim().split("\n");
    for (const line of lines.slice(1, -1)) {
      const key = reactionOf(JSON.parse(line).a);
      if (key) counts.set(key, (counts.get(key) ?? 0) + 1);
    }
  }
  const sorted = [...counts].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
  for (const [key, n] of sorted) console.log(`${String(n).padStart(6)}  ${key}`);
  console.log(`${sorted.length} distinct reactions, ${sorted.reduce((s, [, n]) => s + n, 0)} plays`);
}

if (values.tally) {
  tally(values.tally);
  process.exit(0);
}

// --- The card-playing wrapper ------------------------------------------------------

function mulberry32(seed: number) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const contextFor = (reaction: Reaction, context: WindowContext): WindowContext =>
  reaction.kind === "promissoryNote" ? { ...context, noteOwner: reaction.owner } : context;

/**
 * Targets to try for an effect, best first: the effect's own bot choice, no
 * targets, then a few random guesses at whatever kinds of target it needs.
 */
function botTargets(
  state: GameState,
  seat: PlayerId,
  reaction: Reaction,
  context: WindowContext,
  random: () => number,
) {
  const effect = effectFor(reaction);
  const list: EffectTargets[] = [];
  try {
    const suggested = effect?.bot?.(state, seat, contextFor(reaction, context));
    if (suggested) list.push(suggested);
  } catch {
    // No suggestion.
  }
  list.push({});
  const kinds = effect?.targets ?? [];
  if (kinds.length === 0) return list;
  const pick = <T>(items: T[]): T | undefined => items[Math.floor(random() * items.length)];
  const player = state.players[seat];
  const others = state.seating.filter((id) => id !== seat);
  const planets = Object.values(state.planets);
  const mine = planets.filter((p) => p.controller === seat).map((p) => p.name);
  const theirs = planets.filter((p) => p.controller !== undefined && p.controller !== seat).map((p) => p.name);
  const free = planets.filter((p) => p.controller === undefined).map((p) => p.name);
  const readyMine = planets.filter((p) => p.controller === seat && !p.exhausted).map((p) => p.name);
  const allSystems = Object.values(state.systems).map((s) => s.key);
  const strategyIds = Object.values(state.players).flatMap((p) => p.strategyCards.map((c) => c.id));
  const contextPlanets = context.system !== undefined ? state.systems[context.system]?.planets ?? [] : [];
  const systemsWithMine = Object.values(state.systems)
    .filter((s) => s.space[seat] || s.planets.some((n) => state.planets[n].controller === seat))
    .map((s) => s.key);
  const unitTypes = ["infantry", "fighter", "destroyer", "cruiser", "carrier", "dreadnought", "mech", "pds", "spacedock"] as const;
  for (let i = 0; i < 10; i++) {
    const targets: EffectTargets = {};
    for (const kind of kinds) {
      switch (kind) {
        case "player":
          targets.player = context.player !== undefined && random() < 0.5 && context.player !== seat ? context.player : pick(others);
          break;
        case "planet":
          targets.planet =
            (context.planet && random() < 0.4 ? context.planet : undefined) ??
            pick(random() < 0.4 && contextPlanets.length ? contextPlanets : random() < 0.4 ? mine : random() < 0.5 ? theirs : free);
          break;
        case "planets":
          targets.planets = [pick(mine), pick(mine)].filter((p, j, a): p is string => !!p && a.indexOf(p) === j);
          break;
        case "system":
          targets.system =
            context.system !== undefined && random() < 0.5
              ? context.system
              : state.tactical?.system !== undefined && random() < 0.3
                ? state.tactical.system
                : pick(random() < 0.6 ? systemsWithMine : allSystems);
          break;
        case "unit":
          targets.unit = context.unit !== undefined && random() < 0.5 ? context.unit : pick([...unitTypes]);
          break;
        case "units":
          targets.units = { [pick([...unitTypes])!]: 1 };
          break;
        case "technology": {
          const techs = random() < 0.5 ? player.technologies : technologies.map((t) => t.id).filter((t) => !player.technologies.includes(t));
          targets.technology = pick(techs);
          break;
        }
        case "card":
          targets.card =
            context.card && random() < 0.5
              ? context.card
              : pick([...player.actionCards, ...state.laws.map((l) => l.id), ...player.strategyCards.map((c) => c.id)]);
          break;
        case "cards":
          targets.cards = player.actionCards.slice(0, 1);
          break;
        case "amount":
          targets.amount = 1 + Math.floor(random() * 2);
          break;
        case "choice":
          targets.choice = pick([
            "tradeGood", "commodity", "tradeGoods", "commodities", "fighters", "destroyer",
            "infantry", "mech", "resources", "influence", "ready", "exhaust", ...strategyIds,
          ]);
          break;
        case "outcome":
          targets.outcome = pick(["For", "Against"]);
          break;
        case "systems":
          targets.systems = [pick(systemsWithMine)!, pick(systemsWithMine)!].filter((x) => x !== undefined);
          break;
        case "payment": {
          const planetsPaid = random() < 0.5 ? readyMine : readyMine.filter(() => random() < 0.5);
          targets.payment = { planets: planetsPaid, tradeGoods: random() < 0.5 ? 0 : player.tradeGoods };
          break;
        }
        case "pools": {
          const extra = 1 + Math.floor(random() * 3);
          targets.pools = { ...player.pools, tactic: player.pools.tactic + extra };
          break;
        }
        default:
          break;
      }
    }
    list.push(targets);
  }
  return list;
}

const ok = (state: GameState, seat: PlayerId, action: GameAction) => {
  try {
    return applyAction(state, seat, action).ok;
  } catch {
    return false;
  }
};

function cardPlayer(inner: Bot, random: () => number, odds: { play: number; component: number; gift: number }): Bot {
  const pick = <T>(list: T[]) => list[Math.floor(random() * list.length)];
  const shuffled = <T>(list: T[]) => {
    const out = [...list];
    for (let i = out.length - 1; i > 0; i--) {
      const j = Math.floor(random() * (i + 1));
      [out[i], out[j]] = [out[j], out[i]];
    }
    return out;
  };

  const own = (state: GameState, seat: PlayerId): GameAction | undefined => {
    const prompts = openPrompts(state);
    const prompt = prompts.find((p) => p.player === seat);
    if (prompt?.kind === "window" && prompt.options.length > 0 && random() < odds.play) {
      // A random option the engine accepts, with any targets that work.
      for (const reaction of shuffled(prompt.options)) {
        for (const targets of botTargets(state, seat, reaction, prompt.context, random)) {
          const action = reactionAction(reaction, targets, prompt.id);
          if (ok(state, seat, action)) return action;
        }
      }
      return undefined;
    }
    if (prompt?.kind === "effect") {
      return effectAnswers(state, prompt).find((a) => ok(state, seat, a));
    }
    if (prompts.length > 0) return undefined;

    // Offers made to this seat: accept notes.
    const offer = state.transactions.find((t) => t.to === seat);
    if (offer) {
      if ((offer.give.promissoryNotes ?? []).length > 0 && random() < 0.8) {
        return { type: "ANSWER_TRANSACTION", transaction: offer.id, accept: true };
      }
      return undefined;
    }

    if (state.phase !== "action" || state.activePlayer !== seat || state.tactical || state.strategic) return undefined;
    if (state.actionsThisTurn === 0 && random() < odds.component) {
      const options = componentActions(state, seat);
      if (options.length > 0) {
        for (const reaction of shuffled(options)) {
          for (const targets of botTargets(state, seat, reaction, {}, random)) {
            const action = reactionAction(reaction, targets);
            if (ok(state, seat, action)) return action;
          }
        }
      }
    }
    if (random() < odds.gift) {
      const notes = state.players[seat].promissoryNotes.filter((n) => n.owner === seat);
      if (notes.length > 0) {
        const note = pick(notes);
        for (const to of shuffled(state.seating.filter((id) => id !== seat))) {
          const action: GameAction = {
            type: "PROPOSE_TRANSACTION",
            to,
            give: { promissoryNotes: [note] },
            receive: {},
          };
          if (ok(state, seat, action)) return action;
        }
      }
    }
    return undefined;
  };

  return {
    name: `cards(${inner.name})`,
    description: "Plays cards and abilities at random around another bot.",
    async decide(state, seat) {
      const action = own(state, seat);
      if (action) return action;
      return inner.decide(state, seat);
    },
  };
}

// --- Playing and recording ------------------------------------------------------------

if (!values.out) throw new Error("--out DIR is required");
mkdirSync(values.out, { recursive: true });
const botNames = values.bots!.split(/,(?![^,:]*=)/);
const first = Number(values["first-seed"]);
const options = { ...DEFAULT_OPTIONS, factions: "all" as const };
const odds = { play: Number(values.play), component: Number(values.component), gift: Number(values.gift) };

for (const job of schedule(botNames, Array.from({ length: Number(values.seeds) }, (_, i) => first + i))) {
  const started = performance.now();
  const initial = testGame({
    seed: job.seed,
    factions: factionsFor(job.seed, options.factions),
    victoryPoints: options.victoryPoints,
    map: draftedMap(job.seed),
  });
  const random = mulberry32(job.seed * 7919 + job.rotation + 1);
  const lineup = job.lineup.map((name) => cardPlayer(botNamed(name), random, odds));
  const moves: { p: number; a: GameAction; d: string }[] = [];
  let state = initial;
  let fallbacks = 0;
  let endReason = "victory";
  while (state.phase !== "finished") {
    if (moves.length >= options.maxMoves) {
      endReason = "moveLimit";
      break;
    }
    const seat = waitingOn(state);
    if (seat === undefined) {
      endReason = "stalled";
      break;
    }
    let player = seat;
    let action: GameAction | undefined;
    try {
      action = await lineup[seat].decide(state, seat);
    } catch {
      action = undefined;
    }
    let result = action ? applyAction(state, seat, action) : undefined;
    if (!result?.ok) {
      const offer = openPrompts(state).length === 0 && state.transactions.find((t) => t.to === seat);
      if (offer) {
        action = { type: "ANSWER_TRANSACTION", transaction: offer.id, accept: false };
        result = applyAction(state, seat, action);
      }
    }
    if (!result?.ok) {
      fallbacks++;
      const fallback = botMove(state);
      if (fallback) {
        player = fallback.player;
        action = fallback.action;
        result = applyAction(state, player, action);
      }
    }
    // Last resorts for spots both bots get stuck in: Ceasefire forbids the
    // move they want, Public Disgrace returns the card they pick.
    if (!result?.ok && state.activePlayer !== undefined) {
      const id = state.activePlayer;
      const candidates: GameAction[] = [
        { type: "MOVE_SHIPS", moves: [], cargo: [] },
        ...(state.phase === "strategy"
          ? availableStrategyCards(state).map((card): GameAction => ({ type: "PICK_STRATEGY_CARD", card }))
          : []),
      ];
      for (const candidate of candidates) {
        const next = applyAction(state, id, candidate);
        if (next.ok) {
          player = id;
          action = candidate;
          result = next;
          break;
        }
      }
    }
    if (!result?.ok) {
      endReason = "stalled";
      break;
    }
    state = result.state;
    moves.push({ p: player, a: action!, d: digest(state) });
  }

  // Replay from the JSON starting state: the trace must reproduce exactly.
  let replay = JSON.parse(JSON.stringify(initial));
  moves.forEach((move, i) => {
    const next = applyAction(replay, move.p, move.a as never);
    if (!next.ok) throw new Error(`seed ${job.seed}: move ${i} rejected on replay: ${next.error}`);
    replay = next.state;
    if (digest(replay) !== move.d) throw new Error(`seed ${job.seed}: move ${i} differs on replay`);
  });

  const lines: string[] = [];
  lines.push(JSON.stringify({ seed: job.seed, rotation: job.rotation, lineup: job.lineup, start: digest(initial), initial }));
  for (const move of moves) lines.push(JSON.stringify(move));
  lines.push(JSON.stringify({ end: digest(replay), winner: state.winner ?? null, moves: moves.length }));
  const file = join(values.out, `${job.seed}-${job.rotation}.jsonl`);
  writeFileSync(file, lines.join("\n") + "\n");
  const played = moves.filter((m) => reactionOf(m.a)).length;
  console.log(
    `${file}: ${moves.length} moves, ${played} reactions played, ${fallbacks} fallbacks, ended ${endReason}, ${((performance.now() - started) / 1000).toFixed(0)} s`,
  );
}
