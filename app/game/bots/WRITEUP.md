# Building a Twilight Imperium bot

## First attempt: language-model agents

From 19 October to 3 November 2026, the bot was a language model choosing each move, with no trained weights. It was meant to improve through its prompts, its retrieval and lessons from its own games.

### How a decision worked

**Prompt**

1. a rules digest;
2. a game block: factions, map and objectives;
3. the turn: a summary of what the seat could see (`viewFor`), its plan and the menu.

**Tools.**

- `search_guides` searched the SCPT Strategy Guides: 17 base-game episodes, transcribed and indexed in SQLite with full-text search.
- `lookup` returned exact card, unit and planet data.
- `search_lessons` searched lessons from past games.
- `combat_odds` gave exact combat odds.
- `choose` ended the decision with the move, a rationale, citations and a plan note.

**Memory.** Each decision had a fresh context. The only thing carried between turns was the plan note the agent wrote for itself, such as "take Mecatol in round 3". From 21 October the agent also planned in a separate call before each of its own turns.

### How it improved

Improvement was by hand:

1. Play a batch of games on fixed seeds.
2. Opus reviews the flagged decisions.
3. A person accepts each real mistake as an eval case: an exact logged position, with checks on the answer. A mistake of judgment also becomes a lesson, which a person has to activate.
4. Fix the prompt, the menu or the routing.
5. Rerun the evals, and record the numbers before and after.

### Timeline

| Dates | What happened |
|---|---|
| 19 Oct | Plan, scripted bot and harness. The knowledge base was built and the agent could search and cite the guides. |
| 20–21 Oct | Games on seeded Milty drafts. A richer turn summary showing risks, threats and objective progress. The agent chose its own builds, planned before its turns, and could make up to 50 lookups a decision. |
| 22 Oct | Lessons from reviews of its own games. The agent made its own reactions, votes and tie-breaks. Table talk: messages and non-binding deals. Checks for known mistakes, and evals rebuilt from replay logs. Batches with every seat an agent. Opus reviewed the flagged decisions. |
| 23–24 Oct | The agent wrote and answered its own trades, moved its own ships, could reposition, and wrote free-form moves. It also made its own combat, upkeep and voting choices, and could use every component action. Deal debts were checked. |
| 2–3 Nov | The cost per game was cut. In round 1 of one game with six Haiku agents, requests fell from 237 to 135 and cost from $0.51 to $0.38. Last fix: carriers allowed to take a home's last infantry. |

### What it taught us

- **It was slow and expensive.** One round of one game took about 19 decision-minutes of model time, even after the cost cuts.
- **Its play was never compared with a bot's.** The change log records eval pass rates and cost, for example 24 of 42 cases with Haiku. It does not record wins or VP against a baseline. Whether a change made it play better was a judgment from reading games.
- **It played no better than its menu.** The scripted bot proposed the plans, so the model's moves were limited by what the bot could see. Much of the change log is about widening the menu.
- **The code grew hard to reason about.** There were 28 agent modules (42 files with tests), a knowledge base and an eval suite.

## Second attempt: a search bot in TypeScript

### Where we started

The old bot and LLM-agent code was removed (`a498b0d`, 11 December), keeping only the app and the game engine. The engine meant a bot can try a move on a copy of the game and look at what happens.

The plan reversed the first attempt's weaknesses:

- **Measure before improving.** Build somewhere bots could play each other fairly and quickly. Every change is judged on wins and VP over hundreds of games, not on reading a few.
- **Start simple.** Write the simplest bot that plays the game properly, in code fast enough to play thousands of games.
- **Add cleverness only when the measurements support it,** and drop what they don't.

### The arena: measuring before improving

`yarn arena --bots a,b --seeds N` (`app/game/arena/`) plays full 6-player games between bots and reports victory points, wins, objectives, planets and moves per seat.

Most of the work here went into making comparisons trustworthy, because TI4 is very noisy: map, factions, seat and dice swing a game far more than a better bot does.

- **Pairing by seed.** A seed's rotations play the same map and factions with the bots swapped, so results are averaged within a seed first. That cut the variance by 1.65×.
- **Fresh seeds for confirmation.** We learned this one the hard way: the round planner looked like +0.19 VP on one seed set and was +0.06 on new seeds. The best of three variants on one seed set is mostly luck, so anything adopted is now re-checked on seeds nothing was tuned on.
- **Speed.** Games run in persistent typescript worker processes, about 70 games a minute on 10 cores.

As a rule of thumb, a 0.3 VP difference needs about 250 games to confirm.

Games can be saved to the database and replayed in the app (`save.ts`), which is how odd behaviour got diagnosed.

### The scorer bot

`scorer.ts` is a one-step lookahead bot. For each decision it generates candidate actions, applies each to a copy of the game, and picks the one whose result scores best by a value function.

- **Candidates.** For a tactical action it simulates the 8 most promising systems, plus every system it can produce in. Movement, landing, production and combat are played out in the simulation, with combat sampled.
- **Value function** (`value.ts`, `evaluate`): a weighted sum of victory points, progress towards each objective, planets and their resources, influence and specialties, trade goods, units, command tokens, technologies, action cards, secrets, damage to enemies, and threat to the home system.
- **Everything else is simulated too.** Agenda votes simulate each outcome, commodity trades are offered when both sides gain, it retreats from losing combats, and it chooses technology by simulating it.

The first evening's iteration tested each change in the arena.

### A learned value function

The hand-written weights were the obvious weak point, so we trained a neural network to judge positions.

- **Data.** `yarn net:selfplay` records every 6th position from every seat of arena games, about 1,300 positions a game.
- **Inputs.** 65 numbers seen from one seat: victory points and the gap to the leader, objective progress, planets, tokens, technologies by colour, armies (own, neighbours', everyone's), strategy cards, phase, and `evaluate` itself.
- **Model.** An MLP (64, 32) with a linear skip path, trained with Adam in plain TypeScript, with no dependencies (`mlp.ts`).

The first attempt failed instructively. Predicting each seat's final VP gave a network that ranked positions well overall (78% of seat pairs ordered correctly, against 72% for `evaluate`), but it played far worse (−2.15 VP). It had learned what no move changes: round, faction, the others' scores. A move's effect on a score 1,000 moves away drowns in noise.

What worked was temporal-difference learning, in steps:

- **v2.** Predict the hand-written value one round later. That is far less noisy, and a move's effect shows up quickly.
- **v3 and v4.** Predict the blend of the previous network and `evaluate` one round later (`--bootstrap`).
- **v5 and v6, without `evaluate` in the target.** These drifted towards expansion for its own sake (v6: −0.34).

The keeper was **v4-td-large blended 50/50 with `evaluate`**: +0.42 ± 0.09 VP per seat over the hand-written bot, the first learned value to beat it.

### Ideas that didn't pay

These were measured carefully and left switched off. Each is documented in EXPERIMENTS.md with its numbers.

- **Learned strategy-card values** (`cards/`). We recorded 1,200 games where the bot picked 25% of its strategy cards at random, then used regression to measure what each card is worth: leadership and construction are strong, politics and diplomacy weak, warfare good early and imperial good late. Picking by these values was no better than the bot's fixed ranking (+0.05). The ranking already captured most of it, and which card you take moves a round's VP by only about ±0.2.
- **A round planner** (`planner.ts`). A diagnosis of 306 status phases found half ended with no public objective scored, usually with one more than half done, often a cost objective the bot had spent its planets on during the round. The planner commits each round to the nearest public and secret and values progress towards them. It scored sooner but gave up planets, and the early lead didn't compound: +0.06 on fresh seeds. Its strategy-card bonus (`planCards`) later turned out to matter once everything else was tuned.
- **Opponent replies.** After each leading candidate, every opponent gets one simulated tactical action against the bot. Assuming the worst made the bot timid (−0.51); half weight changed nothing.

### Automatic tuning: the big win

By then there were 24 interacting settings: 19 weights plus network share, attack odds, token targets and the planner's card bonus. Tuning them one at a time costs ~300 games per test and misses interactions, so we tuned them all at once with **SPSA** (simultaneous perturbation stochastic approximation).

- **One step.** Nudge every setting by ±c with random signs, giving bots "+" and "−". Play one seed with 3 seats each, both rotations. Move every setting by its sign times the VP margin.
- **Scales.** Weights move multiplicatively (±20% probes, clamped to between ÷10 and ×10). The other settings move linearly within their ranges.
- **Step size.** The step shrinks over time. 19 steps (38 games) a minute on 9 workers; `state.json` lets a run resume.

It ran overnight in three blocks: 6,436 steps and 12,872 games.

| After | Against the previous best (v4 blend) | Against the block before |
|---|---|---|
| block 1 | +1.18 ± 0.31 (stopped early, overstated) | |
| block 2 | +0.79 ± 0.08 (300 games) | +0.19 ± 0.09 |
| block 3 | +0.77 ± 0.07 (600 games) | −0.07 ± 0.08: levelled off |

That is about twice what the value network added. Checks that it's real:

- It holds against an opponent it never trained against: +1.04 over the hand-written bot, where the v4 blend managed +0.18.
- The network still matters inside the tuned bot: switching it off costs 0.83.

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

 The tuned bot, with v4 at netShare 0.227, is the `scorer` that the Rust networks are measured against below.

### Retraining the network: no gain

v4 learned from games played by weaker bots, so we recorded 800 games of the tuned bot (950k positions) and retrained with the recipe that made v4: the blend of v4 and `evaluate` a round later.

- **v7.** Trained on the new games only. It overfits after one epoch, since 680 training games is few. It scored −0.05 ± 0.08 against the default.
- **v7-all.** Trained on the new games plus the 1,193 older ones (2.5M positions). It scored +0.09 ± 0.08.

Both predict better than `evaluate` (validation error 1.41 against 1.95) but play no better than v4, so v4 stays. Two things work against them: the 0.31 network share was tuned for v4, and the training target still blends in the hand-set `evaluate`, which the bot no longer uses.

This was where the TypeScript bot stopped. A small network trained on a few thousand games, at 35 games a minute, had run out of room. More data and a network that can see the map needed a faster engine and a GPU.

### How fast the bots play

Good human games end late in round 5 or early in round 6. Tuned bots take 7.9 rounds on average. The leader has 5.6 VP after round 5 and 7.2 after round 6, and only a third of games are over by the end of round 7. The bots score about 1.5 VP a round once going, against about 2 for good players. Earlier diagnosis points to where it goes:

- **Cost objectives.** These are missed because the bot spends during the round what it needed at status.
- **Secrets.** These are rarely scored.

## Third stage: Rust and self-play

The plan for this stage was to keep the scorer's one-ply search, and replace its value function with a larger network that understands the map, trained on its own games.

### Porting the engine to Rust (14 December)

Wrote a one-to-one port of the TypeScript engine and bots, with the TypeScript as the reference. Claude agents ported the modules in parallel, in waves, with unported functions left as `todo!()` so the build always passed and the parity run showed what was missing.

Exact parity was the hard part, because small JavaScript behaviours change results. It is checked by replaying recorded TypeScript games through Rust and comparing a digest of the state after every move: 69 of 69 base-game games and 60 of 60 card games match, and the bots make the same choice in all 51,355 recorded scorer decisions. Every change since has been rechecked against these.

The Rust engine runs about 14× faster than the TypeScript one. With a network in the loop, six learned bots play about 180 games a minute on 10 threads.

### The graph network

- **Encoding**, from one seat's view, with the others rotated so that seat is player 0. Only what that seat could see is used.
  - one row per system: tile, anomalies, wormholes, each player's ships, ground forces, structures and tokens, and the planets;
  - edges for adjacency, wormholes included;
  - one row per player: VP, tokens, trade goods, technologies, strategy cards, cards held, planets;
  - one row per revealed objective and own secret, with each seat's progress;
  - global features: round, phase, speaker, laws, and the 65 hand-made features from v4.
  - Prophecy of Kings and Thunder's Edge have slots already, zero in base games.
- **Network**: embed the systems and players, run rounds of message passing over the map's edges, pool the systems by who owns them, then an MLP. Version 1 is 64 wide with 3 rounds and a 256 → 128 trunk.
- **Heads:** each seat's share of the result (a softmax over the six seats: 1 for the winner), and each seat's final VP as a second target.
- **Training** in PyTorch on the M1 Max GPU.
- **Inference** in Rust, hand-written and batched, matching PyTorch to within 1e-6.
- **In the bot,** the network's value of my seat is blended with `evaluate`: `netShare` sets its weight, and `learnedScale` converts a share of the result to VP, measured for each network so its spread across a decision's candidates matches `evaluate`'s.

### A warm start that predicted well and played badly

`warm-td` was trained on 2,000 games of `scorer` (4.0M positions), with TD(λ = 0.7) targets. It predicted results better than the scorer's own value (it picked the winner 47% of the time, against 41%), yet it made the bot worse, and worse the more weight it got (−0.15 wins per game at netShare 0.5). It had only seen positions on the scorer's own path, so it separated one decision's candidates badly. Like v7 before it, good validation numbers didn't make a good player.

### Expert iteration: the self-play loop

Each generation (`learn/loop.py`, later `loop2.py`):

1. **Self-play:** 2,000 games with all six seats the current best bot, choosing by a softmax over its candidates' values for a little exploration.
2. **Train** on a replay window of the last few generations, with TD(λ = 0.7) targets: a mix of the network's own value about a round later and, at the end, the real result.
3. **Gate:** paired games against the current best. Keep the new network only if it wins.

| Run | When | What happened |
|---|---|---|
| First loop | 14–15 Dec overnight | 22 generations of about 26 minutes. gen-020 beat `scorer` by **+0.16 ± 0.03 wins per game** over 800 fresh games. Nearly all of the gain came in the first 12 generations. |
| Second loop | 15 Dec | The network's weight in the blend was allowed to grow. It rose from 0.227 to 0.427 and stopped. gen-029 beat `scorer` by +0.22 but was level with gen-020 head to head: the network replaced more of `evaluate` without getting stronger. |
| Overnight settings test | 15–16 Dec | Three loops in turn: a control, more games per generation, and late wins discounted. Only the discount helped. |

"Wins per game" here is the difference in games won between the two bots, per game, on paired seeds.

The overnight test found:

- **The control** stayed on the plateau. Its two kept networks had passed the gate by luck.
- **More data per generation** (4,000 games and a longer window) never passed a gate. Training longer on one network's games seemed to pull the next network away from it rather than past it.
- **Discounting late wins** (`--win-discount 0.85`: a game's result counts 0.85× less for each round it lasts past round 6) gave `nC-008`, **+0.070 ± 0.023 wins per game over gen-029** across 1,600 games, and +0.255 over `scorer`. It doesn't win sooner against itself. The likely reason is that the discount shrinks the noisiest part of the target, the long games decided by many later moves.

`nC-008` is the best bot so far.

### A sequential gate

The overnight test showed the old gate, 150 seeds, was too noisy: in simulation it kept 44% of networks that were no better, so half the "kept" generations were luck. `learn/gate.py` now plays in batches of 50 seeds and stops when a sequential probability ratio test decides between "no better" and "0.05 wins per game better", with a cap of 800 seeds. It keeps 2% of networks that are no better and 78% of those 0.07 better, for about 5–7 minutes a generation instead of 2.

### Ideas that didn't pay, again

Each is measured in `engine-rs/TRAINING.md` and left switched off.

- **A policy head to prune candidates.** A second head ranks the candidates before simulating them, so only the top k are valued. At k = 3 it kept the full bot's choice 90% of the time, and lost only 0.02 VP per decision, yet the pruned bot lost 0.14 wins per game. Small misses compound over about 25 action choices a game, and it was at most 2.2× faster.
- **A network with lower validation error.** `pol-020`, the jointly trained value and policy network, was better than gen-020 on held-out games on every measure and lost to it in the arena (−0.09). Every network must pass the gate.
- **Trading by the network's shares.** In a six-player game a trade that helps both partners hurts the other four, which the old trading rules don't see. Judging trades by my share of the result was worse with promissory notes (the network had hardly seen them change hands), and at best level without them (+0.06 ± 0.03, not significant).
- **Strategy cards picked by the network.** It picked Politics far more and Leadership almost never, and lost (−0.13). Every pick in its training games was the heuristic's, so a card's value was mixed up with when the heuristic takes it. One generation with 30% random picks moved its choices, but it still lost to `nC-008` (−0.05).
- **Search past the one-ply choice.** A tree search over turns got worse the more it searched (−0.08 to −0.15), because values after other players' turns are lower for me, so the more a move was explored the worse it looked. A fixed-depth lookahead over the next players' turns was level at one turn and worse beyond. Dice turned out to matter little (a reshuffle changed the choice only 6% of the time); the opponent model mattered more, but even modelling opponents exactly as the bot plays gained nothing. The reason: a network trained by TD on these games already predicts what happens over the other players' next turns. In a six-player game my own next decision is five turns away, which is where search would find something new. Play-time search is parked.

### What we learned

- **Strength has come from the network and its training,** not from search on top of it: the TD loop (+0.16, then +0.22 against `scorer`), and discounting late wins (+0.07 more).
- **Validation error is not strength.** v7, warm-td and pol-020 all predicted better and played worse or no better. Only games decide.
- **The gate's noise was as big as the gains.** Half of the earlier loops' kept generations were luck. The sequential gate fixes that, at the cost of more games.
- **A bigger network did not help.** 3.6× the parameters, trained on all the data and then on its own games, stayed 0.15 wins per game behind the small one (below).

### A bigger network: no gain (16–17 December)

The network's size can now be set in training and is read by Rust from the model's metadata. `big-001` is 128 wide with 4 rounds of message passing and a 512 → 256 trunk: 1.43M parameters, against 0.40M. It was trained from scratch on every position recorded so far (117M, from 59 data folders), for two epochs with the late-win discount, at about 8,400 positions a second, 7 hours. In the bot it costs 553 µs per position, encoding included, against 355 µs for the current size.

On held-out games it predicted about as well as `nC-008`, and it lost to it: the gate rejected it at 100 seeds, −0.14 ± 0.06 wins per game.

A self-play loop then ran overnight from big-001, 19 generations of about 30 minutes, each tracked against `nC-008`. One generation was kept, `big-005` (+0.11 ± 0.04 over big-001), but it was still −0.15 ± 0.05 behind `nC-008`. Nothing passed in the 15 generations after it.

Size is not the bottleneck. The small network's edge more likely comes from its long history: 37 generations trained on its own play and gated, 17 of them kept, which one night of training does not replace.

## What's next

- **Run the loop overnight from `nC-008`** with the sequential gate and `--win-discount 0.85` as the default. It has not been run from the best network yet.
- **Better inputs and targets:** threat and reach features, value heads that agree with each other from every seat's view, a refreshed policy head.
- **Strategy cards by the network** over several generations of self-play with random picks, so it learns from its own choices.
- **Trading without notes and without a margin,** confirmed on more seeds and at tables where every seat trades by shares.
- **Search within my own turn** (production, secondaries), which is still untried.
- **The pace gap:** bots still take longer than good players. Cost objectives and secrets slip.
- **Prophecy of Kings and Thunder's Edge,** once their parity recordings exist; the encoding already has room for them.
- One rare bug: a move occasionally plans more ships in a system than the fleet pool allows (seen once in TypeScript, seed 61541).
