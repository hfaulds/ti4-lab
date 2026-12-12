/**
 * Trains the value network on recorded self-play and saves it as JSON.
 *
 *   yarn net:train --data arena-results/selfplay/scorer-v0 --out app/game/bots/net/models/v1.json
 *
 * Games, not positions, are split between training and validation, since
 * positions from one game share its outcome. Reports how well the network
 * predicts final victory points next to the hand-written value function.
 */
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { parseArgs } from "node:util";
import { loadGames, ROW_WIDTH } from "./dataset";
import { networkNamed } from "./models";
import { FEATURE_COUNT, FEATURE_NAMES } from "./features";
import {
  createNetwork,
  predict,
  predictRaw,
  random,
  saveNetwork,
  standardise,
  train,
  validationLoss,
} from "./mlp";

const { values } = parseArgs({
  options: {
    data: { type: "string" },
    out: { type: "string" },
    hidden: { type: "string", default: "64,32" },
    epochs: { type: "string", default: "30" },
    "learning-rate": { type: "string", default: "0.001" },
    "batch-size": { type: "string", default: "256" },
    "weight-decay": { type: "string", default: "0.0001" },
    validation: { type: "string", default: "0.15" },
    seed: { type: "string", default: "1" },
    horizon: { type: "string", default: "0" },
    bootstrap: { type: "string" },
    "bootstrap-share": { type: "string", default: "0.5" },
  },
});
if (!values.data || !values.out) {
  console.error(
    "yarn net:train --data DIR[,DIR...] --out FILE.json [--hidden 64,32] [--epochs N] [--learning-rate R] [--validation F]",
  );
  process.exit(1);
}

const seed = Number(values.seed);
const hidden = values.hidden!.split(",").filter(Boolean).map(Number);
const games = loadGames(values.data.split(","));

// Split by game, in an order fixed by the seed.
const rand = random(seed);
const shuffled = games
  .map((game) => ({ game, key: rand() }))
  .sort((a, b) => a.key - b.key)
  .map((g) => g.game);
const validationGames = Math.max(1, Math.round(shuffled.length * Number(values.validation)));
const validationSet = shuffled.slice(0, validationGames);
const trainingSet = shuffled.slice(validationGames);

/**
 * What a position is trained to predict. With no horizon, the seat's final
 * victory points. With a horizon of N, the hand-written value the same seat
 * had N samples later (or at its last sample): far less noisy than the
 * final score, and quicker to show what a move changed.
 *
 * With `--bootstrap MODEL`, the value N samples later is instead judged as a
 * bot using that model would judge it: `bootstrap-share` of the model's
 * prediction and the rest the hand-written value. Training each model on its
 * predecessor's later values is temporal-difference learning.
 */
const horizon = Number(values.horizon);
const evaluateAt = FEATURE_NAMES.indexOf("evaluate");
const teacher = values.bootstrap ? networkNamed(values.bootstrap) : undefined;
const teacherShare = Number(values["bootstrap-share"]);
if (teacher && horizon <= 0) throw new Error("--bootstrap needs a --horizon");
/** The value of a raw row, as the target sees it. */
function laterValue(rows: Float32Array, row: number) {
  const handWritten = rows[row * ROW_WIDTH + evaluateAt];
  if (!teacher) return handWritten;
  const x = rows.subarray(row * ROW_WIDTH, row * ROW_WIDTH + FEATURE_COUNT);
  return teacherShare * predictRaw(teacher, x) + (1 - teacherShare) * handWritten;
}
function targetsOf(rows: Float32Array) {
  const count = rows.length / ROW_WIDTH;
  const targets = new Float32Array(count);
  if (horizon <= 0) {
    for (let r = 0; r < count; r++) targets[r] = rows[r * ROW_WIDTH + FEATURE_COUNT + 1];
    return targets;
  }
  const bySeat = new Map<number, number[]>();
  for (let r = 0; r < count; r++) {
    const seat = rows[r * ROW_WIDTH + FEATURE_COUNT];
    let list = bySeat.get(seat);
    if (!list) bySeat.set(seat, (list = []));
    list.push(r);
  }
  for (const list of bySeat.values()) {
    list.forEach((r, i) => {
      const later = list[Math.min(i + horizon, list.length - 1)];
      targets[r] = laterValue(rows, later);
    });
  }
  return targets;
}

function assemble(set: typeof games) {
  const rows = set.reduce((n, g) => n + g.rows.length / ROW_WIDTH, 0);
  const inputs = new Float32Array(rows * FEATURE_COUNT);
  const targets = new Float32Array(rows);
  let row = 0;
  for (const game of set) {
    targets.set(targetsOf(game.rows), row);
    for (let at = 0; at < game.rows.length; at += ROW_WIDTH) {
      inputs.set(game.rows.subarray(at, at + FEATURE_COUNT), row * FEATURE_COUNT);
      row++;
    }
  }
  return { inputs, targets };
}
const training = assemble(trainingSet);
const validation = assemble(validationSet);
console.log(
  `${trainingSet.length} training games (${training.targets.length} positions), ${validationSet.length} validation games (${validation.targets.length} positions)`,
);

// Standardise with the training set's statistics.
const means = new Float32Array(FEATURE_COUNT);
const deviations = new Float32Array(FEATURE_COUNT);
const count = training.targets.length;
for (let f = 0; f < FEATURE_COUNT; f++) {
  let total = 0;
  for (let r = 0; r < count; r++) total += training.inputs[r * FEATURE_COUNT + f];
  const mean = total / count;
  let spread = 0;
  for (let r = 0; r < count; r++) spread += (training.inputs[r * FEATURE_COUNT + f] - mean) ** 2;
  means[f] = mean;
  // A feature that never varies is left as it is, less its mean.
  deviations[f] = Math.sqrt(spread / count) || 1;
}

const evaluateColumn = evaluateAt;
/** Least-squares fit of the target on one raw feature: the hand-written value's best case. */
function fitOn(column: number) {
  let sx = 0, sy = 0, sxx = 0, sxy = 0;
  for (let r = 0; r < count; r++) {
    const x = training.inputs[r * FEATURE_COUNT + column];
    const y = training.targets[r];
    sx += x; sy += y; sxx += x * x; sxy += x * y;
  }
  const slope = (count * sxy - sx * sy) / (count * sxx - sx * sx);
  const intercept = (sy - slope * sx) / count;
  let loss = 0;
  for (let r = 0; r < validation.targets.length; r++) {
    const x = validation.inputs[r * FEATURE_COUNT + column];
    loss += (intercept + slope * x - validation.targets[r]) ** 2;
  }
  return { slope, intercept, loss: loss / validation.targets.length };
}
const meanTarget = training.targets.reduce((a, b) => a + b, 0) / count;
const constantLoss =
  validation.targets.reduce((sum, y) => sum + (y - meanTarget) ** 2, 0) / validation.targets.length;
const handWritten = fitOn(evaluateColumn);
const vpOnly = fitOn(FEATURE_NAMES.indexOf("vp"));

const network = createNetwork([...FEATURE_NAMES], means, deviations, hidden, seed);
for (const set of [training, validation]) {
  for (let r = 0; r < set.targets.length; r++) {
    standardise(network, set.inputs.subarray(r * FEATURE_COUNT, (r + 1) * FEATURE_COUNT));
  }
}
// Start the output at the mean, so early epochs learn shape, not offset.
network.skip.biases[0] = meanTarget;

console.log("Validation mean squared error, in victory points squared:");
console.log(`  always the mean                 ${constantLoss.toFixed(3)}`);
console.log(`  current victory points, fitted  ${vpOnly.loss.toFixed(3)}`);
console.log(`  hand-written value, fitted      ${handWritten.loss.toFixed(3)}`);
console.log(`  untrained network               ${validationLoss(network, validation.inputs, validation.targets).toFixed(3)}`);

const started = performance.now();
const loss = train(network, training.inputs, training.targets, validation.inputs, validation.targets, {
  epochs: Number(values.epochs),
  batchSize: Number(values["batch-size"]),
  learningRate: Number(values["learning-rate"]),
  weightDecay: Number(values["weight-decay"]),
  seed,
  onEpoch: (epoch, trainLoss, validationLoss) =>
    console.log(
      `  epoch ${String(epoch).padStart(3)}  train ${trainLoss.toFixed(3)}  validation ${validationLoss.toFixed(3)}  ${((performance.now() - started) / 1000).toFixed(0)}s`,
    ),
});

/**
 * How often a score orders the seats at one moment of a game the way their
 * final victory points do. Each moment's rows are the seats in seating
 * order, so a seat no later than the one before starts the next moment.
 */
function orderingAccuracy(score: (row: number) => number) {
  let right = 0;
  let pairs = 0;
  let row = 0;
  for (const game of validationSet) {
    const rows = game.rows.length / ROW_WIDTH;
    const seat = (r: number) => game.rows[r * ROW_WIDTH + FEATURE_COUNT];
    const final = (r: number) => game.rows[r * ROW_WIDTH + FEATURE_COUNT + 1];
    let start = 0;
    while (start < rows) {
      let end = start + 1;
      while (end < rows && seat(end) > seat(end - 1)) end++;
      for (let a = start; a < end; a++) {
        for (let b = a + 1; b < end; b++) {
          if (final(a) === final(b)) continue;
          pairs++;
          if (score(row + a) > score(row + b) === final(a) > final(b)) right++;
        }
      }
      start = end;
    }
    row += rows;
  }
  return pairs ? right / pairs : 0;
}
const rawEvaluate = (row: number) =>
  validation.inputs[row * FEATURE_COUNT + evaluateColumn] * deviations[evaluateColumn] + means[evaluateColumn];
const networkScore = (row: number) =>
  predict(network, validation.inputs.subarray(row * FEATURE_COUNT, (row + 1) * FEATURE_COUNT));

const result = {
  validationLoss: loss,
  constantLoss,
  handWrittenLoss: handWritten.loss,
  vpOnlyLoss: vpOnly.loss,
  handWrittenOrdering: orderingAccuracy(rawEvaluate),
  networkOrdering: orderingAccuracy(networkScore),
};
console.log(
  `Best validation error ${loss.toFixed(3)} (hand-written ${handWritten.loss.toFixed(3)}).\n` +
    `Orders seats at the same moment by final score: network ${(result.networkOrdering * 100).toFixed(1)}%, hand-written ${(result.handWrittenOrdering * 100).toFixed(1)}%.`,
);

mkdirSync(dirname(values.out), { recursive: true });
writeFileSync(
  values.out,
  JSON.stringify(
    saveNetwork(network, {
      data: values.data,
      hidden,
      epochs: Number(values.epochs),
      learningRate: Number(values["learning-rate"]),
      horizon,
      bootstrap: values.bootstrap,
      bootstrapShare: values.bootstrap ? teacherShare : undefined,
      trainingGames: trainingSet.length,
      trainingPositions: count,
      ...result,
    }),
  ),
);
console.log(`Saved ${values.out}`);
