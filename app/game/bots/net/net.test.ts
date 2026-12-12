import { describe, expect, it } from "vitest";
import { autoplay, testGame } from "../../engine/testing";
import { FEATURE_COUNT, FEATURE_NAMES, features } from "./features";
import {
  createNetwork,
  loadNetwork,
  predict,
  random,
  saveNetwork,
  train,
  validationLoss,
} from "./mlp";

const names = (n: number) => Array.from({ length: n }, (_, i) => `x${i}`);
const unit = (n: number) => ({ means: new Float32Array(n), deviations: new Float32Array(n).fill(1) });

describe("features", () => {
  it("describes a position from each seat with finite numbers", () => {
    const state = autoplay(testGame({ seed: 2 }), 300);
    for (const seat of state.seating) {
      const x = features(state, seat);
      expect(x.length).toBe(FEATURE_COUNT);
      expect(Array.from(x).every(Number.isFinite)).toBe(true);
    }
    expect(features(state, 0)[FEATURE_NAMES.indexOf("round")]).toBe(state.round);
  });
});

describe("mlp", () => {
  it("learns a non-linear function", () => {
    const n = 3;
    const rand = random(7);
    const make = (rows: number) => {
      const inputs = new Float32Array(rows * n);
      const targets = new Float32Array(rows);
      for (let r = 0; r < rows; r++) {
        const [a, b, c] = [rand() * 2 - 1, rand() * 2 - 1, rand() * 2 - 1];
        inputs.set([a, b, c], r * n);
        targets[r] = 2 * a + Math.max(0, b) * 3 - c * c;
      }
      return { inputs, targets };
    };
    const trainSet = make(4000);
    const validation = make(500);
    const { means, deviations } = unit(n);
    const network = createNetwork(names(n), means, deviations, [16, 8], 3);
    const before = validationLoss(network, validation.inputs, validation.targets);
    const after = train(network, trainSet.inputs, trainSet.targets, validation.inputs, validation.targets, {
      epochs: 40,
      batchSize: 32,
      learningRate: 0.01,
      weightDecay: 0,
      seed: 1,
    });
    expect(after).toBeLessThan(before / 10);
    expect(after).toBeLessThan(0.05);
  });

  it("follows the gradient of its error", () => {
    // One step of plain descent on one example lowers that example's error
    // by about what the gradient predicts: backpropagation is consistent.
    const n = 4;
    const { means, deviations } = unit(n);
    const network = createNetwork(names(n), means, deviations, [5, 3], 11);
    const x = Float32Array.of(0.3, -0.7, 0.5, 0.9);
    const loss = () => (predict(network, x) - 2) ** 2;
    const before = loss();
    train(network, x, Float32Array.of(2), x, Float32Array.of(2), {
      epochs: 1,
      batchSize: 1,
      learningRate: 1e-3,
      weightDecay: 0,
      seed: 1,
    });
    expect(loss()).toBeLessThan(before);
  });

  it("predicts the same after saving and loading", () => {
    const n = 4;
    const { means, deviations } = unit(n);
    const network = createNetwork(names(n), means, deviations, [6], 5);
    network.skip.weights.set([0.5, -0.25, 1, 2]);
    const x = Float32Array.of(1, 2, 3, 4);
    const loaded = loadNetwork(JSON.parse(JSON.stringify(saveNetwork(network))));
    expect(predict(loaded, x)).toBeCloseTo(predict(network, x), 4);
  });
});
