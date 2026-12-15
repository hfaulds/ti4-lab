# Porting the engine to Rust

The TypeScript engine in `app/game/engine` is the reference. The Rust engine
must reproduce it exactly: same state after every action, same log text,
same errors. Parity is checked by replaying recorded games
(`scripts/recordTraces.ts`) through Rust and comparing state digests after
every move.

## Layout

| TypeScript | Rust |
| --- | --- |
| `app/game/types.ts` and `app/game/actions.ts` | `engine/src/state.rs` and `engine/src/actions.rs` |
| `app/game/data` and `~/data/systemData`, `~/data/factionData` | `engine/src/data.rs`, which reads the JSON that `scripts/exportData.ts` writes to `data/` |
| `app/game/engine/<name>.ts` | `engine/src/engine/<name>.rs` |
| `app/game/engine/effects/<name>.ts` | `engine/src/engine/effects/<name>.rs` |
| `~/utils/hexDistance` and other `~/utils` the engine needs | `engine/src/util/<name>.rs` |

The modules depend on each other in cycles, as the TypeScript does. Within one
crate that is fine.

## Names and signatures

- A function `fooBar` in `engine/x.ts` becomes `foo_bar` in `engine::x`. Keep
  the parameter order, with the state first. Other agents call functions that
  aren't ported yet by this rule, so don't rename.
- Functions that only read the state take `&GameState`. Functions that change
  it take `&mut GameState`.
- `throw new GameError(msg)` becomes `return Err(GameError::new(msg))`, with
  the same message text. Functions that can throw return
  `Result<T, GameError>` (alias `engine::Result<T>`) and callers use `?`.
- Any other exception in the TypeScript is a bug: `panic!` with the same
  message.
- `applyAction` clones the state, applies the action, and returns the clone,
  or the error with the original untouched. That's how immer behaves.
- A function that isn't ported yet is `todo!("module::name")`, so the build
  passes and the parity run shows exactly what's missing.

## JavaScript behaviours that change results

- **Object key order.** Objects iterate integer-like keys in ascending order,
  then string keys in insertion order. Number-keyed records are `BTreeMap`.
  String-keyed records are `IndexMap`: insert with `insert`, which appends a
  new key, and remove with `shift_remove`, never `swap_remove`.
  `delete obj[k]` is `shift_remove`. When code reassigns a key that already
  exists, the position stays the same; `IndexMap::insert` does the same.
- **`Object.keys`, `values` and `entries`** follow the order above. Iterate
  the map, don't sort it.
- **`Array.prototype.sort`** is stable: use `sort_by` and never
  `sort_unstable`.
  - `sort()` with no comparator compares strings by UTF-16 code units. It
    compares numbers as strings too: `[10, 9].sort()` is `[10, 9]`. Port
    exactly what the code does.
  - Comparators returning `a - b` map to `a.cmp(&b)`. Replicate tie-breaking
    exactly.
- **Numbers.** JavaScript numbers are doubles. Integer state stays integer
  (`i32`), but use `f64` with the same operations wherever the TypeScript
  divides, multiplies by fractions or calls `Math.floor`, `ceil` or `round`.
  - `Math.round` rounds .5 up, towards +∞. It isn't Rust's `round`, which
    rounds away from zero: use `(x + 0.5).floor()`.
  - `Math.max()` of nothing is `-Infinity` and `Math.min()` is `Infinity`.
    Guard empty cases exactly as the code relies on them.
- **Randomness.** Only through `rng::random`, `roll_die` and `shuffle` on
  `state.rng`. Draw the same numbers in the same order as the TypeScript: one
  extra or missing call desynchronises the rest of the game.
- **Strings in the log.** Numbers print without a decimal point. Lists joined
  with `", "` or `join(" and ")`: copy the exact formatting, including
  pluralisation helpers.
- **`undefined` and missing.** Setting an optional field to `undefined` in
  TypeScript removes it: `None` in Rust. An optional array that the TypeScript
  sets to `[]` is `Some(vec![])`, not `None`. Check whether code does
  `x ??= []` or deletes the field when empty, and do the same.
- **`find`, `indexOf`, `includes`, `some`, `every`** keep the first match in
  array order. Keep vectors in the same order as the TypeScript arrays.
- **Spread copies** (`[...a]`, `{...o}`) are clones. Rust ownership usually
  makes them unnecessary, but take care where the TypeScript relies on a
  snapshot taken before mutating.

## Checking parity

- `cargo test` runs the unit tests and replays every trace in
  `traces/base`. It reports the first move where a game diverges, with the
  action and the paths where the states differ.
- To see the TypeScript state at move N:
  `fnm exec --using=22.12.0 npx tsx engine-rs/scripts/stateAt.ts <trace> <N>`,
  run from the repo root.
- Record more games with `scripts/recordTraces.ts`. Node 22 through fnm is
  required, and never run `npm install`.

## Foundation API (wave 1)

These are ported and checked against TypeScript on recorded states. Use them;
don't re-port them.

- **Data** (`crate::data`)
  - Tables: `units()` returns `&'static [UnitData]`; `units_by_id()` returns
    `&IndexMap<String, &UnitData>`. The same pattern exists for `abilities`,
    `action_cards`, `agendas`, `attachments`, `breakthroughs`,
    `explorations`, `galactic_events`, `leaders`, `objectives`,
    `promissory_notes`, `relics`, `strategy_cards` and `technologies`.
  - Other tables: `faction_setups()`, `system_data()`, `factions()`,
    `faction_systems()`.
  - Lookups: `is_enabled`, `enabled_content`, `enabled_in`,
    `resolve_technology`, `available_technologies`, `strategy_cards_for`,
    `faction_setup_for(f, Option<variant>)` and `unit_for`.
  - Unit helpers: `unit_limit` and `UNIT_LIMITS`, `SHIP_TYPES`, `is_ship`,
    `is_ground_force`, `is_structure`, `unit_name`, `unit_type_str` and
    `faction_name`.
  - `data::INFINITY` (`i32::MAX`) stands for JavaScript `Infinity` in unit
    and hand limits.
- **Cards and logging**
  - `helpers::draw(&mut state.rng, &mut state.decks.x)` draws a card. It
    takes the generator and the deck, not the state.
  - `helpers::log(state, text, LogExtra::player(id) | LogExtra::default())`
    writes a log entry.
- **Prompts**
  - `ask(state, Vec<NewPrompt { player, body: PromptBody }>)` asks players.
  - `take_prompt(state, player, kind, Option<id>)` takes an answer; get
    `kind` from `prompt_kind(&body)`.
- **Players, systems and planets.** `player_of` and `player_of_mut`,
  `board::system_of` and `system_of_mut`, `planet_of` and `planet_of_mut`.
  All return `Result`.
- **TypeScript default arguments become explicit:**
  - `has_tech(state, id, &[..])`
  - `total_units(group, filter)`, with `helpers::any_unit` for every unit
  - `add_units(forces, p, t, count, damaged)` and
    `remove_units(forces, p, t, count, prefer_damaged) -> Result<i32>`
  - `galvanize(group, t, count)`
  - `check_fragments(.., same_type)`
- **Other types:**
  - `unit_of` returns `Option<Cow<'static, UnitData>>`.
  - Options structs replace TypeScript options objects: `GainControlOptions`,
    `ProduceOptions`, `CapacityOptions`, `ExploreTarget` and `MoveRules`.
  - `economy::Currency` and `relics::Pool` replace string types.
  - `control::exploration_deck(decks, deck)` stands for `state.decks[deck]`.
  - `leaders::unlock_condition(state, faction, id)` replaces the private
    `UNLOCKS` table.
- **`util::js::locale_compare`** is the JavaScript `localeCompare`, for ASCII.
- **`canon` orders keys as JavaScript does**: integer-like keys first,
  numerically.
- **Stubs that wave 1 left in other modules**, with the signatures it
  assumed:
  - `reactions::open_window(state: &mut, window, context, players: Option<Vec>, group: Option<i32>) -> bool`
  - `reactions::owns_ability(&state, id, ability) -> bool`
  - `reactions::effect_for(&Reaction) -> Option<&'static Effect>`
  - `reactions::resolve_or_ask(state: &mut, id, reaction, context, optional: Option<bool>) -> Result<()>`
  - `combat::enforce_fleet_supply(state: &mut, id) -> Result<()>`
  - `effects::helpers::achieve(state: &mut, id, objective) -> Result<()>`

  Keep these signatures, unless the TypeScript shows one is wrong (for
  example, `open_window` can actually throw). If you change one, say so in
  your report.
