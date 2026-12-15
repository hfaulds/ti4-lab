/**
 * Prints JSON.stringify(draftedMap(seed)) for each seed on the command line,
 * one per line, for checking the Rust port (src/bin/maps_check.rs).
 *
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/bots_maps.ts 1 2 3
 */
import { draftedMap } from "~/game/arena/maps";

for (const arg of process.argv.slice(2)) {
  console.log(JSON.stringify({ seed: Number(arg), map: draftedMap(Number(arg)) }));
}
