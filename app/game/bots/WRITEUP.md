# Building a Twilight Imperium bot from scratch

The `remove-agents` branch, 11–13 December 2026. The detailed numbers for
every experiment are in [EXPERIMENTS.md](EXPERIMENTS.md); this is the story
of what we set out to do, what we built, what worked, and what didn't.

## Where we started

The old bot and LLM-agent code had grown hard to reason about, so it was
removed (`a498b0d`), keeping only the app and the game engine. The engine
was the asset worth keeping: `applyAction(state, seat, action)` is pure
(immer underneath), and `openPrompts` says what a seat must decide next.
A pure engine means a bot can try a move on a copy of the game and look at
what happens, which shaped everything that followed.

The plan was to measure before improving: build somewhere bots could play
each other fairly and quickly, write the simplest bot that plays the game
properly, and only then add cleverness, keeping what the measurements
supported and dropping what they didn't.

## The arena: measuring before improving

`yarn arena --bots a,b --seeds N` (`app/game/arena/`) plays full 6-player
games between bots and reports victory points, wins, objectives, planets
and moves per seat.

Most of the work here went into making comparisons trustworthy, because
TI4 is very noisy: map, factions, seat and dice swing a game far more than
a better bot does.

- **Every bot sits in every seat.** Each seed is played once per rotation
  of the lineup, so seat and faction advantages cancel.
- **Pairing by seed.** A seed's rotations play the same map and factions
  with the bots swapped, so results are averaged within a seed first. That
  cut the variance by 1.65×.
- **`--until-significant`** stops once a difference is 3.2 standard errors
  from zero. Simulations showed this wrongly calls equal bots different
  about 4% of the time. Runs that stop early overstate the size of a
  difference, so sizes are always taken from fixed-length runs.
- **`--factions all`** draws 6 of the 17 base factions per seed, so results
  aren't tuned to the six test factions.
- **Fresh seeds for confirmation.** We learned this one the hard way: the
  round planner looked like +0.19 VP on one seed set and was +0.06 on new
  seeds. The best of three variants on one seed set is mostly luck, so
  anything adopted is now re-checked on seeds nothing was tuned on.
- **Speed.** Games run in persistent worker processes (`workers.ts`), about
  35 games a minute on 10 cores. Profiling found the engine spending 54% of
  its time gathering reaction windows, so each window now indexes what
  could actually respond. Every move of the reference games stayed the
  same, and a game got 2.2× faster.

As a rule of thumb, a 0.3 VP difference needs about 250 games to confirm.

Games can be saved to the database and replayed in the app (`save.ts`),
which is how odd behaviour got diagnosed.

## The scorer bot

`scorer.ts` is a one-step lookahead bot. For each decision it generates
candidate actions, applies each to a copy of the game, and picks the one
whose result scores best by a value function.

- **Candidates.** For a tactical action it simulates the 8 most promising
  systems, plus every system it can produce in. Movement, landing,
  production and combat are played out in the simulation, with combat
  sampled.
- **Value function** (`value.ts`, `evaluate`): a weighted sum of victory
  points, progress towards each objective, planets and their resources,
  influence and specialties, trade goods, units, command tokens,
  technologies, action cards, secrets, damage to enemies, and threat to the
  home system.
- **Everything else is simulated too.** Agenda votes simulate each
  outcome, commodity trades are offered when both sides gain, it retreats
  from losing combats, and it chooses technology by simulating it.

The first evening's iteration tested each change in the arena (the
"Weights and features" table in EXPERIMENTS.md). A few lessons stood out:

- **Tactic tokens are the bottleneck.** Filling the fleet pool to 6 tokens
  cost 1.4 VP per seat. Bots that act more often win.
- **Simulating fewer systems hurts** (5 instead of 8: −0.76), mostly
  because home production fell out of the shortlist.
- **Two-ply lookahead** (crediting the best follow-up action) gave nothing
  at 3× the time.

Together the first night's changes were worth +2.37 VP per seat over the
bot with all of them switched off.

## A learned value function

The hand-written weights were the obvious weak point, so we trained a
neural network to judge positions (`net/`).

- **Data.** `yarn net:selfplay` records every 6th position from every seat
  of arena games, about 1,300 positions a game.
- **Inputs.** 65 numbers seen from one seat: victory points and the gap to
  the leader, objective progress, planets, tokens, technologies by colour,
  armies (own, neighbours', everyone's), strategy cards, phase, and
  `evaluate` itself.
- **Model.** An MLP (64, 32) with a linear skip path, trained with Adam in
  plain TypeScript, with no dependencies (`mlp.ts`).

The first attempt failed instructively. Predicting each seat's final VP
gave a network that ranked positions well overall (78% of seat pairs
ordered correctly, against 72% for `evaluate`), but it played far worse
(−2.15 VP). It had learned what no move changes: round, faction, the
others' scores. A move's effect on a score 1,000 moves away drowns in
noise.

What worked was temporal-difference learning, in steps:

- **v2.** Predict the hand-written value one round later. That is far less
  noisy, and a move's effect shows up quickly.
- **v3 and v4.** Predict the blend of the previous network and `evaluate`
  one round later (`--bootstrap`).
- **v5 and v6, without `evaluate` in the target.** These drifted towards
  expansion for its own sake (v6: −0.34).

The keeper was **v4-td-large blended 50/50 with `evaluate`**: +0.42 ± 0.09
VP per seat over the hand-written bot, the first learned value to beat it.

## Ideas that didn't pay

These were measured carefully and left switched off. Each is documented in
EXPERIMENTS.md with its numbers.

- **Learned strategy-card values** (`cards/`). We recorded 1,200 games where
  the bot picked 25% of its strategy cards at random, then used regression
  to measure what each card is worth: leadership and construction are
  strong, politics and diplomacy weak, warfare good early and imperial good
  late. Picking by these values was no better than the bot's fixed ranking
  (+0.05). The ranking already captured most of it, and which card you
  take moves a round's VP by only about ±0.2.
- **A round planner** (`planner.ts`). A diagnosis of 306 status phases found
  half ended with no public objective scored, usually with one more than
  half done, often a cost objective the bot had spent its planets on during
  the round. The planner commits each round to the nearest public and
  secret and values progress towards them. It scored sooner but gave up
  planets, and the early lead didn't compound: +0.06 on fresh seeds. Its
  strategy-card bonus (`planCards`) later turned out to matter once
  everything else was tuned.
- **Opponent replies.** After each leading candidate, every opponent gets
  one simulated tactical action against the bot. Assuming the worst made
  the bot timid (−0.51); half weight changed nothing.

## Automatic tuning: the big win

By then there were 24 interacting settings: 19 weights plus network share,
attack odds, token targets and the planner's card bonus. Tuning them one at
a time costs ~300 games per test and misses interactions, so we tuned them
all at once with **SPSA** (simultaneous perturbation stochastic
approximation, `tune/spsa.ts`).

- **One step.** Nudge every setting by ±c with random signs, giving bots
  "+" and "−". Play one seed with 3 seats each, both rotations. Move every
  setting by its sign times the VP margin.
- **Scales.** Weights move multiplicatively (±20% probes, clamped to between
  ÷10 and ×10). The other settings move linearly within their ranges.
- **Step size.** The step shrinks over time. 19 steps (38 games) a minute
  on 9 workers; `state.json` lets a run resume.

It ran overnight in three blocks: 6,436 steps and 12,872 games.

| After | Against the previous best (v4 blend) | Against the block before |
|---|---|---|
| block 1 | +1.18 ± 0.31 (stopped early, overstated) | |
| block 2 | +0.79 ± 0.08 (300 games) | +0.19 ± 0.09 |
| block 3 | +0.77 ± 0.07 (600 games) | −0.07 ± 0.08: levelled off |

That is about twice what the value network added. Checks that it's real:

- It holds against an opponent it never trained against: +1.04 over the
  hand-written bot, where the v4 blend managed +0.18.
- The network still matters inside the tuned bot: switching it off costs
  0.83.

What the tuner changed, and what it suggests about the game:

| Setting | Change | What it suggests |
|---|---|---|
| strategyToken | ×2.8 | strategy tokens are worth far more than we guessed: secondaries are cheap value |
| enemyUnits | ×1.7 | hurting opponents' forces pays |
| vp | ×1.4 | points matter more |
| technology | ×1.25 | technology matters more |
| units | ×0.67 | the bot's own units matter less |
| actionCard | ×0.76 | action cards matter less |
| fleet token target | 4 → 2 | keep tactic tokens for acting |
| attackOdds | 0.6 → 0.5 | attack at even odds |
| netShare | 0.5 → 0.31 | trust the network less once the weights are better |
| planCards | 0 → 2.9 | turn on the planner's card bonus |

These are now the scorer's defaults (`6e7069f`). The old settings remain as
arena presets: `hand` is the original weights with no network, and `v4` is
the previous best. The network's own inputs still use the original weights
(`HAND_WEIGHTS`), so the trained networks keep working.

## Retraining the network: no gain yet

v4 learned from games played by weaker bots, so we recorded 800 games of
the tuned bot (950k positions) and retrained with the recipe that made v4:
the blend of v4 and `evaluate` a round later.

- **v7.** Trained on the new games only. It overfits after one epoch, since
  680 training games is few. It scored −0.05 ± 0.08 against the default.
- **v7-all.** Trained on the new games plus the 1,193 older ones (2.5M
  positions). It scored +0.09 ± 0.08.

Both predict better than `evaluate` (validation error 1.41 against 1.95)
but play no better than v4, so v4 stays. Two things work against them:
the 0.31 network share was tuned for v4, and the training target still
blends in the hand-set `evaluate`, which the bot no longer uses.

## How fast the bots play

Good human games end late in round 5 or early in round 6. Tuned bots take
7.9 rounds on average. The leader has 5.6 VP after round 5 and 7.2 after
round 6, and only a third of games are over by the end of round 7. The bots
score about 1.5 VP a round once going, against about 2 for good players.
Earlier diagnosis points to where it goes:

- **Cost objectives.** These are missed because the bot spends during the
  round what it needed at status.
- **Secrets.** These are rarely scored.

## What's next

- Close the pace gap: measure and target the leader's VP at round 5, and
  find out why cost objectives and secrets slip.
- Retrain the network with a target that matches the bot. The bot now blends the network
  with `evaluate` under the tuned weights, but the training target still
  uses the original weights, because only those are recorded in the data.
- Tune the strategy-card values as well (the parser's names clash with
  other settings at the moment).
- One rare bug: a move occasionally plans more ships in a system than the
  fleet pool allows (seen once, seed 61541).

## How to reproduce

All commands run under Node 22: `fnm exec --using=22.12.0 yarn …`.

    yarn arena --bots scorer,v4 --seeds 150 --factions all [--until-significant]
    yarn tune --out arena-results/tune/<run> --hours 2
    yarn net:selfplay --out arena-results/selfplay/<run> --bots scorer --seeds 800
    yarn net:train --data arena-results/selfplay/<run> --out app/game/bots/net/models/<name>.json --horizon 25 --bootstrap v4-td-large
    yarn cards:record / yarn cards:analyze

Results land in `arena-results/`, which git ignores.
