/**
 * Writes the game data the TypeScript engine uses to engine-rs/data as JSON,
 * so the Rust engine reads exactly the same cards, units and systems.
 *
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/exportData.ts
 */
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import * as data from "~/game/data";
import { systemData } from "~/data/systemData";
import { factions } from "~/data/factionData";

const out = join(dirname(fileURLToPath(import.meta.url)), "..", "data");
mkdirSync(out, { recursive: true });
const tables: Record<string, unknown> = {
  abilities: data.abilities,
  actionCards: data.actionCards,
  agendas: data.agendas,
  attachments: data.attachments,
  breakthroughs: data.breakthroughs,
  explorations: data.explorations,
  factionSetups: data.factionSetups,
  galacticEvents: data.galacticEvents,
  leaders: data.leaders,
  objectives: data.objectives,
  promissoryNotes: data.promissoryNotes,
  relics: data.relics,
  strategyCards: data.strategyCards,
  technologies: data.technologies,
  units: data.units,
  systems: systemData,
  factions,
};
for (const [name, table] of Object.entries(tables)) {
  writeFileSync(join(out, `${name}.json`), JSON.stringify(table, null, 1) + "\n");
}
console.log(`Wrote ${Object.keys(tables).length} tables to ${out}`);
