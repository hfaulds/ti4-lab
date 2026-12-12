/**
 * What strategy cards are worth, from recorded picks, and a card model for
 * the bot to pick by.
 *
 *   yarn cards:analyze --data arena-results/picks/v1 --out app/game/bots/cards/models/v1.json
 *
 * Only random picks are used to value cards: a bot's own picks follow its
 * ranking, so whoever picks first always takes the same card. Random picks
 * are still drawn from what was left, so every estimate controls for pick
 * position, round, victory points and faction.
 *
 * The outcome is the change in the bot's blended value from the pick to the
 * start of the next round, in victory points; victory points gained over
 * the round are reported alongside.
 */
import { readdirSync, readFileSync, mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { parseArgs } from "node:util";
import { StrategyKind } from "../../engine/strategic";
import { CARD_VALUES } from "../plans";
import { FEATURE_NAMES } from "../net/features";
import { CardModel, CONTEXT_FEATURES } from "./model";
import { PickRecord } from "./picks";

const { values } = parseArgs({
  options: {
    data: { type: "string" },
    out: { type: "string" },
    validation: { type: "string", default: "0.2" },
    /** value: blended value a round on; vp2: VP gained over two rounds; final: VP gained by the game's end. */
    outcome: { type: "string", default: "value" },
  },
});
if (!values.data) {
  console.error("yarn cards:analyze --data DIR[,DIR...] [--out MODEL.json]");
  process.exit(1);
}

const CARDS = Object.keys(CARD_VALUES) as StrategyKind[];
const picks: PickRecord[] = values.data
  .split(",")
  .flatMap((dir) =>
    readdirSync(dir)
      .filter((f) => /^\d+-\d+\.json$/.test(f))
      .flatMap((f) => JSON.parse(readFileSync(join(dir, f), "utf8")) as PickRecord[]),
  )
  .filter((p) => p.value1 !== undefined && p.vp1 !== undefined);
const random = picks.filter((p) => p.random);
const OUTCOMES: Record<string, (p: PickRecord) => number> = {
  value: (p) => p.value1! - p.value0,
  vp2: (p) => p.vp2! - p.vp0,
  final: (p) => p.finalVp! - p.vp0,
};
const outcome = OUTCOMES[values.outcome!];
if (!outcome) {
  console.error(`--outcome must be one of ${Object.keys(OUTCOMES).join(", ")}`);
  process.exit(1);
}
const vpGain = (p: PickRecord) => p.vp1! - p.vp0;
const factions = [...new Set(picks.map((p) => p.faction))].sort();
console.log(
  `${picks.length} picks from ${new Set(picks.map((p) => p.seed)).size} games; ${random.length} at random. ${factions.length} factions.`,
);

// --- Linear algebra -------------------------------------------------------

/** Solves (XᵀX + diag(penalty)) w = Xᵀy; also returns the inverse's diagonal for errors. */
function ridge(rows: number[][], y: number[], penalty: number[]) {
  const p = penalty.length;
  const a = Array.from({ length: p }, () => new Float64Array(p));
  const b = new Float64Array(p);
  rows.forEach((x, r) => {
    for (let i = 0; i < p; i++) {
      if (x[i] === 0) continue;
      b[i] += x[i] * y[r];
      for (let j = 0; j < p; j++) a[i][j] += x[i] * x[j];
    }
  });
  for (let i = 0; i < p; i++) a[i][i] += penalty[i] + 1e-9;
  // Gauss–Jordan on [A | I | b].
  const inv = Array.from({ length: p }, (_, i) => {
    const row = new Float64Array(p);
    row[i] = 1;
    return row;
  });
  for (let col = 0; col < p; col++) {
    let pivot = col;
    for (let r = col + 1; r < p; r++) if (Math.abs(a[r][col]) > Math.abs(a[pivot][col])) pivot = r;
    [a[col], a[pivot]] = [a[pivot], a[col]];
    [inv[col], inv[pivot]] = [inv[pivot], inv[col]];
    [b[col], b[pivot]] = [b[pivot], b[col]];
    const d = a[col][col];
    for (let j = 0; j < p; j++) {
      a[col][j] /= d;
      inv[col][j] /= d;
    }
    b[col] /= d;
    for (let r = 0; r < p; r++) {
      if (r === col || a[r][col] === 0) continue;
      const f = a[r][col];
      for (let j = 0; j < p; j++) {
        a[r][j] -= f * a[col][j];
        inv[r][j] -= f * inv[col][j];
      }
      b[r] -= f * b[col];
    }
  }
  const w = Array.from(b);
  let rss = 0;
  rows.forEach((x, r) => {
    let fit = 0;
    for (let i = 0; i < p; i++) fit += x[i] * w[i];
    rss += (y[r] - fit) ** 2;
  });
  const sigma2 = rss / Math.max(1, rows.length - p);
  return {
    w,
    se: inv.map((row, i) => Math.sqrt(sigma2 * row[i])),
    /** Standard error of Σ cᵢwᵢ. */
    contrastSe: (c: number[]) => {
      let v = 0;
      for (let i = 0; i < p; i++) {
        if (!c[i]) continue;
        for (let j = 0; j < p; j++) if (c[j]) v += c[i] * inv[i][j] * c[j];
      }
      return Math.sqrt(sigma2 * Math.max(0, v));
    },
  };
}

const predictRow = (w: number[], x: number[]) => x.reduce((sum, v, i) => sum + v * w[i], 0);

// --- Features --------------------------------------------------------------

const featureAt = (name: string) => (FEATURE_NAMES as readonly string[]).indexOf(name);
const contextColumns = CONTEXT_FEATURES.map(featureAt);
const means = contextColumns.map((c) => random.reduce((s, p) => s + p.x[c], 0) / random.length);
const deviations = contextColumns.map(
  (c, k) =>
    Math.sqrt(random.reduce((s, p) => s + (p.x[c] - means[k]) ** 2, 0) / random.length) || 1,
);
const contextOf = (p: PickRecord) => contextColumns.map((c, k) => (p.x[c] - means[k]) / deviations[k]);
const MAX_PICK = 6;

/** Columns that do not depend on the card: they absorb who was better placed to begin with. */
function controls(p: PickRecord, z: number[]) {
  const pick = Array.from({ length: MAX_PICK }, (_, i) => (Math.min(p.pickIndex, MAX_PICK - 1) === i ? 1 : 0));
  const faction = factions.map((f) => (p.faction === f ? 1 : 0));
  return [1, ...pick.slice(1), ...z, ...faction.slice(1)];
}

type Design = {
  name: string;
  row: (p: PickRecord) => number[];
  /** Penalty per column. */
  penalty: (lambda: number) => number[];
};

const cardDummies = (p: PickRecord) => CARDS.map((c) => (p.card === c ? 1 : 0));
const controlCount = controls(random[0], contextOf(random[0])).length;

const designs: Design[] = [
  {
    name: "position only (no card)",
    row: (p) => controls(p, contextOf(p)),
    penalty: () => Array(controlCount).fill(1e-3),
  },
  {
    name: "+ one value per card (the fixed ranking's kind)",
    row: (p) => [...controls(p, contextOf(p)), ...cardDummies(p), p.bonus],
    penalty: () => [...Array(controlCount).fill(1e-3), ...Array(CARDS.length + 1).fill(1)],
  },
  {
    name: "+ card × round",
    row: (p) => {
      const z = contextOf(p);
      const d = cardDummies(p);
      return [...controls(p, z), ...d, p.bonus, ...d.map((v) => v * z[0])];
    },
    penalty: (l) => [...Array(controlCount).fill(1e-3), ...Array(CARDS.length + 1).fill(1), ...Array(CARDS.length).fill(l)],
  },
  {
    name: "+ card × position (all context)",
    row: (p) => {
      const z = contextOf(p);
      const d = cardDummies(p);
      return [...controls(p, z), ...d, p.bonus, ...d.flatMap((v) => z.map((zk) => v * zk))];
    },
    penalty: (l) => [
      ...Array(controlCount).fill(1e-3),
      ...Array(CARDS.length + 1).fill(1),
      ...Array(CARDS.length * contextColumns.length).fill(l),
    ],
  },
  {
    name: "+ card × position + card × faction",
    row: (p) => {
      const z = contextOf(p);
      const d = cardDummies(p);
      return [
        ...controls(p, z),
        ...d,
        p.bonus,
        ...d.flatMap((v) => z.map((zk) => v * zk)),
        ...d.flatMap((v) => factions.map((f) => (v && p.faction === f ? 1 : 0))),
      ];
    },
    penalty: (l) => [
      ...Array(controlCount).fill(1e-3),
      ...Array(CARDS.length + 1).fill(1),
      ...Array(CARDS.length * contextColumns.length).fill(l),
      ...Array(CARDS.length * factions.length).fill(l),
    ],
  },
];

// Hold out whole games.
const holdOut = (p: PickRecord) => (p.seed * 2654435761) % 1000 < 1000 * Number(values.validation);
const train = random.filter((p) => !holdOut(p));
const test = random.filter(holdOut);
const mse = (w: number[], d: Design, set: PickRecord[]) =>
  set.reduce((s, p) => s + (outcome(p) - predictRow(w, d.row(p))) ** 2, 0) / set.length;

// --- 1. What each card is worth --------------------------------------------

const pct = (n: number) => `${(n * 100).toFixed(0)}%`;
const signed = (n: number, digits = 2) => `${n >= 0 ? "+" : ""}${n.toFixed(digits)}`;
const pad = (s: string, n: number) => s.padEnd(n);

function cardEffects(set: PickRecord[], y: (p: PickRecord) => number) {
  const d = designs[1];
  const { w, se, contrastSe } = ridge(set.map(d.row), set.map(y), d.penalty(0));
  const effects = CARDS.map((_, c) => w[controlCount + c]);
  const mean = effects.reduce((a, b) => a + b, 0) / effects.length;
  // The intercept and the card indicators are collinear, so a card's own error is meaningless:
  // report the error of (card − average card).
  const contrast = (c: number) => {
    const v = Array(w.length).fill(0);
    CARDS.forEach((_, k) => (v[controlCount + k] = (k === c ? 1 : 0) - 1 / CARDS.length));
    return v;
  };
  return {
    effects: effects.map((e) => e - mean),
    se: CARDS.map((_, c) => contrastSe(contrast(c))),
    bonus: w[controlCount + CARDS.length],
    bonusSe: se[controlCount + CARDS.length],
  };
}

const value = cardEffects(random, outcome);
const vp = cardEffects(random, vpGain);
const greedy = picks.filter((p) => !p.random);
console.log(
  "\n1. What each card is worth: random picks, relative to the average card, with position, round, VP, faction and pick order held fixed",
);
console.log(
  `${pad("card", 13)}${pad("random picks", 14)}${pad("value a round on", 20)}${pad("VP that round", 18)}${pad("ranking", 9)}taken by the bot's own picks`,
);
CARDS.forEach((card, c) => {
  const n = random.filter((p) => p.card === card).length;
  console.log(
    `${pad(card, 13)}${pad(String(n), 14)}${pad(`${signed(value.effects[c])} ± ${value.se[c].toFixed(2)}`, 20)}${pad(`${signed(vp.effects[c])} ± ${vp.se[c].toFixed(2)}`, 18)}${pad(String(CARD_VALUES[card]), 9)}${pct(greedy.filter((p) => p.card === card).length / greedy.length)}`,
  );
});
console.log(`one trade good on the card: ${signed(value.bonus, 3)} ± ${value.bonusSe.toFixed(3)} value`);

// --- 2. By round -------------------------------------------------------------

const BUCKETS: [string, (r: number) => boolean][] = [
  ["rounds 1–2", (r) => r <= 2],
  ["rounds 3–4", (r) => r >= 3 && r <= 4],
  ["rounds 5–6", (r) => r >= 5 && r <= 6],
  ["rounds 7+", (r) => r >= 7],
];
console.log("\n2. By round: value a round on, relative to the average card in those rounds");
console.log(pad("card", 13) + BUCKETS.map(([name]) => pad(name, 17)).join(""));
const byRound = BUCKETS.map(([, test]) => cardEffects(random.filter((p) => test(p.round)), outcome));
CARDS.forEach((card, c) => {
  console.log(
    pad(card, 13) +
      byRound.map((b) => pad(`${signed(b.effects[c])} ± ${b.se[c].toFixed(2)}`, 17)).join(""),
  );
});
console.log(pad("random picks", 13) + BUCKETS.map(([, t]) => pad(String(random.filter((p) => t(p.round)).length), 17)).join(""));

// --- 3. The fitted models ----------------------------------------------------

console.log("\n3. How well each model predicts held-out games (mean squared error of value a round on)");
const LAMBDAS = [1, 10, 30, 100, 300, 1000, 3000, 10000, 30000, 100000];
const fitted = designs.map((d) => {
  const xs = train.map(d.row);
  const ys = train.map(outcome);
  let best = { lambda: 0, error: Infinity, w: [] as number[] };
  for (const lambda of d.name.startsWith("+ card ×") ? LAMBDAS : [0]) {
    const { w } = ridge(xs, ys, d.penalty(lambda));
    const error = mse(w, d, test);
    if (error < best.error) best = { lambda, error, w };
  }
  return { design: d, ...best };
});
const baseError = fitted[0].error;
for (const f of fitted) {
  console.log(
    `  ${pad(f.design.name, 52)}${f.error.toFixed(4)}  (${signed(((baseError - f.error) / baseError) * 100, 2)}% vs position only${f.lambda ? `; penalty ${f.lambda}` : ""})`,
  );
}

// --- 4. The model's choices ---------------------------------------------------

const full = fitted[fitted.length - 1];
const best = fitted.slice(1).reduce((a, b) => (b.error < a.error ? b : a));
console.log(`\nBest on held-out games: ${best.design.name}.`);

/** Refit the full model on every random pick at its chosen penalty, and save it. */
const final = ridge(random.map(full.design.row), random.map(outcome), full.design.penalty(full.lambda));
const at = controlCount;
const model: CardModel = {
  cards: CARDS,
  context: [...CONTEXT_FEATURES],
  means,
  deviations,
  base: CARDS.map((_, c) => final.w[at + c]),
  bonus: final.w[at + CARDS.length],
  slopes: CARDS.map((_, c) =>
    contextColumns.map((_, k) => final.w[at + CARDS.length + 1 + c * contextColumns.length + k]),
  ),
  factions: Object.fromEntries(
    factions.map((f, fi) => [
      f,
      CARDS.map((_, c) => final.w[at + CARDS.length + 1 + CARDS.length * contextColumns.length + c * factions.length + fi]),
    ]),
  ),
  fit: {
    data: values.data,
    outcome: values.outcome,
    picks: picks.length,
    randomPicks: random.length,
    penalty: full.lambda,
    heldOutError: full.error,
    positionOnlyError: baseError,
    oneValuePerCardError: fitted[1].error,
  },
};

// How the full model's values for a card spread across the positions in the data.
console.log("\n4. The full model: what it thinks each card is worth across recorded positions (value a round on)");
console.log(`${pad("card", 13)}${pad("average", 10)}${pad("10th–90th percentile", 24)}strongest context effects (per standard deviation)`);
const valueOf = (p: PickRecord, c: number) => {
  const z = contextOf(p);
  return (
    model.base[c] +
    z.reduce((s, zk, k) => s + model.slopes[c][k] * zk, 0) +
    (model.factions[p.faction]?.[c] ?? 0)
  );
};
CARDS.forEach((card, c) => {
  const vs = picks.map((p) => valueOf(p, c)).sort((a, b) => a - b);
  const avg = vs.reduce((a, b) => a + b, 0) / vs.length;
  const top = CONTEXT_FEATURES.map((name, k) => ({ name, w: model.slopes[c][k] }))
    .sort((a, b) => Math.abs(b.w) - Math.abs(a.w))
    .slice(0, 3)
    .map((t) => `${t.name} ${signed(t.w)}`)
    .join(", ");
  console.log(
    `${pad(card, 13)}${pad(signed(avg), 10)}${pad(`${signed(vs[Math.floor(vs.length * 0.1)])} to ${signed(vs[Math.floor(vs.length * 0.9)])}`, 24)}${top}`,
  );
});

console.log("\nLargest faction adjustments:");
const factionEffects = factions
  .flatMap((f) => CARDS.map((card, c) => ({ f, card, v: model.factions[f][c] })))
  .sort((a, b) => Math.abs(b.v) - Math.abs(a.v))
  .slice(0, 10);
for (const e of factionEffects) console.log(`  ${pad(e.f, 9)} ${pad(e.card, 13)}${signed(e.v)}`);

// Where the model would pick differently from the bot's own picks.
let differ = 0;
let gain = 0;
for (const p of greedy) {
  const options = p.available.map((a) => ({
    card: a.card,
    v: valueOf(p, CARDS.indexOf(a.card)) + model.bonus * a.bonus,
  }));
  const top = options.reduce((a, b) => (b.v > a.v ? b : a));
  const chosen = options.find((o) => o.card === p.card)!;
  if (top.card !== p.card) differ++;
  gain += top.v - chosen.v;
}
console.log(
  `\nOn the bot's own picks, the model would choose differently ${pct(differ / greedy.length)} of the time, for a predicted ${signed(gain / greedy.length, 3)} value per pick (optimistic: the same data chose the model).`,
);

if (values.out) {
  mkdirSync(dirname(values.out), { recursive: true });
  writeFileSync(values.out, JSON.stringify(model, null, 1));
  console.log(`Saved ${values.out}`);
}
