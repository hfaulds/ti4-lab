# Running agent games

How to play games with the agent, watch them, review them, and turn what
the reviews find into eval cases and lessons. The design is in
`docs/agent-play-plan.md`; what changed and why is in
`docs/agent-changelog.md`. Each script's header comment lists all of its
options; this page covers the ones in everyday use.

## Before you start

- **Node 22, through fnm.** The scripts, tests and server run under Node
  22.12.0, and yarn exists only there. Prefix every command with
  `fnm exec --using=22.12.0`, as below. Don't run `npm install`.
- **A Claude login.** `--policy claude` plays through the Claude Agent SDK,
  signed in as Claude Code is: a Claude subscription login (or
  `ANTHROPIC_API_KEY` when set). Subscription login is for your own runs.
- **The knowledge base** (`knowledge/knowledge.db`), for the strategy
  guides and lesson search. Build it once, and again after the knowledge
  changes:

  ```sh
  fnm exec --using=22.12.0 npx tsx scripts/kb.ts index
  ```

- **`.env`** with `TI4_LAB_DATABASE_PATH`, the web app's database, for
  watching games in the app.
- **The web app**, to watch games live (`--spectate`):

  ```sh
  fnm exec --using=22.12.0 yarn dev     # http://localhost:3000
  ```

Everything a game writes goes to `games/`, which git ignores.

## Play a game

The usual setting is every seat an agent, so table talk and deals have a
model on both sides, playing Haiku:

```sh
fnm exec --using=22.12.0 npx tsx scripts/agent-batch.ts \
  --games 1 --seed 1 --rounds 0 --model haiku --spectate --out games/my-game
```

- `--rounds 0` plays to the end (10 VP or the objectives run out); a full
  game is 800 or more decisions and takes hours. `--rounds 4` stops after
  round 4, which is where most mistakes found so far happen.
- `--spectate` saves the game to the app and plays every move through it;
  the batch prints a `watch at` link per game. Without it, each finished
  game is imported into the app when it ends (`--no-import` skips that).
- `--seed` picks the Milty draft and factions; the same seed gives the
  same setup, which is what makes two runs comparable.

For one game with more control, `scripts/agent-play.ts` takes the same
settings directly, plus: `--seat 0` (one agent seat against scripted bots)
or `--seat all`; `--policy claude|first`; `--model haiku|sonnet`;
`--no-review` (skip the checks' second look), `--no-planning`,
`--no-lessons`, `--no-knowledge`; `--stop-at <phase>`; `--out-dir`.

`--policy deepseek` also exists; it calls a paid API, so it is not used.

### Free runs

`--policy first` has every agent seat play the scripted bot's first menu
option. It makes no model calls, so it checks the harness itself: a game
must finish with 0 fallbacks.

```sh
fnm exec --using=22.12.0 npx tsx scripts/agent-play.ts --policy first --seat all --rounds 2 --out-dir games/smoke
fnm exec --using=22.12.0 npx tsx scripts/scripted-games.ts 20 1   # bots only, 20 seeds from 1
```

### Usage limits and stopping

When the subscription's session limit is reached, a game waits, asking
again every few minutes until the limit resets ("waiting 300s to ask
again" in its output). No move is ever handed to the scripted bot.

To stop a game, kill both the batch and the game process:

```sh
pkill -f "agent-batch.ts"; pkill -f "agent-play.ts"
```

A game stopped early keeps its decisions in `<out>/*.decisions.jsonl`,
but the replay log (`<out>/*.json`) is written only when a game ends, so
it cannot be replayed or reviewed.

## Batches

Several games at once, the usual way to compare one version of the agent
with another:

```sh
fnm exec --using=22.12.0 npx tsx scripts/agent-batch.ts \
  --games 3 --seed 1 --concurrency 3 --rounds 4 --model haiku --spectate --out games/batch-name
```

It writes `<out>/summary.md` and `summary.json`: per game the result,
decisions, fallbacks, free-form moves, check warnings and changed moves,
deals kept and broken; and **Worth a look**, the decisions to review
(choices that trip a check, moves changed after a warning, fallbacks,
points swaps, broken deals). Options after `--` go to every game and
override the batch's, e.g. `-- --policy first` for a free batch.

Re-sum logs already played, after a change to what is flagged:

```sh
fnm exec --using=22.12.0 npx tsx scripts/agent-batch.ts summarize games/batch-name
```

To compare two versions, run both on the same seeds, rounds and model.
Three games is noise for anything subtle; look for large differences.

## Review with Opus

```sh
fnm exec --using=22.12.0 npx tsx scripts/agent-review.ts run games/batch-name
fnm exec --using=22.12.0 npx tsx scripts/agent-review.ts show games/batch-name [<id>]
```

Opus reads each flagged decision as the seat saw it and gives a verdict
(mistake, fine, unsure), the failure type, a better option, whether each
check was right or too strict, an idea for a new check, and draft eval
cases and lessons. Results go to `<out>/reviews.jsonl` and `reviews.md`;
`run` skips items already reviewed, so a stopped review picks up where it
left off.

To keep a review's drafts:

```sh
fnm exec --using=22.12.0 npx tsx scripts/agent-review.ts accept games/batch-name <id> [--no-case] [--no-lesson]
```

This cuts a fixture from the game into `evals/fixtures/`, appends the
case to `evals/cases.json` (checking that the move played fails it), and
adds the lesson as a draft. Check that a case's `choose` and `avoid`
pieces match options on its menu before relying on it.

## Evals

```sh
fnm exec --using=22.12.0 npx tsx scripts/eval.ts --policy claude --model haiku --review --plan --repeat 3
fnm exec --using=22.12.0 npx tsx scripts/eval.ts --policy first      # free: how the bot's own choices fare
```

Each case rebuilds a logged decision exactly (the position, the menu, the
table's deals and messages as they stood) and asks the policy again,
graded by the checks, options to choose or avoid, and rationale patterns.

- `--review` grades the choice after the checks' second look, as in play.
- `--plan` plans before deciding at the start of an own turn, as in play;
  without it the case reuses the logged plan.
- `--case <id>` runs one case; `--no-lessons` leaves the pinned lessons out.
- With 3 runs a case, a difference of a couple of passes is noise.

Two helpers for making cases by hand:

```sh
fnm exec --using=22.12.0 npx tsx scripts/eval.ts scan games/batch-name/<log>.json
fnm exec --using=22.12.0 npx tsx scripts/eval.ts fixture <log>.json --through <move> --out evals/fixtures/<name>.json.gz
```

## Lessons

```sh
fnm exec --using=22.12.0 npx tsx scripts/lessons.ts list [draft|active|retired]
fnm exec --using=22.12.0 npx tsx scripts/lessons.ts activate L17
fnm exec --using=22.12.0 npx tsx scripts/lessons.ts pin L17      # shown in every game block
fnm exec --using=22.12.0 npx tsx scripts/lessons.ts retire L8 --because "..."
fnm exec --using=22.12.0 npx tsx scripts/kb.ts lessons           # reload them for search, after any change
```

A model may draft a lesson; only a human activates one. Active pinned
lessons appear in every decision's game block; the rest are found by the
agent's lesson search and the briefings. The system prompt
(`app/game/agent/rules.ts`) holds rules and how the interface works;
heuristics belong in lessons.

## The loop

1. Play a batch on fixed seeds.
2. Review it with Opus and read `reviews.md`.
3. For each real mistake, accept a case (and a lesson, if it is a matter
   of judgment); for a check that was too strict, fix the check.
4. Fix what the review points to: a rule the prompt left out, menu text
   that misleads, a missing menu option.
5. Run the evals before and after, and record the change and its numbers
   in `docs/agent-changelog.md`.
6. Play the next batch on the same seeds.
