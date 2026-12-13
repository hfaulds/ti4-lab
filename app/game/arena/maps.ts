/**
 * Maps for arena games: a fresh Milty draft for each seed, balanced the way
 * the drafting site balances its slices by default, instead of one fixed
 * board. Seats get their slices at random, so no seat is consistently the
 * strong one and the bots do not learn a single map.
 */
import { draftConfig } from "~/draft";
import { Map as TiMap, PlayerSelection, SystemId } from "~/types";
import { systemData } from "~/data/systemData";
import { shuffle } from "~/draft/helpers/randomization";
import {
  isAlpha,
  isBeta,
  separateAnomalies,
} from "~/draft/helpers/sliceGeneration";
import { SLICE_SHAPES } from "~/draft/sliceShapes";
import { calculateSliceValue, getSliceValueConfig } from "~/stats";
import { generateEmptyMap, hydrateMap } from "~/utils/map";
import { systemIdsToSlices } from "~/utils/slice";
import { getSystemPool } from "~/utils/system";

/**
 * The draft site's default Milty balance (DEFAULT_SLICE_SETTINGS in
 * SliceSettingsModal.tsx): slice value 9–13, enough of each spend, two of
 * each wormhole.
 */
const BALANCE = {
  minOptimalInfluence: 4,
  minOptimalResources: 3,
  minSliceValue: 9,
  maxSliceValue: 13,
  minAlphaWormholes: 2,
  minBetaWormholes: 2,
};

/** A small seeded generator of numbers in [0, 1). */
function mulberry32(seed: number) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** Runs `make` with Math.random replaced by a generator seeded from `seed`. */
function seeded<T>(seed: number, make: () => T): T {
  const original = Math.random;
  Math.random = mulberry32(seed);
  try {
    return make();
  } finally {
    Math.random = original;
  }
}

/** Five systems for one seat, home side first, as the Milty slice shape lays them out. */
type RawSlice = SystemId[];

/** Whether a slice meets the site's checks: one of each wormhole at most, enough of each spend, a value in range. */
function balanced(slice: RawSlice) {
  const systems = slice.map((id) => systemData[id]);
  if (systems.filter(isAlpha).length > 1 || systems.filter(isBeta).length > 1)
    return false;
  const spend = systems.reduce(
    (sum, s) => ({
      resources: sum.resources + s.optimalSpend.resources,
      influence: sum.influence + s.optimalSpend.influence,
      flex: sum.flex + s.optimalSpend.flex,
    }),
    { resources: 0, influence: 0, flex: 0 },
  );
  if (spend.influence + spend.flex < BALANCE.minOptimalInfluence) return false;
  if (spend.resources + spend.flex < BALANCE.minOptimalResources) return false;
  const value = calculateSliceValue(
    systems,
    getSliceValueConfig(
      undefined,
      [3],
      draftConfig.milty.mecatolPathSystemIndices,
    ),
  );
  return value >= BALANCE.minSliceValue && value <= BALANCE.maxSliceValue;
}

/**
 * Six balanced slices of three planet systems and two others, drawn from the
 * base game's systems by rejection sampling. (The site's Milty generator wants
 * a "medium" system for every slice, and the base game has only five.)
 */
function baseSlices(): RawSlice[] {
  const pool = getSystemPool(["base"]);
  const blue = pool.filter((id) => systemData[id].type === "BLUE");
  const red = pool.filter((id) => systemData[id].type === "RED");
  for (let attempt = 0; attempt < 20000; attempt++) {
    const b = shuffle(blue);
    const r = shuffle(red);
    // Order each slice so no two anomalies touch, as the site does, then
    // check it: its value depends on where each system sits.
    const slices = Array.from({ length: 6 }, (_, i) =>
      separateAnomalies(
        [...b.slice(i * 3, i * 3 + 3), ...r.slice(i * 2, i * 2 + 2)],
        SLICE_SHAPES.milty,
      ),
    );
    const used = slices.flat().map((id) => systemData[id]);
    if (
      used.filter(isAlpha).length < BALANCE.minAlphaWormholes ||
      used.filter(isBeta).length < BALANCE.minBetaWormholes
    )
      continue;
    if (slices.every(balanced)) return slices;
  }
  throw new Error("No balanced base-game slices found.");
}

/** A balanced six-player Milty map from the base game's systems, the same for the same seed. */
export function draftedMap(seed: number): TiMap {
  const config = draftConfig.milty;
  return seeded(seed * 7919 + 17, () => {
    const slices = systemIdsToSlices(config, baseSlices());
    // Slices to seats at random: the strongest slice goes anywhere.
    const order = shuffle(slices.map((_, idx) => idx));
    const selections: PlayerSelection[] = order.map((sliceIdx, seat) => ({
      playerId: seat,
      seatIdx: seat,
      sliceIdx,
    }));
    return hydrateMap(config, generateEmptyMap(config), slices, selections);
  });
}
