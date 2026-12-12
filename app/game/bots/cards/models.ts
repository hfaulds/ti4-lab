/**
 * Card models saved in `models/`, loaded by name for the arena:
 * `scorer:cards=v1` reads `models/v1.json`. A path ending in `.json` is
 * read as it is.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { CardModel } from "./model";

const loaded = new Map<string, CardModel>();

export function cardModelNamed(name: string): CardModel {
  let model = loaded.get(name);
  if (model) return model;
  const path = name.endsWith(".json")
    ? name
    : fileURLToPath(new URL(`./models/${name}.json`, import.meta.url));
  model = JSON.parse(readFileSync(path, "utf8")) as CardModel;
  loaded.set(name, model);
  return model;
}
