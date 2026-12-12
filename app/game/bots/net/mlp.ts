/**
 * A small fully connected network: features in, one number out, with ReLU
 * hidden layers and a linear path straight from the inputs to the output.
 * The linear path lets it start as a weighted sum of the features, so the
 * hidden layers only need to learn what a sum misses.
 *
 * Inputs are standardised with the training data's means and deviations,
 * which are saved with the weights.
 */

export type Layer = {
  inputs: number;
  outputs: number;
  /** Row-major, `outputs` rows of `inputs` weights. */
  weights: Float32Array;
  biases: Float32Array;
};

export type Network = {
  featureNames: string[];
  means: Float32Array;
  deviations: Float32Array;
  hidden: Layer[];
  /** From the last hidden layer to the output. */
  output: Layer;
  /** From the standardised inputs to the output. */
  skip: Layer;
};

/** A network as saved to disk. */
export type SavedNetwork = {
  featureNames: string[];
  means: number[];
  deviations: number[];
  hidden: SavedLayer[];
  output: SavedLayer;
  skip: SavedLayer;
  /** How it was trained, for the record. */
  training?: Record<string, unknown>;
};
type SavedLayer = { inputs: number; outputs: number; weights: number[]; biases: number[] };

/** A seeded generator, so training runs repeat. */
export function random(seed: number) {
  let s = seed | 0 || 1;
  return () => {
    s ^= s << 13;
    s ^= s >>> 17;
    s ^= s << 5;
    return (s >>> 0) / 4294967296;
  };
}

function layer(inputs: number, outputs: number, rand: () => number, scale: number): Layer {
  const weights = new Float32Array(inputs * outputs);
  // He initialisation, from uniform draws.
  const bound = scale * Math.sqrt(6 / inputs);
  for (let i = 0; i < weights.length; i++) weights[i] = (rand() * 2 - 1) * bound;
  return { inputs, outputs, weights, biases: new Float32Array(outputs) };
}

export function createNetwork(
  featureNames: string[],
  means: Float32Array,
  deviations: Float32Array,
  sizes: number[],
  seed = 1,
): Network {
  const rand = random(seed);
  const hidden: Layer[] = [];
  let inputs = featureNames.length;
  for (const size of sizes) {
    hidden.push(layer(inputs, size, rand, 1));
    inputs = size;
  }
  return {
    featureNames,
    means,
    deviations,
    hidden,
    // Small output weights: the network starts close to the linear path.
    output: layer(inputs, 1, rand, 0.1),
    skip: layer(featureNames.length, 1, rand, 0),
  };
}

/** Standardises raw features in place. */
export function standardise(network: Network, x: Float32Array) {
  for (let i = 0; i < x.length; i++) {
    x[i] = (x[i] - network.means[i]) / network.deviations[i];
  }
  return x;
}

function forwardLayer(layer: Layer, input: Float32Array, out: Float32Array, relu: boolean) {
  const { inputs, outputs, weights, biases } = layer;
  for (let o = 0; o < outputs; o++) {
    let total = biases[o];
    const row = o * inputs;
    for (let i = 0; i < inputs; i++) total += weights[row + i] * input[i];
    out[o] = relu && total < 0 ? 0 : total;
  }
}

/** Activations kept from a forward pass, for training. */
type Trace = { activations: Float32Array[]; value: number };

function forward(network: Network, x: Float32Array): Trace {
  const activations = [x];
  let current = x;
  for (const layer of network.hidden) {
    const next = new Float32Array(layer.outputs);
    forwardLayer(layer, current, next, true);
    activations.push(next);
    current = next;
  }
  const out = new Float32Array(1);
  forwardLayer(network.output, current, out, false);
  const skip = new Float32Array(1);
  forwardLayer(network.skip, x, skip, false);
  return { activations, value: out[0] + skip[0] };
}

/** The network's output for standardised features. */
export const predict = (network: Network, x: Float32Array) => forward(network, x).value;

/** The network's output for raw features, which are copied, not changed. */
export const predictRaw = (network: Network, raw: Float32Array) =>
  predict(network, standardise(network, Float32Array.from(raw)));

// --- Training -------------------------------------------------------------

type Gradients = { weights: Float32Array; biases: Float32Array };

const zeroLike = (layer: Layer): Gradients => ({
  weights: new Float32Array(layer.weights.length),
  biases: new Float32Array(layer.biases.length),
});

const layersOf = (network: Network) => [...network.hidden, network.output, network.skip];

/**
 * Adds one example's gradients of squared error, halved, to `grads`, which
 * follow `layersOf`. Returns the squared error.
 */
function backward(network: Network, x: Float32Array, target: number, grads: Gradients[]) {
  const trace = forward(network, x);
  const error = trace.value - target;
  const hiddenCount = network.hidden.length;

  // Output and skip layers: d(loss)/d(output) is the error.
  const accumulate = (layer: Layer, grad: Gradients, input: Float32Array, delta: Float32Array) => {
    for (let o = 0; o < layer.outputs; o++) {
      const d = delta[o];
      if (d === 0) continue;
      grad.biases[o] += d;
      const row = o * layer.inputs;
      for (let i = 0; i < layer.inputs; i++) grad.weights[row + i] += d * input[i];
    }
  };
  const errorDelta = Float32Array.of(error);
  accumulate(network.output, grads[hiddenCount], trace.activations[hiddenCount], errorDelta);
  accumulate(network.skip, grads[hiddenCount + 1], x, errorDelta);

  // Back through the hidden layers.
  let delta = new Float32Array(network.output.inputs);
  for (let i = 0; i < delta.length; i++) delta[i] = error * network.output.weights[i];
  for (let l = hiddenCount - 1; l >= 0; l--) {
    const layer = network.hidden[l];
    const out = trace.activations[l + 1];
    for (let o = 0; o < delta.length; o++) if (out[o] <= 0) delta[o] = 0;
    accumulate(layer, grads[l], trace.activations[l], delta);
    if (l === 0) break;
    const previous = new Float32Array(layer.inputs);
    for (let o = 0; o < layer.outputs; o++) {
      const d = delta[o];
      if (d === 0) continue;
      const row = o * layer.inputs;
      for (let i = 0; i < layer.inputs; i++) previous[i] += d * layer.weights[row + i];
    }
    delta = previous;
  }
  return error * error;
}

export type TrainingOptions = {
  epochs: number;
  batchSize: number;
  learningRate: number;
  /** Decoupled weight decay, per step, relative to the learning rate. */
  weightDecay: number;
  seed: number;
  /** Called after each epoch with the mean squared errors. */
  onEpoch?: (epoch: number, trainLoss: number, validationLoss: number) => void;
};

/**
 * Trains with Adam on standardised `inputs` (rows of `FEATURE_COUNT`) and
 * `targets`; keeps the weights from the epoch with the lowest validation
 * error.
 */
export function train(
  network: Network,
  inputs: Float32Array,
  targets: Float32Array,
  validationInputs: Float32Array,
  validationTargets: Float32Array,
  options: TrainingOptions,
) {
  const width = network.featureNames.length;
  const count = targets.length;
  const layers = layersOf(network);
  const moments = layers.map(zeroLike);
  const squares = layers.map(zeroLike);
  const rand = random(options.seed);
  const order = Array.from({ length: count }, (_, i) => i);
  const beta1 = 0.9;
  const beta2 = 0.999;
  let step = 0;
  let best = { loss: validationLoss(network, validationInputs, validationTargets), weights: snapshot(layers) };

  for (let epoch = 1; epoch <= options.epochs; epoch++) {
    for (let i = count - 1; i > 0; i--) {
      const j = Math.floor(rand() * (i + 1));
      [order[i], order[j]] = [order[j], order[i]];
    }
    let total = 0;
    for (let start = 0; start < count; start += options.batchSize) {
      const end = Math.min(count, start + options.batchSize);
      const grads = layers.map(zeroLike);
      for (let k = start; k < end; k++) {
        const row = order[k];
        total += backward(network, inputs.subarray(row * width, (row + 1) * width), targets[row], grads);
      }
      step++;
      const size = end - start;
      const rate = options.learningRate;
      const correction1 = 1 - beta1 ** step;
      const correction2 = 1 - beta2 ** step;
      layers.forEach((layer, l) => {
        const update = (params: Float32Array, grad: Float32Array, m: Float32Array, v: Float32Array, decay: boolean) => {
          for (let p = 0; p < params.length; p++) {
            const g = grad[p] / size;
            m[p] = beta1 * m[p] + (1 - beta1) * g;
            v[p] = beta2 * v[p] + (1 - beta2) * g * g;
            const adjusted = m[p] / correction1 / (Math.sqrt(v[p] / correction2) + 1e-8);
            params[p] -= rate * (adjusted + (decay ? options.weightDecay * params[p] : 0));
          }
        };
        update(layer.weights, grads[l].weights, moments[l].weights, squares[l].weights, true);
        update(layer.biases, grads[l].biases, moments[l].biases, squares[l].biases, false);
      });
    }
    const loss = validationLoss(network, validationInputs, validationTargets);
    options.onEpoch?.(epoch, total / count, loss);
    if (loss < best.loss) best = { loss, weights: snapshot(layers) };
  }
  restore(layers, best.weights);
  return best.loss;
}

const snapshot = (layers: Layer[]) =>
  layers.map((layer) => ({ weights: layer.weights.slice(), biases: layer.biases.slice() }));

function restore(layers: Layer[], saved: ReturnType<typeof snapshot>) {
  layers.forEach((layer, l) => {
    layer.weights.set(saved[l].weights);
    layer.biases.set(saved[l].biases);
  });
}

/** Mean squared error over standardised rows. */
export function validationLoss(network: Network, inputs: Float32Array, targets: Float32Array) {
  const width = network.featureNames.length;
  let total = 0;
  for (let row = 0; row < targets.length; row++) {
    const error = predict(network, inputs.subarray(row * width, (row + 1) * width)) - targets[row];
    total += error * error;
  }
  return targets.length ? total / targets.length : 0;
}

// --- Saving ---------------------------------------------------------------

const saveLayer = (layer: Layer): SavedLayer => ({
  inputs: layer.inputs,
  outputs: layer.outputs,
  weights: Array.from(layer.weights, (w) => Number(w.toPrecision(6))),
  biases: Array.from(layer.biases, (b) => Number(b.toPrecision(6))),
});

const loadLayer = (layer: SavedLayer): Layer => ({
  inputs: layer.inputs,
  outputs: layer.outputs,
  weights: Float32Array.from(layer.weights),
  biases: Float32Array.from(layer.biases),
});

export const saveNetwork = (network: Network, training?: Record<string, unknown>): SavedNetwork => ({
  featureNames: network.featureNames,
  means: Array.from(network.means),
  deviations: Array.from(network.deviations),
  hidden: network.hidden.map(saveLayer),
  output: saveLayer(network.output),
  skip: saveLayer(network.skip),
  training,
});

export const loadNetwork = (saved: SavedNetwork): Network => ({
  featureNames: saved.featureNames,
  means: Float32Array.from(saved.means),
  deviations: Float32Array.from(saved.deviations),
  hidden: saved.hidden.map(loadLayer),
  output: loadLayer(saved.output),
  skip: loadLayer(saved.skip),
});
