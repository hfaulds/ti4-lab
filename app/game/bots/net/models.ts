/**
 * Trained value networks saved in `models/`, loaded by name for the arena:
 * `scorer:net=v1` reads `models/v1.json`. A path ending in `.json` is read
 * as it is.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { loadNetwork, Network, SavedNetwork } from "./mlp";
import { FEATURE_NAMES } from "./features";

const loaded = new Map<string, Network>();

export function networkNamed(name: string): Network {
  let network = loaded.get(name);
  if (network) return network;
  const path = name.endsWith(".json")
    ? name
    : fileURLToPath(new URL(`./models/${name}.json`, import.meta.url));
  const saved = JSON.parse(readFileSync(path, "utf8")) as SavedNetwork;
  if (saved.featureNames.join() !== FEATURE_NAMES.join()) {
    throw new Error(`Network ${name} was trained on other features; train it again.`);
  }
  network = loadNetwork(saved);
  loaded.set(name, network);
  return network;
}
