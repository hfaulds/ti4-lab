//! Port of the inference half of app/game/bots/net/mlp.ts. Weights and
//! activations are `Float32Array`s in TypeScript: stored as f32, while the
//! arithmetic on them is done in f64, exactly as JavaScript does.
use serde::Deserialize;

#[derive(Debug, Clone)]
pub struct Layer {
    pub inputs: usize,
    pub outputs: usize,
    /// Row-major, `outputs` rows of `inputs` weights.
    pub weights: Vec<f32>,
    pub biases: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct Network {
    pub feature_names: Vec<String>,
    pub means: Vec<f32>,
    pub deviations: Vec<f32>,
    pub hidden: Vec<Layer>,
    pub output: Layer,
    pub skip: Layer,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedLayer {
    pub inputs: usize,
    pub outputs: usize,
    pub weights: Vec<f64>,
    pub biases: Vec<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedNetwork {
    pub feature_names: Vec<String>,
    pub means: Vec<f64>,
    pub deviations: Vec<f64>,
    pub hidden: Vec<SavedLayer>,
    pub output: SavedLayer,
    pub skip: SavedLayer,
}

/// `Float32Array.from(numbers)`.
fn f32s(values: &[f64]) -> Vec<f32> {
    values.iter().map(|&v| v as f32).collect()
}

fn load_layer(layer: &SavedLayer) -> Layer {
    Layer { inputs: layer.inputs, outputs: layer.outputs, weights: f32s(&layer.weights), biases: f32s(&layer.biases) }
}

pub fn load_network(saved: &SavedNetwork) -> Network {
    Network {
        feature_names: saved.feature_names.clone(),
        means: f32s(&saved.means),
        deviations: f32s(&saved.deviations),
        hidden: saved.hidden.iter().map(load_layer).collect(),
        output: load_layer(&saved.output),
        skip: load_layer(&saved.skip),
    }
}

/// Standardises raw features in place.
pub fn standardise(network: &Network, x: &mut [f32]) {
    for i in 0..x.len() {
        x[i] = ((x[i] as f64 - network.means[i] as f64) / network.deviations[i] as f64) as f32;
    }
}

fn forward_layer(layer: &Layer, input: &[f32], out: &mut [f32], relu: bool) {
    for o in 0..layer.outputs {
        let mut total = layer.biases[o] as f64;
        let row = o * layer.inputs;
        for i in 0..layer.inputs {
            total += layer.weights[row + i] as f64 * input[i] as f64;
        }
        out[o] = if relu && total < 0.0 { 0.0 } else { total as f32 };
    }
}

/// The network's output for standardised features.
pub fn predict(network: &Network, x: &[f32]) -> f64 {
    let mut current: Vec<f32> = x.to_vec();
    for layer in &network.hidden {
        let mut next = vec![0f32; layer.outputs];
        forward_layer(layer, &current, &mut next, true);
        current = next;
    }
    let mut out = [0f32; 1];
    forward_layer(&network.output, &current, &mut out, false);
    let mut skip = [0f32; 1];
    forward_layer(&network.skip, x, &mut skip, false);
    out[0] as f64 + skip[0] as f64
}

/// The network's output for raw features, which are copied, not changed.
pub fn predict_raw(network: &Network, raw: &[f32]) -> f64 {
    let mut x = raw.to_vec();
    standardise(network, &mut x);
    predict(network, &x)
}
