# Running agent games

How to try a change to the agent, play games with it, watch them, review
them, and turn what the reviews find into eval cases and lessons. The
design is in `docs/agent-play-plan.md`; what changed and why is in
`docs/agent-changelog.md`. Each script's header comment lists all of its
options; this page covers the ones in everyday use.

## The loop

Evals are the inner loop and games the outer one. A tagged eval run of a
few cases costs cents and takes minutes; a batch of games costs dollars
and takes hours. Play games to find new mistakes and to confirm a change,
not to try one.

1. Play a batch on fixed seeds.
2. Review it with Opus and read `reviews.md`.
3. For each real mistake, accept a case (and a lesson, if it is a matter
   of judgment); for a check that was too strict, fix the check.
4. Fix what the review points to: a rule the prompt left out, menu text
   that misleads, a missing menu option.
5. While working on the fix, run its cases alone (`--tag`). Before
   recording it, run every case before and after the change, and write
   the change and its numbers in `docs/agent-changelog.md`.
6. Play the next batch on the same seeds.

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

## Evals

```sh
fnm exec --using=22.12.0 npx tsx scripts/eval.ts --policy claude --model haiku --tag trades --repeat 3
fnm exec --using=22.12.0 npx tsx scripts/eval.ts --policy claude --model haiku --review --plan --repeat 3
fnm exec --using=22.12.0 npx tsx scripts/eval.ts --policy first      # free: how the bot's own choices fare
```

Each case rebuilds a logged decision exactly (the position, the menu, the
table's deals and messages as they stood) and asks the policy again. The
answer is graded by the checks, the options it must choose or avoid, and
patterns its rationale must not match.

- `--tag trades` runs only the cases with that tag. A case's tags are its
  own (`trades`, `deals`, `tokens`, `objectives`, `secondaries`,
  `production`, `movement`) plus its checks and its lesson, so
  `--tag early-stall` and `--tag L17` work too. A wrong tag lists the
  tags there are.
- `--case <id>[,<id>]` runs those cases only.
- `--review` grades the choice after the checks' second look, as in play.
- `--plan` plans before deciding at the start of an own turn, as in play;
  without it the case reuses the logged plan.
- `--no-lessons` leaves the pinned lessons out, to measure what they do.
- With 3 runs a case, a difference of a couple of passes is noise.

Two helpers for making cases by hand:

```sh
fnm exec --using=22.12.0 npx tsx scripts/eval.ts scan games/batch-name/<log>.json
fnm exec --using=22.12.0 npx tsx scripts/eval.ts fixture <log>.json --through <move> --out evals/fixtures/<name>.json.gz
```

Give a case made by hand `tags` in `evals/cases.json`.

## Free runs

`--policy first` has every agent seat play the scripted bot's first menu
option. It makes no model calls, so it tests the harness itself: a game
must finish with 0 fallbacks. Run one after any change to the harness,
menus or routing, before spending tokens on it.

```sh
fnm exec --using=22.12.0 npx tsx scripts/agent-play.ts --policy first --seat all --rounds 2 --out-dir games/smoke
fnm exec --using=22.12.0 npx tsx scripts/scripted-games.ts 20 1   # bots only, 20 seeds from 1
```

## Play a game

One game, every seat an agent, watched in the app:

```sh
fnm exec --using=22.12.0 npx tsx scripts/agent-play.ts \
  --policy claude --model haiku --seat all --seed 1 --rounds 4 --spectate
```

It prints `Watch: <link>`; pick a seat in the page to see that agent's
hand.

- `--seat all` makes every player an agent. `--seat 0,3` makes those
  seats agents and the rest scripted bots: a third of the model calls,
  with a model still on both sides of the two agents' deals. `--seat 0`
  is one agent against five bots.
- `--rounds 4` stops after round 4, where most mistakes found so far
  happen. Without `--rounds` the game plays to the end (10 VP or the
  objectives run out): 800 or more decisions and hours of play.
- `--seed` picks the Milty draft and factions. The same seed gives the
  same setup, which is what makes two runs comparable.
- `--spectate` saves the game to the app as it starts and plays every
  move through it. The game pauses while the app is down. `--pace <ms>`
  waits between moves; the default is 300.
- `--model haiku|sonnet`; `--stop-at <phase>` ends the game when it first
  reaches that phase; `--out-dir` (default `games`).
- To leave something out, to measure what it does: `--no-review` (the
  checks' second look), `--no-planning`, `--no-parallel`, `--no-lessons`,
  `--no-knowledge`, `--no-briefing`.

`--policy deepseek` also exists; it calls a paid API, so it is not used.

## Batches

Several games at once, the usual way to compare one version of the agent
with another:

```sh
fnm exec --using=22.12.0 npx tsx scripts/agent-batch.ts \
  --games 3 --seed 1 --concurrency 3 --rounds 4 --model haiku --spectate --out games/batch-name
```

Each game is `agent-play.ts` on seeds `--seed`, `--seed + 1`, and so on,
with every seat an agent unless `--seats 0,3` says otherwise. With
`--spectate` the batch prints a `watch at` link per game; without it,
each finished game is imported into the app (`--no-import` skips that).
`--rounds 0` plays to the end. Options after `--` go to every game and
override the batch's, e.g. `-- --policy first` for a free batch.

The batch writes `<out>/summary.md` and `summary.json`. For each game they
give the result, decisions, fallbacks, free-form moves, check warnings,
changed moves, and deals kept and broken. They also list **Worth a look**:
the decisions to review (choices that trip a check, moves changed after a
warning, fallbacks, points swaps, broken deals).

Re-sum logs already played, after a change to what is flagged:

```sh
fnm exec --using=22.12.0 npx tsx scripts/agent-batch.ts summarize games/batch-name
```

To compare two versions, run both on the same seeds, rounds, seats and
model. Three games is noise for anything subtle; look for large
differences.

## Review with Opus

```sh
fnm exec --using=22.12.0 npx tsx scripts/agent-review.ts run games/batch-name
fnm exec --using=22.12.0 npx tsx scripts/agent-review.ts show games/batch-name [<id>]
```

Opus reads each flagged decision as the seat saw it. It gives a verdict
(mistake, fine, unsure), the failure type, a better option, whether each
check was right or too strict, an idea for a new check, and draft eval
cases and lessons. Results go to `<out>/reviews.jsonl` and `reviews.md`.
`run` skips items already reviewed, so a stopped review picks up where it
left off.

To keep a review's drafts:

```sh
fnm exec --using=22.12.0 npx tsx scripts/agent-review.ts accept games/batch-name <id> \
  [--tags trades,deals] [--no-case] [--no-lesson]
```

This cuts a fixture from the game into `evals/fixtures/` and appends the
case, tagged, to `evals/cases.json`, checking that the move played fails
it. It adds the lesson as a draft. Check that a case's `choose` and
`avoid` pieces match options on its menu before relying on it.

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

## What a game spends

Most of a game's tokens are the decisions' prompts. The harness keeps
them down:

- **One request a decision.** The call ends as soon as `choose` records
  the move, rather than asking the model to reply to it.
- **One plan a turn.** An agent plans before its strategy pick and at
  the start of each action-phase turn. It does not plan again after a
  trade it offers or a card it plays in that turn, nor to answer a trade.
- **A cached game block.** Each seat's game block (rules, map, factions,
  pinned lessons) ends at its own cache breakpoint, so after a seat's
  first call only the turn is new input. Planning and deciding offer the
  same tools, so they share that cache.
- **Simultaneous prompts asked together.** When several agents have a
  prompt open at once (a strategy card's secondary, say), they are asked
  at the same time. An answer asked ahead is used only if the menu still
  reads the same when its turn comes; otherwise the agent is asked again.
  This saves time, not tokens.
- **No asking forever.** A player who has declined two of an agent's
  trade offers in a round is not offered another that round.

`TI4_USAGE_DEBUG=1` prints each call's requests with their fresh, cached
and cache-written input tokens, to check the cache is doing its job: after
a seat's first call, most of each request should be read from the cache.

## Usage limits and stopping

When the subscription's session limit is reached, a game waits, asking
again every few minutes until the limit resets ("waiting 300s to ask
again" in its output). No move is ever handed to the scripted bot.

To stop a batch, kill its games by their output folder, so other games
running on the machine carry on:

```sh
pkill -f "games/batch-name"
```

A game stopped early keeps its decisions in `<out>/*.decisions.jsonl`,
but the replay log (`<out>/*.json`) is written only when a game ends, so
it cannot be replayed or reviewed.
