/**
 * effects-core probe: evaluates `usable` and `bot` of every effect in
 * COMBAT_EFFECTS, AGENDA_EFFECTS and EXPLORATION_EFFECTS for every player of
 * every recorded state, in the contexts of the window and effect prompts open
 * in that state (and an empty context). A throwing `usable` counts as false
 * and a throwing `bot` as undefined, as reactions.ts treats them.
 *
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/effectscore_probe.ts [out]
 *
 * from the repo root. One JSON line per state.
 */
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import "~/game/engine";
import { COMBAT_EFFECTS } from "~/game/engine/effects/combat";
import { AGENDA_EFFECTS } from "~/game/engine/effects/agenda";
import { EXPLORATION_EFFECTS } from "~/game/engine/effects/exploration";
import type { GameState, WindowContext } from "~/game/types";

const out = process.argv[2] ?? "engine-rs/traces/effectscore-probe.jsonl";
const dir = "engine-rs/traces/states";
const AREAS = { combat: COMBAT_EFFECTS, agenda: AGENDA_EFFECTS, exploration: EXPLORATION_EFFECTS } as const;
const TABLES = ["actionCards", "abilities", "notes", "leaders", "relics", "explorations", "planets"] as const;

const lines: string[] = [];
for (const file of readdirSync(dir).filter((f) => f.endsWith(".jsonl")).sort()) {
  const states = readFileSync(join(dir, file), "utf8").trim().split("\n");
  states.forEach((text, line) => {
    const base: GameState = JSON.parse(text);
    const contexts: WindowContext[] = [{}];
    for (const prompt of base.prompts) {
      if (prompt.kind === "window" || prompt.kind === "effect") contexts.push(prompt.context);
    }
    const results: unknown[] = [];
    for (const [area, effects] of Object.entries(AREAS)) {
      for (const table of TABLES) {
        for (const [key, effect] of Object.entries((effects as any)[table] ?? {})) {
          for (const id of base.seating) {
            contexts.forEach((context, c) => {
              let ctx = context;
              if (table === "notes") {
                const owner = base.players[id].promissoryNotes.find((n) => n.id === key)?.owner;
                if (owner !== undefined) ctx = { ...context, noteOwner: owner };
              }
              const state = base;
              let usable: boolean;
              try {
                usable = (effect as any).usable ? !!(effect as any).usable(state, id, ctx) : true;
              } catch {
                usable = false;
              }
              let bot: unknown = null;
              try {
                bot = (effect as any).bot ? ((effect as any).bot(state, id, ctx) ?? null) : null;
              } catch {
                bot = null;
              }
              results.push([area, table, key, id, c, usable, bot === null ? null : JSON.parse(JSON.stringify(bot))]);
            });
          }
        }
      }
    }
    lines.push(JSON.stringify({ file, line, contexts, results }));
  });
}
writeFileSync(out, lines.join("\n") + "\n");
console.log(`${lines.length} states written to ${out}`);
