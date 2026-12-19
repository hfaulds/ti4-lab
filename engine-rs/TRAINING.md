# Training a value network by self-play

The plan for learning TI4 play on the Rust engine. The base game comes
first. The encoding already has room for Prophecy of Kings and Thunder's
Edge, so the switch later is a change of data, not of schema.

## Approach: expert iteration on the scorer's search

The scorer already does a one-ply search:
1. It generates candidate moves (`bots/plans.rs`).
2. It simulates each through the engine.
3. It scores the result with a value function: `evaluate`, blended with a
   small network.

We keep the search and replace the value function with a larger network
that understands the map. The network trains on positions from its own
games, by bootstrapping (temporal-difference learning). This worked for v4
in TypeScript: `app/game/bots/EXPERIMENTS.md`, "Value network".

- **What it doesn't do yet:** a policy head (which candidates to try) and
  MCTS (search deeper than one ply). Both come after the value loop works.
- **Why no policy-based AlphaZero:** TI4's moves are compound (a fleet's
  movement, production orders). A full policy over them is a research
  problem of its own. The candidate generator is a ready-made, strong move
  prior.

## Parts

| Part | Where | Runs on |
| --- | --- | --- |
| Encoder: state and seat to tensors | `engine/src/learn/encode.rs` | CPU (Rust) |
| Self-play: games with exploration, writing shards | `engine/src/bin/selfplay.rs` | CPU, 10 threads |
| Inference: forward pass of the trained network | `engine/src/learn/net.rs` (hand-written, `matrixmultiply`, batched) | CPU |
| Training | `learn/` (Python, PyTorch) | GPU (MPS, M1 Max) |
| Gate: new network against the last and against `scorer` | `bin/arena` | CPU |

Weights go from PyTorch to Rust as safetensors. Rust and PyTorch must agree
on a shared set of test inputs to within 1e-4.

## Encoding (version 1)

Everything is seen from one seat (`me`), with the other players rotated so
that `me` is player 0, then clockwise. Only what that seat could see is
used: their own hand, and counts of everyone else's hidden cards.

- **`systems`: `[S, F_sys]`**, one row per system on the board.
  - Tile: anomalies, wormholes, planet count, and total resources and
    influence.
  - For each of the 6 players, relative to `me`: ship counts by type,
    ground forces, structures, and command token present.
  - Planets, summed: controller one-hot (6 plus none), exhausted,
    specialties, traits, legendary, attachments.
  - Flags: home system of seat k, Mecatol Rex, frontier token, activated
    this turn.
  - PoK and TE slots exist but are zero in base games: mechs, exploration
    tokens and relics.
- **`edges`: `[E, 2]`**, adjacency as `board::adjacent_systems`, with
  wormholes included.
- **`players`: `[6, F_pl]`**, per seat relative to `me`:
  - VP, and VP to go
  - command pools and trade goods/commodities
  - technologies by colour, plus a multi-hot over technologies
  - strategy cards held and exhausted
  - passed
  - action card count, secrets held and scored, and promissory notes
  - planets, resources and influence
  - leaders and relics (zero in base games)
- **`objectives`: `[O, F_obj]`**, the revealed publics plus `me`'s own
  secrets: points, stage, and who has scored it. Progress comes from
  `objective_progress` for every seat.
- **`global`: `[F_g]`**:
  - round, phase one-hot, speaker relative to `me`, laws in play;
  - the 65 hand-made features from `bots/net/features.rs` (a strong
    shortcut: v4 proved them useful).

## Network (version 1)

1. Embed each system row and each player row: a linear layer, then ReLU,
   width 64.
2. Run 3 rounds of message passing over the edges:
   `h ← h + MLP([h, mean of neighbours' h])`.
3. Pool the systems: their mean, plus the system rows weighted by
   ownership, per seat.
4. Concatenate everything, and pass it through an MLP (256 → 128).
5. Heads:
   - `value[6]`: each seat's expected share of the result, `softmax` over
     seats. The share is 1 for the winner, or, if nobody wins, final VP
     divided by the sum.
   - `vp[6]`: each seat's predicted final VP, as an auxiliary loss.

The bot uses the value of `me`, blended with `evaluate` as v4 was (the
`netShare` setting): `scorer:learned=<model>[,netShare=x][,learnedScale=k]`.
The learned term is `weights.vp × learnedScale × value[0]` (plus the
scorer's ±win bonus), so `learnedScale` is VP per unit of result share. Its
default, 25, makes the term's spread across a decision's candidates match
`evaluate`'s (median of per-decision standard deviations over 446 decisions
of scorer games with `dev`: `cargo run --release --bin learned -- scale`).
Re-measure for each new model; `learned bench` times the forward pass.
`engine/tests/learn_net.rs` checks it against PyTorch (`export_check.py`).

## Targets

Bootstrapped TD(λ):
- The target for a position is λ-mixed between the network's value for
  this seat about one round later and, at the end of the game, the actual
  result.
- λ = 0.7 to start. Earlier experiments found final results alone too
  noisy, and pure bootstrapping drifts (v6).
- Keep `evaluate` in the blend during play while the network is young.

## Loop

For each generation:
1. **Self-play:** about 2,000 games with the current network, with all six
   seats driven by it.
   - Exploration: softmax over the candidates' values at temperature τ
     (0.1 early), and greedy in the final round.
   - Sample every move, every seat, and write shards to
     `learn/data/gen-NNN/`.
2. **Train** on a replay window of the last 5 generations: Adam, batch
   1024, MSE on value plus 0.1 × MSE on VP, on the GPU (MPS). Export
   `learn/models/gen-NNN.safetensors`.
3. **Gate:** 600 paired-seed games against the last accepted network and
   against `scorer`. Accept when win share and VP are ≥ 2 se better against
   the last network. Track progress against `scorer`.
4. Repeat.

At about 4 games per second, self-play is about 9 minutes per generation,
and training should be about as long.

## Milestones

1. The network trained on scorer games (a supervised warm start) matches
   v4 in the arena.
2. The loop beats `scorer` by ≥ 2 se on win share.
3. Switch to PoK and TE once their parity recordings exist.

## Results

### Warm start (2026-12-14)

`warm-td` was trained on 2,000 scorer games (4.0M positions) with TD(λ=0.7) targets bootstrapped from the scorer's value. It beat `result` targets, which memorised individual games within one epoch:

| Model | Error vs result | Picks the winner | Scorer's estimate on the same games |
|---|---|---|---|
| `warm-td` | 0.112 | 47% | 0.119, 41% |

In the arena, blended into the scorer in place of v4, it was worse than the old model (plain `scorer`), and worse the more weight it got:

| netShare | Win diff per game | VP per seat |
|---|---|---|
| 0.227 | −0.07 ± 0.055 | −0.10 ± 0.09 |
| 0.5 | −0.15 ± 0.05 | −0.38 ± 0.09 |

It predicted outcomes well but separated the candidates of one decision badly, having only seen positions on the scorer's own path.

### First self-play loop (2026-12-14 21:29 to 2026-12-15 07:03)

`learn/loop.py --best warm-td --games 2000 --share 0.227` ran 22 generations, about 26 minutes each. Each generation:
- 2,000 self-play games, sampling every 6th move, temperature 0.05 VP;
- one epoch of training on `warm-sparse` plus the last 4 generations;
- a gate of 300 paired games against the current best.

Eleven generations were kept: 1–3, 5, 6, 8 and 10–12, then 20. Nearly all the gains came in the first 12 generations. From 13 to 22 only gen 20 was kept.

Final match against the old model (`scorer`, the v4 net at 0.227), 400 fresh seeds (8,000,000+), 800 paired games:

| Bot | Games won (of 800) | Win diff per game | VP per seat |
|---|---|---|---|
| `scorer:learned=gen-020,netShare=0.227,learnedScale=21.5` | 464 vs 336 | **+0.160 ± 0.031** | **+0.27 ± 0.05** |
| `scorer:learned=gen-008,netShare=0.227,learnedScale=21.4` | 463 vs 337 | +0.158 ± 0.032 | +0.18 ± 0.06 |

The learned value is still only 22.7% of the blend, so `evaluate` still carries most of the decision. Next: a policy head (see the memory of the plan), then selective search.

### Policy head (2026-12-15)

**Goal.** Rank the candidates of the scorer's action choice with a learned policy, and simulate and value only the top k. Today the scorer simulates and values every candidate, about 10 per action choice.

**Design.** The policy scores each candidate from:
- the current position's trunk output `t [128]`, computed once per decision;
- the target system's embedding after message passing (`h[cand_sys]`, 64);
- a feature row of 74 values that describes the move (`learn/policy_schema.json`).

That row is computed from the move and the current position only, never from the simulated result, so pruning happens before any simulation. This is also why there are no evaluate-delta features: they would need the simulation that pruning saves.

The head is an MLP (266 → 128 → 64 → 1) with a softmax over the candidates. The spec is in ARCH.md, "Policy head", and the shards in FORMAT.md, "Policy shards".

Each policy row holds its own position instead of an index into the value shards. Decisions don't fall on the value shards' sampled plies, and a position costs only about 700 bytes compressed.

How the bot prunes (`scorer:...,policy=<model>,policyTopK=k`):
- Passing is always valued, outside the budget of k.
- The strategic and tactical moves are simulated in policy order until k of them are legal.
- The kept moves then compete exactly as before, in the generators' order.
- With the default `policyTopK=0` nothing changes: decisions 69/69 (scorer 51,355 decisions matched) and parity 69/69.

**Data.** `selfplay --policy`, 5,000 games of `scorer:learned=gen-020,netShare=0.227,learnedScale=21.5` at temperature 0.05, seeds 9,200,000+, 32 minutes. This gave 718,000 decisions in `learn/data/policy-g20` (0.5 GB), plus 5.06M value positions.
- A choice has 9.7 candidates on average, at most 17.
- Passing is the best candidate in 25% of decisions.
- The top two candidates are close: the median gap is 0.054 VP, and the median spread within a decision is 0.13 VP.

**Targets.** `target = 0.5·softmax(cand_value/τ) + 0.5·one_hot(best)`, with cross-entropy loss. `best` is the greedy scorer's choice: the highest blended value, not the candidate the sampling played.

τ was fit by training the head alone, with gen-020's trunk frozen, on 119k decisions:

| τ (VP) | top-1 | regret@3 (VP) |
|---|---|---|
| 0.03 | 0.499 | 0.039 |
| 0.1 | 0.497 | 0.038 |
| 0.3 | 0.497 | 0.036 |

It hardly matters; 0.3 was kept. The soft part only orders the near-ties.

**Models.**
- `polhead-020`: that head-only run with τ = 0.3. Its trunk and value are exactly gen-020's.
- `pol-020`: `learn/train_policy.py`, trained jointly from gen-020.
  - One pass over the policy data: 2,396 steps of 256 decisions, each step paired with 512 value positions (TD(λ=0.7), from gen-020 plus the new games, 2.9M positions).
  - Loss: value + 0.1·CE. Learning rates: trunk 1e-4, head 1e-3, wd 0.05, dropout 0.3. 17 minutes on MPS.
  - The value head did not suffer. On the same validation positions, error vs result went from 0.1024 (gen-020) to 0.0967, VP MAE from 1.375 to 1.336, and winner accuracy from 0.520 to 0.545.
  - In the arena, the policy (`policy=pol-020`) was used with gen-020 values (`learned=gen-020`), so only the pruning differs.

Rust and PyTorch agree on 256 held-out decisions (2,508 candidates): max abs diff 1.0e-6 for `polhead-020` and 2.2e-6 for `pol-020` (`engine/tests/learn_net.rs` `policy_matches_pytorch`, with `POLICY_MODEL`).

**Agreement with the full scorer's choice** on held-out games (35,452 decisions):
- *top-k*: `best` is among the policy's top k.
- *kept@k*: `best` is in what the pruned bot values, that is passing plus the top k other moves.
- *regret@k*: VP lost by the pruned set's best.
- *gen order*: kept@k when the first k moves are taken in the generators' order.

| k | top-k (pol-020) | kept@k (pol-020) | regret@k (pol-020) | kept@k (polhead-020) | kept@k (gen order) | decisions pruned |
|---|---|---|---|---|---|---|
| 1 | 0.590 | 0.685 | 0.075 VP | 0.615 | 0.514 | 100% |
| 3 | 0.876 | 0.899 | 0.022 VP | 0.859 | 0.668 | 96% |
| 8 | 0.988 | 0.990 | 0.003 VP | 0.987 | 0.875 | 63% |

`polhead-020`'s top-3 is 0.827.

**Arena.** Paired seeds. Against gen-020: 300 seeds (8,500,000+), 600 games. Against `scorer`: 200 seeds (8,600,000+), 400 games. Here "ms/decision" covers every decision of the bot (prompts included), from the arena's `decide_ms`. Games/min is for a lineup of six copies of the bot, 60 games on 10 threads (seeds 8,700,000+). Full gen-020 plays at 179 games/min and about 3.05 ms/decision. Plain `scorer` takes about 1.65 ms/decision.

| Policy | k | vs gen-020: win diff | VP | vs `scorer`: win diff | VP | ms/decision | games/min |
|---|---|---|---|---|---|---|---|
| polhead-020 | 1 | −0.660 ± 0.030 | −2.09 ± 0.06 | −0.500 ± 0.043 | −1.82 ± 0.09 | 1.5 | 396 |
| polhead-020 | 3 | −0.237 ± 0.035 | −0.62 ± 0.06 | −0.110 ± 0.048 | −0.42 ± 0.09 | 1.9 | 302 |
| polhead-020 | 8 | −0.027 ± 0.028 | −0.03 ± 0.04 | +0.145 ± 0.048 | +0.18 ± 0.09 | 2.8 | 194 |
| pol-020 | 1 | −0.400 ± 0.033 | −1.29 ± 0.06 | | | 1.4 | |
| pol-020 | 3 | −0.137 ± 0.033 | −0.38 ± 0.06 | +0.070 ± 0.043 | −0.11 ± 0.08 | 1.9 | |
| pol-020 | 8 | −0.050 ± 0.026 | −0.04 ± 0.03 | | | 2.8 | |

The arena logs are `learn/logs/policy-*.jsonl`. The pol-020 cells left blank weren't run, for lack of time. Its cost per decision matches polhead-020's (same head), so its games/min should too.

**Findings.**
- Pruning costs strength steeply even when agreement looks high. At k = 3, pol-020 keeps the full scorer's choice 90% of the time, and the value lost per decision is only 0.02 VP, yet the pruned bot loses 0.14 wins per game to the full one. The misses compound over the roughly 25 action choices a seat makes in a game. The agreement is also measured on the full scorer's own positions, not on the positions the pruned bot reaches.
- Joint training (pol-020) roughly halves the loss of the head-only policy at the same k. More data and capacity should keep helping.
- The speed gain is small: at most 2.2× the games per minute at k = 1, and 1.7× at k = 3. Simulating action choices is only part of a decision's cost: production, secondaries and combat prompts are untouched. Ranking also costs a forward pass and an encoding per choice.
- At k = 8 the bot is close to full gen-020 (−0.03 ± 0.03 with polhead-020; −0.05 ± 0.03 with pol-020) and only about 8% faster.
- Against plain `scorer`, pol-020 at k = 3 still wins slightly (+0.07 ± 0.04 wins per game), but most of gen-020's +0.16 edge is lost.
- **Verdict:** top-k pruning of the action choice is not worth it with this policy. Use the policy instead as a prior for deeper search, as an ordering for progressive widening in MCTS, or to spend the time saved on 2-ply search of the top few.

As a value network without pruning, `pol-020` lost to `gen-020`, even though it scored better on held-out data:

| Bot | Win diff per game | VP per seat |
|---|---|---|
| `scorer:learned=pol-020,netShare=0.227,learnedScale=12.5` vs `gen-020` (150 seeds, 300 games) | −0.09 ± 0.05 | −0.27 ± 0.09 |

Lower validation error is no guarantee of a stronger player, so every network still has to pass the arena gate.

### Second loop: the network's weight may grow (2026-12-15 13:38 to 17:18)

`learn/loop2.py --best gen-020 --start-gen 23 --games 2000 --share 0.227 --base learn/data/policy-g20`. The same loop as before, except each gate also tries the new network at netShare + 0.1, and the better passing option is kept. The replay window was the 5M positions of gen-020 self-play from the policy run, plus the last 4 generations.

| Gen | Kept | netShare | Gate vs best (wins, VP) | Tracking vs `scorer` (300 games) |
|---|---|---|---|---|
| 23 | no | 0.227 | −0.07, +0.03 (at 0.327: −0.07, −0.03) | |
| 24 | yes | 0.327 | +0.05, +0.15 | +0.23 ± 0.055 |
| 25 | yes | 0.427 | +0.10, +0.15 | +0.20 ± 0.055 |
| 26 | no | 0.427 | −0.07, −0.11 (at 0.527: −0.11, −0.19) | |
| 27 | yes | 0.427 | +0.01, +0.09 (at 0.527: −0.07) | +0.15 ± 0.055 |
| 28 | yes | 0.427 | +0.01, +0.08 (at 0.527: −0.09) | +0.25 ± 0.054 |
| 29 | yes | 0.427 | +0.10, +0.08 (at 0.527: 0.00) | +0.15 ± 0.055 |

The weight rose to 0.427 and stopped: 0.527 lost in every try.

Final matches on the same 400 fresh seeds (8,800,000+), 800 paired games each:

| Match | Games won | Win diff per game | VP per seat |
|---|---|---|---|
| `gen-020` (0.227, scale 21.5) vs `scorer` | 471 / 329 | +0.177 ± 0.032 | +0.39 ± 0.06 |
| `gen-028` (0.427, scale 14.6) vs `scorer` | 497 / 303 | +0.242 ± 0.033 | +0.32 ± 0.06 |
| `gen-029` (0.427, scale 13.5) vs `scorer` | 487 / 313 | +0.217 ± 0.033 | +0.35 ± 0.06 |
| `gen-029` vs `gen-020` | 397 / 403 | −0.007 ± 0.032 | −0.01 ± 0.05 |

The second loop is no clear gain. Against the old model, gen-028 and gen-029 are 0.04–0.07 wins per game ahead of gen-020 on the same seeds, within the noise. Head to head, gen-029 and gen-020 are even. The network now carries 43% of the blend instead of 23% at the same strength, so it has partly replaced `evaluate`, but the value it can add at 1-ply has levelled off. The levers left are deeper search, better targets, and more data per generation.

### Trading (2026-12-15)

**Goal.** Trade by the network's per-seat result shares. In a 6-player game, a trade that helps both partners hurts the other four. The scorer's old rules don't see that:
- It proposes the full commodity swap with a neighbour when its own blended value rises and a crude formula guesses the partner gains.
- It accepts anything that raises its own value.

The criterion here is my share of the result. Shares sum to 1, so a partner's gain counts against me in proportion to how much of a threat they are.

**Design** (`scorer:...,tradeNet=1`, Rust only; it does nothing without `learned=`):
- **Answering.** Accept iff my share after accepting (my seat, the network's `value[0]`) beats my share before by more than `tradeMargin` (default 0.002). The Support for the Throne guard and `trade=0` still apply first.
- **Proposing** (on its own turn, before its action, as before; `net_trade_offer` in `bots/scorer.rs`).
  - Each partner the active player may still trade with this turn gets the offers of `trade_sides`:
    - commodity swaps, all or half of each side's, either side possibly nothing (gifts included);
    - commodities for 1–3 trade goods, and the reverse;
    - with `tradeNotes` (default on): a Ceasefire, Political Secret or Trade Agreement of either side's own colour, for commodities, 1–2 trade goods or the same note back.
  - That is at most about 40 offers per partner, usually 5–20. Each offer is simulated as accepted.
  - My gain is Δ my share. Offers that gain me more than the margin are then valued from the partner's seat; that gain is Δ their share.
  - The bot proposes the offer with the largest Nash product gain_me × gain_partner, both above the margin. It still offers at most once per partner per round.
  - A partner found not worth an offer isn't valued again in that round until either side's commodities or trade goods (capped at 3) change.
  - All valuations are batched (`trade_shares`, which reuses the board's adjacency through `Shared::on_board_of`).
- **Hidden information.** The encoding of seat s uses s's own secret objectives (rows and the hand-made secret features), action cards and held promissory notes. The partner's side is therefore valued on `public_view(state, partner, me)`, which hides that partner's private items:
  - Their unscored secrets and action cards become unknown placeholders. The encoder skips them, so the counts (which are public) are kept but the contents are not.
  - Notes they hold of a third player's colour become "other note" placeholders.
  - Notes of their own colour or of the bot's stay visible. The bot can infer these, since transactions are public.
  - Seen from any other seat, `public_view` encodes exactly like the real state (unit test).
  - The one leak left: the engine's legality check, which says whether the partner still holds their own note.
- **Arena counts.** `arena --out` now writes per seat `trades: {proposed: {kind: n}, accepted: {kind: n}}`. The kinds are support, note, tg, swap and gift. Accepted is counted on the proposer.
- **Tests** (`engine/tests/trading.rs`):
  - The clear leader (9/10 VP) offers 1 commodity for 3 of ours. The old rule accepts it (+0.9 for the trade good against −0.6 for the commodities). tradeNet refuses it: my share goes 0.0107 → 0.0100, the leader's 0.9618 → 0.9642.
  - `public_view` hides only the private items.
  - `trade_sides` stays small.
  - Defaults are unchanged: `decisions` 69/69 (scorer 51,355 decisions matched), `parity` 69/69.

**Arena.**
- B is `scorer:learned=gen-029,netShare=0.427,learnedScale=13.5`; T is B with `tradeNet=1` (notes on, margin 0.002).
- Matches: 300 seeds (8,950,000+), 600 paired games each; every seat trades with whoever it may.
- Games/min is for the whole mixed match on 10 threads.
- Trades are per game, summed over the 3 seats of the first bot, as proposed/accepted.
- In (e), the `decisions`/`parity` check ran at low priority alongside, which slightly inflates its timings.

| Match | Win diff per game | VP per seat | ms/decision (first bot / second) | games/min | First bot's trades: proposed/accepted |
|---|---|---|---|---|---|
| (a) T vs B | −0.070 ± 0.034 | −0.21 ± 0.05 | 5.35 / 3.25 | 132 | note 3.75/2.71, support 2.48/1.36, tg 1.02/0.95, swap 0.50/0.47, gift 0.17/0.12 |
| (b) T vs B `trade=0` | −0.003 ± 0.029 | +0.00 ± 0.04 | 5.65 / 2.93 | 130 | note 4.29/0.73, swap 2.05/0.31, tg 1.44/0.24, support 2.63/1.40 |
| (c) T vs `scorer` | +0.083 ± 0.039 | +0.17 ± 0.07 | 5.28 / 1.71 | 163 | note 4.13/1.95, tg 1.09/0.87, swap 0.55/0.51, support 2.57/1.34 |
| (d) T `tradeNotes=0` vs B | −0.030 ± 0.032 | −0.12 ± 0.05 | 3.67 / 3.16 | 165 | tg 1.42/1.26, swap 0.70/0.64, gift 0.23/0.16, support 2.56/1.36 |
| (e) T `tradeNotes=0,tradeMargin=0` vs B | +0.057 ± 0.034 | +0.06 ± 0.05 | 3.89 / 3.46 | 154 | tg 6.35/5.77, swap 1.08/1.04, gift 0.88/0.49, support 2.44/1.30 |

- The arena logs are `learn/logs/trade-{a..e}.jsonl`.
- In (a) the B seats proposed swap 7.64/2.45 per game. T refused most of those it was offered, while the B seats kept trading with one another.
- For reference, B vs `scorer` on seeds 8,800,000+ was +0.217 ± 0.033. (c) at +0.083 is consistent with T costing about 0.07–0.13 wins per game.

**Speed.** Six copies, 60 games, seeds 8,700,000+, 10 threads:

| Bot | ms/decision | games/min |
|---|---|---|
| B | 3.14 | 184 |
| T (notes on) | 5.67 | 107 |

T's trades in that run, per game over all 6 seats: note 7.2/5.4, support 5.7/2.1, swap 1.8/1.6, tg 1.8/1.4; 16.6 proposed and 10.6 accepted. B's: swap 6.8/5.3, support 6.1/2.1; 13.1 proposed and 7.6 accepted.

Before the partner-side pruning and the no-deal memo, T ran at 51 games/min and 11.3 ms/decision. Without notes (d, e), T costs about 0.5 ms/decision more than B.

**Findings.**
- Trading by the network's shares with notes and a 0.002 margin is worse than the old rules (−0.07 ± 0.03 wins per game). It is no better than not trading at all (b).
  - The promissory-note trades are the main harm. The network has hardly ever seen notes change hands in self-play, so it misjudges them. Dropping them halves the loss (d).
  - The margin was too strict. Most commodity trades move a share by less than 0.002, so T sat out the commodity economy that the B seats share.
- With no notes and no margin (e), T trades mostly commodities for trade goods: about 6 per game, nearly all accepted. It is level with or slightly ahead of B: +0.057 ± 0.034 wins per game, +0.06 ± 0.05 VP. That is not yet significant.
- Next:
  - confirm (e) on more seeds, and try margins between 0 and 0.002;
  - check (e) against six-seat tables of T, where every seat answers by shares;
  - leave note trades off until self-play has produced games where notes change hands.
- The defaults (`tradeNotes=1`, `tradeMargin=0.002`) were left as built, because the binaries in use were not to be rebuilt. The best setting measured is `tradeNet=1,tradeNotes=0,tradeMargin=0`.

### Overnight settings experiment (2026-12-15 18:04 to 2026-12-16 06:33)

`learn/night.sh`: three `loop2.py` runs from gen-029 (netShare 0.427, scale 13.5) in equal time slots, one after another, then `learn/night_final.py`. All three kept the base window (`policy-g20`).
- **A, control:** loop2's settings, 1,200 games a generation (loop2's default; the second loop had used 2,000), window = base + last 4 generations.
- **B, more data:** 4,000 games a generation, window = base + last 8.
- **C, faster wins:** as A, with `--win-discount 0.85`: a game's result is pulled toward even by 0.85 for each round it ends past round 6 (see `data.py` `discounted_result`).

Gates (150 seeds, wins per game against the run's current best; "up" = at netShare 0.527):

| Gen | A | B | C |
|---|---|---|---|
| 1 | 0.00 (up +0.05) | −0.11 | −0.07 |
| 2 | −0.19 | −0.13 (up −0.01) | +0.01 |
| 3 | **+0.05 kept** | −0.15 | **+0.06 kept** |
| 4 | +0.01 (VP −0.04) | −0.09 | −0.10 |
| 5 | −0.09 | −0.19 (up −0.36) | −0.01 |
| 6 | −0.03 | | −0.09 |
| 7 | **+0.03 kept** | | −0.09 |
| 8 | −0.01 | | **+0.07 kept** |
| 9 | −0.04 | | −0.31 |
| 10 | 0.00 | | −0.12 |
| 11 | −0.13 | | |

netShare stayed at 0.427 in every run; 0.527 never passed.

Final matches on 400 fresh seeds (9,900,000+), 800 paired games each:

| Match | Win diff per game | VP per seat |
|---|---|---|
| A's best `nA-007` (scale 18.0) vs `gen-029` | −0.060 ± 0.033 | −0.01 ± 0.05 |
| C's best `nC-008` (scale 17.9) vs `gen-029` | +0.102 ± 0.033 | +0.24 ± 0.05 |
| `nA-007` vs `scorer` | +0.250 ± 0.030 | +0.40 ± 0.06 |
| `nC-008` vs `scorer` | +0.255 ± 0.032 | +0.44 ± 0.05 |
| `gen-029` vs `scorer` | +0.217 ± 0.032 | +0.37 ± 0.06 |

Confirmation on another 400 seeds (9,950,000+): `nC-008` vs `gen-029` +0.037 ± 0.033, VP +0.05 ± 0.05. Pooled over the 1,600 games: 856 wins to 744, **+0.070 ± 0.023**.

**Findings.**
- **A (control):** the plateau holds. The two kept networks passed their gates by noise; `nA-007` is no better than gen-029 on fresh seeds.
- **B (more data):** nothing passed, and the gates got worse as the window grew (gen 5: −0.19, −0.67 VP). Since nothing was kept, all of B's data came from gen-029's own play, so each generation trained longer on the same policy's games, from the same start. More steps at lr 1e-4 seem to pull the network away from gen-029 rather than past it. This is a guess, not tested. More games per generation is not, on its own, a lever.
- **C (faster wins):** the only run that moved, about +0.07 wins per game over gen-029 across 1,600 games (3σ). It does not, though, win sooner. Its wins against gen-029 end at a mean round of 7.2–7.3, with 18–20% won by round 6; gen-029's are 7.2–7.3 and 22–24%. The gain more likely comes from the discount shrinking the noisy late-game part of the target (long games are decided by many later moves) than from a faster style. Against `scorer` it does win faster: 29% of its wins by round 6, vs 20% for `scorer`.
- Next: keep `--win-discount 0.85` as the default for later loops. The gate is the bottleneck: at 150 seeds its ±0.05 noise is as big as the gains, so two of four "kept" networks were noise. A sequential gate (keep playing until the result is clear) is the next fix, before strategy cards through the network.

### Sequential gate (2026-12-16)

`learn/gate.py`, used by `loop2.py` and runnable on its own. It replaces the fixed 150-seed gate, which kept a network when it was ahead on VP per seat and not behind on wins.
- Paired games are played in batches of 50 seeds.
- After each batch, a sequential probability ratio test on the win difference per game (normal approximation, sample variance) weighs H0 "no better" against H1 "+0.05 better". α = 0.05 and β = 0.2.
- It decides at the first boundary, from 100 seeds on. At 800 seeds without a decision, it rejects.
- A network that passes is then tried at netShare + 0.1, and kept at that weight if it passes there too.

Simulated by resampling the per-seed results of the 800 seeds where `nC-008` played `gen-029`, shifted to each true difference:

| True win diff per game | Old gate kept | Sequential gate kept | Mean seeds |
|---|---|---|---|
| −0.05 | | 0.00 | 233 |
| 0.00 | 0.44 | 0.02 | 469 |
| +0.03 | | 0.20 | 617 |
| +0.05 | 0.81 | 0.49 | 613 |
| +0.07 | 0.90 | 0.78 | 520 |
| +0.10 | | 0.97 | 371 |

The old gate kept almost half of the networks that were no better, which explains the noise in the earlier loops' kept generations. The new gate costs about 5–7 minutes a generation instead of 2, on 10 threads.

Live checks on fresh seeds:
- `nC-008` vs `gen-029` was accepted at 400 seeds: +0.087 ± 0.033.
- `nA-007` vs `gen-029` was rejected at the 800-seed cap: +0.033 ± 0.023, VP +0.11 ± 0.04.

### Strategy cards through the network (2026-12-16)

`netCards=1` (scorer option, off by default): with a learned model, the bot applies each available strategy card's pick and takes the one whose resulting position `values` rates highest. That is the same blended value as every other move, sampled under `temperature` in self-play. Otherwise the card preferences decide, as before. `cargo run --release --example card_picks -- A B SEEDS FIRST` tallies the picks by card and pick position.

**As trained (nC-008).** Gate vs plain `nC-008`: rejected at 100 seeds, −0.13 ± 0.065 wins per game, −0.37 VP. The network's picks were far from the heuristic's (60 seeds):

| | Leadership | Imperial | Politics |
|---|---|---|---|
| Network, first pick of the round | 1 | 95 | 119 |
| Heuristic, first pick of the round | 186 | 163 | 0 |

This looks like a selection bias. Every pick in its training games was the heuristic's, so a card's value is mixed up with the positions the heuristic takes it in. For example, Leadership is the heuristic's pick when nothing better is on offer.

**One round of pick exploration (cards-001).**
- Self-play: 2,400 games of `nC-008` with `explorePicks=0.3` (a uniformly random card 30% of the time), seeds 4,500,000+.
- Training: from nC-008 on the policy-g20 base, nC-009 to nC-011 and the new games, with the 0.85 win discount. Scale 20.9.
- The picks moved: Politics as a first pick fell from about 1 in 3 to 1 in 13, and Imperial led. Leadership was still almost never picked.

| Match | Seeds | Win diff per game | VP per seat |
|---|---|---|---|
| cards-001, heuristic picks vs nC-008 | 550 (gate rejected) | 0.000 ± 0.027 | +0.02 ± 0.05 |
| cards-001, network picks vs cards-001, heuristic picks | 800 (cap) | +0.048 ± 0.023 | −0.06 ± 0.04 |
| cards-001, network picks vs nC-008 | 400 fixed | −0.050 ± 0.033 | −0.17 ± 0.06 |

**Findings.**
- Training on random-pick games did not hurt the network: cards-001 with heuristic picks equals nC-008.
- Its picks beat the heuristic's when the opponents are the same network picking by the heuristic, but lose to plain nC-008, by VP most clearly. So the gain does not carry over to the real opponent.
- One round of exploration is not enough to undo the bias. `netCards` stays off.
- Next, if pursued: several generations of self-play with `netCards=1,explorePicks=0.3`, so the network learns from its own picks and from random ones, gated against the heuristic-picking best.

### Search (2026-12-16)

Two ways of looking past the 1-ply choice, both in `engine/src/bots/scorer/search.rs`, both off by default. With them off the bot is unchanged: parity 69/69, scorer decisions 51,355 matched. `cargo run --release --example search_agree -- A B SEEDS FIRST` counts how often B's action-phase choice equals A's on A's positions.

**Tree search over turns (`search=<simulations>`, `searchC`, priors from `policy=<model>`).**
- A node is the start of some player's action-phase turn. Its edges are the 1-ply candidates, with policy-head priors.
- An edge is simulated on its first visit. The game is then advanced with the bot's simulated choices to the next player's turn, which becomes a new node.
- New nodes are valued for every seat, from the view of the player who moved, and each node's player maximises their own value (PUCT selection, max^n backup).
- The root plays the candidate with the best mean value. Taking the most-visited one meant, at these budgets, taking the policy's favourite.
- Against `nC-008` (100 seeds, `policy=polhead-020`):

| Setting | Win diff per game | VP per seat | ms per decision |
|---|---|---|---|
| `search=0` (root only) | −0.08 ± 0.06 | −0.16 ± 0.10 | 6.9 |
| `search=16,searchC=0.1` | −0.13 ± 0.07 | −0.39 ± 0.11 | 22.9 |
| `search=16,searchC=0.3` | −0.15 ± 0.06 | −0.58 ± 0.11 | 23.8 |
| `search=64,searchC=0.3` | −0.11 ± 0.06 | −0.59 ± 0.10 | 63.1 |

- It is worse the more it searches. Each root candidate is first valued right after the move, and searched ones are then averaged with values after other players' turns, which are lower for me. So the more a move is explored, the worse it looks.
- Even at the root alone, valuing after advancing differs from 1-ply in two ways:
  - Passing is valued after passing. The 1-ply choice values it as the current position, which still has my turn in it.
  - Other players' secondaries are resolved before valuing.

**Fixed-depth lookahead (`lookahead=<turns>`, `lookaheadTop` 4, `replyK` 2).**
- The top `lookaheadTop` candidates by 1-ply score are each played forward. My turn is resolved (secondaries, end of turn), then up to `turns` turns of the other players follow, within the round.
- Each of those players takes the best, by its own value, of the policy head's top `replyK` moves.
- A candidate's score is its 1-ply score plus the change in my value from my resolved turn to the end of the last turn. Only looked-ahead candidates are kept.
- With 0 turns this is exactly the 1-ply choice: 178/178 decisions agreed.
- A first version measured the change from the unresolved end of my move, and departed from 1-ply on strategic actions (29/44 agreed), so its results are left out.
- Against `nC-008`, 200 seeds from 9,310,000:

| Turns | Win diff per game | VP per seat | ms per decision |
|---|---|---|---|
| 1 | +0.045 ± 0.045 | −0.03 ± 0.07 | 10.5 |
| 2 | −0.065 ± 0.045 | −0.16 ± 0.07 | 15.2 |
| 5 | −0.075 ± 0.046 | −0.15 ± 0.08 | 26.4 |

- One opponent turn is level or slightly ahead; more turns are worse.
- The likely reason is noise. Each lookahead is one line of play with one roll of the dice, and the differences between candidates are a few hundredths of a VP. Each extra turn adds more variance than information.
- Sequential gate, 1 turn vs `nC-008` (seeds 9,320,000+): rejected at 150 seeds, −0.067 ± 0.051 wins per game, −0.11 ± 0.08 VP. Pooled with the sweep's 200 seeds, it is level: about −0.00 wins per game. One turn of lookahead is no gain as built.
- Next, if search is pursued: reduce the noise before adding depth.
  - Common random numbers: the same dice for every candidate's lookahead.
  - Several lookahead lines per candidate, averaged.
  - Eventually, training the network on the search's own results (AlphaZero), so that it rates the positions the search reaches.

**Where the lookahead's noise comes from** (`cargo run --release --example lookahead_noise -- BOT TURNS SEEDS FIRST`; nC-008 with `policy=polhead-020`, 220 positions, in VP).

Randomness: the top 4 candidates' lookahead change under 8 reshuffles of dice and decks each.

| | 1 turn | 2 turns |
|---|---|---|
| Spread across reshuffles of one candidate (SD) | 0.022 | 0.041 |
| Spread between candidates' mean changes (SD) | 0.027 | 0.047 |
| Gap between the best two candidates (median) | 0.065 | 0.067 |
| One reshuffle picks a different move than the 8-mean | 6% | 11% |

Randomness moves few choices (combat is rare, and the 1-ply choice already averages 4 combat samples).

The opponent model, against 233 moves the bot actually made:

| The bot's move | Policy's top-2 model picked it |
|---|---|
| Pass | 54/54 |
| Strategic | 48/61 |
| Tactical | 49/118 |
| All | 65% |

The bot's move was in the policy's top 2 68% of the time, and was its top move 47%. polhead-020 was trained on gen-020 games.

**Full 1-ply opponents (`replyK=0`).** Each player in the lookahead makes the bot's own 1-ply choice: every candidate simulated and valued, the best taken. Against `nC-008`, the same 200 seeds as above:

| Turns | Win diff per game | VP per seat | ms per decision |
|---|---|---|---|
| 1 | −0.015 ± 0.043 | −0.07 ± 0.07 | 16.5 |
| 2 | −0.025 ± 0.045 | −0.07 ± 0.07 | 24.4 |

The exact opponent model removes the harm of the second turn (VP −0.16 → −0.07), but gains nothing.

**Why search is not paying here.**
- The network is trained with TD targets on this bot's own games. So its value of a position already predicts, on average, its value after the other players' next turns played the same way.
- Looking ahead over opponents' turns only re-derives that, except where the network is inconsistent with itself.
- Search helps over a value network at the searcher's own later decisions, where it can find moves better than the current play. In a 6-player game, my next decision is five turns away.
- So deeper play-time search is parked.
- Strength has come from the network (the TD loop, discounting late wins), and more is likely to come from there: its size and encoding, more varied self-play, targets, or search used in training.
- Search within my own turn (production, secondaries), where decisions follow each other and are made by simpler rules than the action choice, is still untried.

### A bigger network (2026-12-16 to 17)

The sizes are now settings: `train.py --width --rounds --h1 --h2`, kept in the model's sidecar, read by Rust from `meta["dims"]`. `--val-keep` sets the share of validation positions sampled.

| Size (width, rounds, trunk) | Parameters | µs per position, network / with encoding |
|---|---|---|
| 64, 3, 256→128 (nC-008) | 0.40M | 85 / 355 |
| 96, 4, 512→256 | | 185 / 455 |
| 128, 4, 512→256 (`big-001`) | 1.43M | 271–283 / 553 |
| 128, 6, 768→256 | | 405 / 675 |

**big-001.**
- Trained from scratch on all 59 data folders except `warm-sparse`: 117M positions (105M train), 2 epochs, lr 1e-3 cosine, dropout 0.1, wd 0.05, `--win-discount 0.85`, `--val-keep 0.015`. 8,400 positions a second on MPS, 7 hours.
- The checkpoint kept, lowest validation loss, was early in epoch 2: error vs result 0.107, VP MAE 1.45, winner 49.3%. That is on a broader validation mix than earlier networks', so not directly comparable.
- Rust matches PyTorch (max diff 8.3e-7 value, 2.2e-6 policy). learnedScale 27.6.
- `learn/after_big.sh` gated it against `nC-008` (netShare 0.427, scale 17.9), seeds 9,400,000+: **rejected at 100 seeds, −0.140 ± 0.062 wins per game, VP −0.32 ± 0.10.**

**Self-play from big-001** (`loop2.py --best big-001 --prefix big --share 0.427 --win-discount 0.85 --dropout 0.1 --base nC-009 nC-010 nC-011 --track-bot <nC-008>`, 21:21 to 07:15). New options: `--dropout`, and `--track-bot`, which kept networks are tracked against (default `scorer`).
- 19 generations (big-002 to big-020), 26–43 minutes each: self-play 1,200 games in about 11 minutes, training 7–12 minutes, the sequential gate the rest.
- Kept: `big-005` only, +0.108 ± 0.038 over big-001 (250 seeds). At netShare 0.527 it was rejected at the cap (+0.019).
- `big-005` vs `nC-008`, 150 seeds: **−0.153 ± 0.052 wins per game, VP −0.36.**
- Of the other 18, four ran to the 800-seed cap slightly ahead (+0.015 to +0.040); the rest were rejected between −0.11 and +0.004.

**Findings.**
- The bigger network is no stronger, even after a night of its own self-play. Self-play improved it once, then plateaued 0.15 wins per game below `nC-008`.
- Capacity is not what limits the network now. `nC-008`'s strength comes from 37 generations of training on its own play and gating (17 of them kept), which a fresh network does not catch up on in one night.
- The size settings stay; the default remains 64, 3, 256→128.
- Next: the overnight loop from `nC-008` with the sequential gate and the late-win discount, which has not been run yet; then better inputs (threat and reach features).

**Self-play from bigd-001** (2026-12-17, 17:12 to 19:02; `loop2.py --best bigd-001 --start-gen 30 --prefix bigd --share 0.427 --win-discount 0.85 --dropout 0.1 --base nC-009 nC-010 nC-011 --track-bot <nC-008> --cands 0.5`). `bigd-001` is the big network distilled from `nC-008`: `train.py --teacher nC-008 --teacher-weight 0.7`, from `big-005`, on `nC-005`..`nC-011`, `cards-001` and `big-002`..`big-020` (34.1M positions), 2 epochs, lr 3e-4, dropout 0.1, wd 0.05; best checkpoint at epoch 1 batch 10,000, learnedScale 19.0. Against `nC-008` (seeds 9,450,000+) it was level: rejected at 700 seeds, +0.006 ± 0.025 wins per game, VP +0.09 ± 0.04. Generations take 25–28 minutes, and each also records 1.28M candidate rows (`--cands`, new in `loop2.py`).

| Generation | learnedScale | Gate against bigd-001 |
|---|---|---|
| bigd-030 | 22.8 | rejected at 450 seeds, −0.016 ± 0.031, VP −0.14 |
| bigd-031 | 25.6 | rejected at 150 seeds, −0.047 ± 0.048, VP −0.11 |
| bigd-032 | 30.1 | rejected at 100 seeds, −0.140 ± 0.067, VP −0.23 |
| bigd-033 | 20.4 | rejected at 100 seeds, −0.180 ± 0.067, VP −0.38 |

Stopped after four; generation 34's self-play was cut off. Each generation trains from `bigd-001` on a window that grows by its own games, and each is worse than the last. As in the first big loop, TD training on self-play pulls the big network away from where distillation put it, and its learnedScale swings (20–30). Self-play from a distilled big network does not improve it with these settings. Anchoring each generation to `nC-008` with `--teacher` would be the next thing to try.

**With a teacher.** Generation 35 trained the same way, from `bigd-001` on nC-009–011 and bigd-030–033 plus its own games, with `--teacher nC-008 --teacher-weight 0.5`. Its learnedScale was 21.4, and it took 56 minutes. Against `bigd-001` it was accepted at the 800-seed cap: win +0.055 ± 0.023, VP +0.03 ± 0.04. At netShare 0.527 it was rejected at the cap (+0.020 ± 0.023). Its 150-seed tracking match against `nC-008` went the other way: win −0.12 ± 0.054, VP −0.10 ± 0.09. Since `bigd-001` and `nC-008` are level, these two results disagree, and neither is conclusive. A full gate of `bigd-035` against `nC-008` (seeds 9,560,000+) settled it: rejected at the 800-seed cap, win +0.035 ± 0.022, VP +0.07 ± 0.04. That is the best result any network has had against `nC-008`, but it is not proven better. We adopt `bigd-035` as the best network anyway: it is at least level, and the bigger network with a teacher-anchored self-play loop is the more promising line. The anchor did stop the decline: this is the first generation from `bigd-001` that did not lose to it. Generation 36's self-play (`data/bigd-036`, complete) was not trained.


### Move score head (2026-12-17)

The bot blends the value network with the hand-written `evaluate` (netShare 0.427). The move-score head learns that blend's ranking of a decision's candidates, so the bot can choose its actions by the network alone. Self-play can then improve the choice past `evaluate`'s opinions.

**Data.** `selfplay --cands 0.5` with `nC-008`, 2,000 games, seeds 4,600,000+ (`learn/data/cands-nC008`, 15 minutes): 2.04M end positions. 128,228 decisions lie wholly in one shard; 1,941 from held-out games are used for validation. A decision has about 10 candidates. The blend's top two are usually close: the median gap is 0.056 VP, and 90% of gaps are under 0.31.

**Head and training.** `train_move.py` adds an MLP `[128 → 64 → 1]` on the trunk's output (ARCH.md, "Move score head"). It is trained on each decision's candidates, a candidate's score being the mean of the head over its ends:
- MSE between the head's and the recorded `cand_score`s, each centred on the decision's mean (only differences matter);
- plus 0.05 × the cross-entropy against softmax(`cand_score` / 0.1 VP).
With `--trunk-lr` the whole network trains, and the value and vp heads are held to the starting network's outputs on the same positions.

Validation on held-out decisions. Regret is the VP of the blend's best minus that of the pick, by the recorded scores.

| Picks by | Agrees with the blend | Regret (VP per decision) |
|---|---|---|
| `evaluate` alone | 70.5% | 0.050 |
| value head alone (netShare 1) | 69.5% | 0.024 |
| `mv-001`: head only, network frozen (4 epochs, 4 minutes) | 74.8% | 0.0138 |
| `mv-002`: whole network, trunk lr 1e-4 (6 epochs, 20 minutes) | 93.8% | 0.0009 |

`mv-002`'s value head stays within 0.014 RMS of `nC-008`'s shares. Rust matches PyTorch: move score max diff 3.8e-6.

**In play.** `moveHead=1` makes the action choice value each candidate end by the head alone, times `weights.vp`, plus the win/loss bonus. Other decisions (prompts, votes, cards, trades) still use the blend. Gated against `nC-008` (netShare 0.427, scale 17.9), with the same netShare and scale for those other decisions:
- `mv-001`, seeds 9,500,000+: rejected at 450 seeds, **−0.004 ± 0.030 wins per game**, VP −0.10 ± 0.05.
- `mv-002`, seeds 9,510,000+: rejected at the 800-seed cap, **+0.029 ± 0.023 wins per game**, VP +0.05 ± 0.04.

**Findings.**
- The network alone now chooses actions as well as the blend; `evaluate` is no longer needed at that choice.
- Even the frozen-trunk head, with three times the regret, plays level. The blend's small differences barely matter to results.
- Open: what the head should learn from once it plays. It copies the blend, so in self-play it needs a target of its own. Candidates for the other decisions could be recorded too, to remove the blend there.

**TD target.** `train_move.py --td-weight w` (with `--td-scale`, 17.9 VP per unit of share, and the usual `--lam`, `--value-temp`, `--win-discount`, `--win-round`) mixes a target from the network and the game into the blend's: each candidate's target is `(1 − w) × cand_score + w × td_scale × q`.
- For a candidate not played, `q` is the playing network's share for it (`value_now[0]`, mean over its ends).
- For the candidate played, `q` is the decision's TD(λ) return from the rest of the game.

No new recording is needed. Candidate and value shards of one run share `game` (the seed), `seat`, `ply` and `round`. `cand_data.py` `td_returns` takes the return from the run's value shards by `data.py`'s rule: the seat's first sampled position in a later round, `(1 − λ) V + λ G` there, or the seat's discounted result if there is none. On `cands-nC008` every decision gets one. For the candidates played, the return correlates 0.78 with the network's value and is 0.009 share below it on average, with a standard deviation of 0.14 share (about 2.5 VP at scale 17.9). Under a TD target the checkpoint kept is the lowest validation loss, not the closest to the blend.

`mv-003`: as `mv-002` (6 epochs, trunk lr 1e-4, from `nC-008`) with `--td-weight 0.5`. Best by validation loss at epoch 5. Agreement with the blend 74%, regret 0.020 VP: between the frozen-trunk head and the value head alone. Value head drift 0.0011 MSE (`mv-002` 0.0002). Rust matches PyTorch (move score 3.3e-6).
- Gated against `mv-002`, both `moveHead=1`, seeds 9,520,000+: **rejected at 100 seeds, −0.140 ± 0.065 wins per game, VP −0.43 ± 0.10.**
- Likely why: half the target is the network's own value of each candidate, which alone is the weaker netShare-1 ranking (regret 0.024). The TD return corrects only the played candidate, and is too noisy (about 2.5 VP standard deviation) to pull the ranking back over 128,000 decisions.

`mv-004`: the advantage variant (`--td-mode advantage --td-weight 1.0`). Every candidate's target stays the blend's score; the played one's gets `td_scale × (return − value)` added; the listwise term stays on the blend. Otherwise as `mv-003`.
- Validation loss fell only from 0.71 to 0.64 and was lowest at epoch 3 batch 600, then rose: the return's noise is most of the target's variance, and the head starts to fit it. At the kept checkpoint, agreement with the blend was 77%, regret 0.017 VP. Value head drift 0.0029 MSE. Rust matches PyTorch (1.4e-6).
- Gated against `mv-002`, seeds 9,530,000+: **rejected at 300 seeds, −0.020 ± 0.037 wins per game, VP −0.18 ± 0.06.**

**Findings, TD target.**
- Neither variant beats copying the blend. Adding the game's returns to one run's candidates mostly adds noise, and makes the head a less exact copy of the blend (regret 0.017–0.020 against `mv-002`'s 0.0009), which costs VP.
- One run gives 128,000 decisions, each return with a standard deviation of about 2.5 VP, against score gaps of about 0.05 VP. That is too few to learn corrections that small.
- `mv-002` stays the move-head network. The TD target may still pay in a self-play loop, where returns accumulate over many generations, or at a small weight (0.1–0.2) as a regulariser. Neither has been tried.

**Rescoring.** `train_move.py --rescore-share s --rescore-scale k [--rescore-vp 19]` recomputes the blend with the `--init` network instead of the recording one: each end's score becomes `s × k × value[0] + (1 − s) × evaluate / vp`. So a network that did not play the recorded games, such as a new generation of a loop, can get its own move head from them. Checked: rescoring `cands-nC008` with `nC-008` itself reproduces the recorded scores to 6.6e-6 VP. `loop2.py --cands P` records candidates in every generation's self-play.

**More data for the TD target.** The bigd loop's four generations (below, "A bigger network") recorded 5.1M more candidate rows from `bigd-001`'s games. Rescored with `nC-008` (`--rescore-share 0.427 --rescore-scale 17.90`) and added to `cands-nC008`, that is 439,249 decisions, 3.4 times as many; 6,544 are held out. Every decision gets a TD return.
- `mv-005`: the advantage target (`--td-mode advantage --td-weight 1.0`), 3 epochs, otherwise as `mv-004` (30 minutes). Validation loss fell only from 0.72 to 0.56. Agreement with the blend stayed 76–79% and regret 0.017–0.023 VP all through: no better than `mv-004` on a third of the data. Rust matches PyTorch (1.9e-6).
- Gated against `mv-002`, seeds 9,540,000+: **rejected at 150 seeds, −0.060 ± 0.051 wins per game, VP −0.12 ± 0.09.**
- More data does not make the advantage learnable at full weight: the return's noise is still most of the target.
- `mv-006`: the same at `--td-weight 0.2`. A close copy of the blend again: agreement 92%, regret 0.0019 VP (`mv-002` 0.0009), value head drift 0.0004 MSE. Rust matches PyTorch (3.8e-6).
- Gated against `mv-002`, seeds 9,550,000+: **rejected at 150 seeds, −0.073 ± 0.052 wins per game, VP +0.02 ± 0.09.** Not better; on VP level.

**Findings, TD target (all runs).** At weights 1, 0.5 and 0.2, and with 3.4 times the data, the game's returns did not improve on copying the blend: the bigger the weight, the blurrier the copy and the weaker the play. Returns from one decision are too noisy (about 2.5 VP) for corrections of a few hundredths of a VP. If the head is to learn beyond the blend, the signal will have to come from something less noisy than single-game returns, such as the value network trained by the loop and rescored in (`--rescore-*`).

### The network alone (2026-12-17 to 18)

**Goal.** Make the network the only thing the bot consults: no weighting with `evaluate`, and the network also picking strategy cards and trading. A change is kept if it matches the current best (a gate that ends at the seed cap ahead on wins and VP counts), on the view that more training will then take it past.

**`netOnly=1`** (scorer option, Rust only). With a learned model that has a move-score head, every valuation uses that head in place of the blend: the action choice, prompts, production, card picks under `netCards`, and `value` itself. `evaluate` is then called only for eliminated seats. Trading under `tradeNet` already used only the network's result shares. Off by default; the defaults are unchanged.

`mv-002` with `netOnly=1` against `nC-008` (the blend), 300 seeds from 9,581,000, 600 games: **+0.033 ± 0.036 wins per game, VP −0.01 ± 0.06.** Level. The head was trained only on the action choice's candidate ends, yet it serves the other decisions as well as the blend does.

**`mvb-001`**, a move head on `bigd-035`: `train_move.py --init bigd-035 --data data/cands-nC008 data/bigd-030..033 --epochs 2 --trunk-lr 1e-4 --rescore-share 0.427 --rescore-scale 21.4` (439,249 decisions rescored by `bigd-035`, 45 minutes). Validation: agreement with the blend 93.4%, regret 0.0013 VP (value head only: 72.7%, 0.020). Rust matches PyTorch.

`bigd-036`, trained from `bigd-035` on its own window with the `nC-008` teacher, against `bigd-035` (seeds 9,570,000+): rejected at 700 seeds, +0.004 ± 0.024 wins per game, VP −0.05 ± 0.04. Level, not ahead.

`mvb-001` with `netOnly=1` against `bigd-035` (the blend), seeds 9,590,000+: the sequential gate rejected it at 250 seeds (−0.044 ± 0.042). Continued to 600 seeds, 1,200 games: **−0.038 ± 0.027 wins per game, VP −0.06 ± 0.04.** Slightly behind, about 1.4 standard errors, so not adopted. The same recipe on `nC-008` was level. Note that the sequential gate tests for "+0.05 better", so it stops early on networks that are only level; a match against the blend needs a fixed run.

**Anchoring the head to every kind of position.** The move head is trained only on the action choice's candidate ends, yet `netOnly` also uses it for prompts, production and card picks. Measured on ordinary self-play positions (value shards), `mvb-002`'s head differed from the blend with a standard deviation of 1.08 VP, after removing a constant offset of 12.6 VP. On candidate ends its regret is 0.0009 VP. `train_move.py --anchor DIRS --anchor-weight w` adds a loss on value-shard positions: the head against the blend of the frozen starting network (`s·k·v[0] + (1−s)·evaluate/vp`), with the batch's mean difference removed, since the head's level is free (a first try that fitted the level too dropped agreement to 80%). `--head-from M` starts the head from another model's head on `--init`'s trunk. `data.Window(..., evaluate=True)` carries `evaluate` into batches.

| Model | Start | Data (candidates; anchor) | Agree | Regret (VP) | Anchor error (SD, VP) |
|---|---|---|---|---|---|
| `mvb-002` | `bigd-035`, 3 epochs | cands-nC008, bigd-031–033, bnet-001 | 94.7% | 0.0009 | 1.08 |
| `mvb-003` | `mvb-002`, 1 epoch, anchor 0.5 | bigd-033, bnet-001; bigd-035, bnet-001 | 92.5% | 0.0013 | 0.13 |
| `mvb-004` | `mvb-002`, 1 epoch, anchor 0.5 | cands-nC008, bigd-031–033, bnet-001; bigd-035, bigd-036, bnet-001 | 96.1% | 0.0004 | 0.07 |

With `netOnly=1` against `bigd-035`, the same 600 seeds from 9,600,000 (1,200 games each):

| Bot | Win diff per game | VP per seat |
|---|---|---|
| `mvb-002` | −0.018 ± 0.025 | −0.03 ± 0.04 |
| `mvb-003` (anchored) | **+0.022 ± 0.026** | **+0.07 ± 0.04** |

Anchoring is worth about +0.04 wins per game and +0.10 VP on the same seeds. With it, the network alone ties ahead of the blend. On 600 fresh seeds from 9,650,000, `mvb-003` with `netOnly=1` was +0.027 ± 0.026 wins per game, VP +0.01 ± 0.04; **pooled over 1,200 seeds, +0.024 ± 0.018 wins per game, VP +0.04 ± 0.03.**

**Cards and trading through the network: a loop** (`loop2.py --prefix bnet --best bigd-035 --keep-ties --cands 0.5 --extra netCards=1,tradeNet=1,tradeNotes=0,tradeMargin=0 --selfplay-extra explorePicks=0.3 --teacher nC-008`, base nC-009–011, cards-001, bigd-033, bigd-035, bigd-036). Self-play plays the network's card picks (30% random) and trades; each new network is gated with those options against `bigd-035` as it plays now (card preferences, rule trades). New `loop2.py` options: `--extra`, `--best-extra`, `--selfplay-extra`.

| Gen | Scale | Gate vs best (wins, VP) | Kept |
|---|---|---|---|
| 1 | 21.1 | +0.021 ± 0.023, −0.00 ± 0.04 (800, cap) | no (VP not ahead) |
| 2 | 23.8 | **+0.091 ± 0.034, +0.13 ± 0.06 (350, accepted)**; at netShare 0.527: **+0.128 ± 0.040, +0.12 ± 0.07 (250, accepted)** | yes, netShare 0.527; vs `nC-008` (150 seeds): −0.007 ± 0.052, VP −0.04 ± 0.08 |
| 3 | 19.5 | −0.070 ± 0.048, −0.07 ± 0.07 (200, rejected) | no |
| 4 | 28.4 | −0.110 ± 0.062, −0.14 ± 0.10 (100, rejected) | no |
| 5 | 24.0 | −0.055 ± 0.045, −0.19 ± 0.07 (200, rejected) | no |

In gen 1's gate, per game, the network seats accepted 5.2 trade-goods deals, 1.2 swaps and 1.2 support swaps; the rule seats 1.9 swaps and 1.3 support swaps. Mean VP per seat was equal (6.88).

**The network alone on top of `bnet-002`.** `mvbn-001`: `bnet-002`'s trunk with `mvb-004`'s head (`--head-from`), 1 epoch on bigd-032–033 and bnet-001–002 candidates, anchored on bnet-001–002, rescored at netShare 0.527, scale 23.8: agreement 91.5%, regret 0.0017 VP, anchor error 0.17 VP. `mvbn-002`: one more epoch from `mvbn-001` on cands-nC008, bigd-031–033 and bnet-001–002, anchored on bigd-036 and bnet-001–002: agreement 96.3%, regret 0.0004 VP, anchor error 0.066 VP. Both match PyTorch in Rust.

Against `bnet-002` at 0.527 with network cards and trades (both sides `netCards=1,tradeNet=1,tradeNotes=0,tradeMargin=0`), the same 600 seeds from 9,610,000:

| Bot | Win diff per game | VP per seat |
|---|---|---|
| `mvbn-001`, `netOnly=1` | −0.007 ± 0.027 | −0.05 ± 0.04 |
| `mvbn-002`, `netOnly=1` | +0.000 ± 0.027 | −0.12 ± 0.04 |
| `mvbn-002`, `moveHead=1` (cards and prompts by the blend) | −0.017 ± 0.027 | −0.10 ± 0.04 |

The deficit is in the action choice itself, not in the card picks or prompts that `netOnly` adds.

`mvbn-002` with `netOnly=1` on 600 fresh seeds from 9,620,000: −0.005 ± 0.027 wins per game, VP −0.06 ± 0.04. **Pooled over 1,200 seeds (2,400 games): −0.003 ± 0.019 wins per game, VP −0.09 ± 0.03.** The network-only bot wins as often as the blend it copies, but finishes about 0.09 VP lower per seat.

**One turn of lookahead on `bnet-002`** (`lookahead=1,lookaheadTop=4,replyK=0`, both sides with network cards and trades), 300 seeds from 9,630,000: −0.067 ± 0.036 wins per game, VP −0.10 ± 0.06, at 22.3 ms per decision against 5.7. As with `nC-008`, looking ahead over the other players' turns does not help.

**`bnet-002` against `nC-008`.** `bnet-002` at netShare 0.527, scale 23.8, with network cards and trades, against `nC-008` as it has played since 2026-12-16 (0.427, 17.9, card preferences, rule trades), 600 seeds from 9,640,000: **+0.082 ± 0.027 wins per game, VP +0.10 ± 0.04.** The first network clearly stronger than `nC-008`, by about 3 standard errors. The loop's 150-seed tracking match (−0.007 ± 0.052) was noise.

**`mvbn-003`**: a head trained from scratch on `bnet-002` (`--init bnet-002`, 2 epochs, trunk lr 1e-4) on the loop's own candidates only (bnet-001–006, 450k decisions), anchored throughout on bnet-002–004 (weight 0.5), rescored at 0.527 / 23.8. Validation on those games' decisions: agreement 94.5%, regret 0.0011 VP, anchor error 0.11 VP. With `netOnly=1` and network cards and trades, against `bnet-002`:

| Seeds | Win diff per game | VP per seat |
|---|---|---|
| 600 from 9,620,000 (`mvbn-002` there: −0.005, −0.06) | +0.048 ± 0.027 | +0.04 ± 0.04 |
| 600 from 9,660,000 | −0.025 ± 0.027 | −0.01 ± 0.04 |
| **Pooled, 1,200** | **+0.012 ± 0.019** | **+0.01 ± 0.03** |

The network-only bot on the best network ties ahead of the blend. What made the difference from `mvbn-002` is not settled by one comparison, but `mvbn-003` trained its head on `bnet-002`'s own trunk from the start, on the current bot's games, with the anchor in every epoch.

**The network alone against `nC-008`.** `mvbn-002` with `netOnly=1` and network cards and trades, on the same 600 seeds as `bnet-002` above: +0.042 ± 0.028 wins per game, VP −0.03 ± 0.05. It wins more often than `nC-008`, by about half of `bnet-002`'s margin (+0.082).

**Findings, the network alone.**
- Strategy cards and trading through the network now pay. After one generation of self-play with network picks (30% random) and trades, `bnet-002` beat `bigd-035` playing the old way (+0.091 wins per game), and was then kept at netShare 0.527: the first rise above 0.427 in any loop. On fresh seeds it beats `nC-008` by +0.082 ± 0.027. `netCards=1,tradeNet=1,tradeNotes=0,tradeMargin=0` should be part of the best bot from now on. Later generations (3–5) did not pass.
- The network can stand alone. A move head distilled from the blend, and anchored on ordinary positions, replaces the blend in every decision (`netOnly=1`) at equal wins: tied ahead of `bigd-035` over 1,200 seeds (+0.024 ± 0.018, VP +0.04 ± 0.03), and, with a head trained on `bnet-002`'s own games (`mvbn-003`), tied ahead of `bnet-002` over 1,200 seeds (+0.012 ± 0.019, VP +0.01 ± 0.03). An earlier head on `bnet-002` (`mvbn-002`, a transplant from `bigd-035`'s) was level on wins but 0.09 VP behind, in the action choice, not the card picks or prompts. Anchoring the head on all kinds of positions mattered: without it the head was off by about 1 VP on positions outside the action choice.
- With `netOnly`, `evaluate` is no longer consulted in play, so the next step is to train the head past the blend rather than copy it: self-play with the network-only bot, and a target that moves from the blend toward the game's returns as data accumulates (the TD target alone was too noisy at one decision per game, "Move score head").
- One turn of lookahead hurt again (−0.067). Looking ahead over the other players' turns is not where search will pay; a learned policy for proposing moves before simulation, and search within my own turn, are still untried with these networks.

### The network-only loop (2026-12-18)

`learn/netloop.py`: expert iteration with the network alone. Each round: self-play with the best network-only bot (1,200 games, `explorePicks=0.3`, candidates recorded at 0.5); a new value network by TD over the base data plus the last 4 rounds, from the best's value network, distilled from `nC-008` at 0.5; a new move head on it (`train_move.py --head-from` the best head, 1 epoch, trunk lr 1e-4, the new network's blend rescored at 0.527 as the target, anchored on the last 3 rounds); a sequential gate of the new head against the best, both with `netOnly=1` and network cards and trades. Started from `mvbn-003` on `bnet-002`, with bnet-001–006 as the earlier rounds.

| Round | Value net vmse_result | Head agree / regret (VP) | Gate against `mvbn-003` |
|---|---|---|---|
| nl-001 | 0.1085 | 92.0% / 0.0024 | rejected at 300, −0.020 ± 0.038, VP −0.04 |
| nl-002 | 0.1076 | 93.0% / 0.0017 | rejected at 550, −0.011 ± 0.029, VP −0.02 |

Both level. The value network improves (0.1085 → 0.1076, `bnet-002`'s line was 0.1085 to 0.1105), but a head that copies a blend half of which is `evaluate` does not turn that into better play.

### Search within the turn (2026-12-18)

The 1-ply choice values a tactical action by playing it out with fixed rules: `movement_for`'s fleet (just enough to win the combat or carry the landings, one escort otherwise), `landing_for`, and production by `estimate_best`'s resource-worth heuristic (real play produces by the network). None of those choices is searched.

`turnSearch=<K>` (`engine/src/bots/scorer/turn.rs`, off by default; parity 69/69 and decisions unchanged): the top K tactical candidates by 1-ply score are played out again with the fleet searched. Each of `movement_for`'s fleet, every ship that can reach (`movement_all`), and no ships is played to the end of the action over the same combat samples, production chosen by the network as in real play, and the fleet with the best mean value gives the candidate its score. In real play the movement step makes the same search, so the bot plays the fleet it valued. `turnFleets=<n>` tries only the first n fleets; `TURN_STATS=1` prints what the search picks.

`mvbn-003`, `netOnly=1`, network cards and trades, against itself without the search:

| Setting | Seeds | Win diff per game | VP per seat | ms per decision |
|---|---|---|---|---|
| `turnSearch=3` | 600 from 9,700,000 | +0.010 ± 0.027 | +0.06 ± 0.04 | 11.8 vs 6.7 |
| `turnSearch=20` (every tactical candidate) | 600 from 9,700,000 | +0.058 ± 0.027 | +0.15 ± 0.04 | 14.5 vs 5.3 |
| `turnSearch=20` | 600 from 9,720,000 | +0.132 ± 0.026 | +0.25 ± 0.04 | 20.3 vs 7.4 |
| **`turnSearch=20`, pooled** | **1,200** | **+0.095 ± 0.019** | **+0.20 ± 0.03** | 17.4 vs 6.4 |
| `turnSearch=20,turnFleets=1` (production only) | 600 from 9,700,000 | +0.008 ± 0.026 | −0.02 ± 0.04 | 14.7 vs 7.8 |

The first search past one ply that pays, by 5 standard errors. The gain is in the fleet: with the rule's fleet only, playing every candidate out with the network's production gains nothing.

A fourth fleet, every ship from the nearest system only (`turnFleets=4`), against the three, both `turnSearch=20`, 600 seeds from 9,740,000: −0.013 ± 0.021 wins per game, VP −0.01 ± 0.03. No gain; three stays the default.

Wider target lists under the search (`targets=12,attacks=5` against the default 8 and 3, both `turnSearch=20`), 600 seeds from 9,750,000: −0.004 ± 0.024 wins per game, VP −0.00 ± 0.03, at 23.4 against 20.6 ms per decision. The default targets already hold the moves worth searching.

**Skipping one-fleet candidates** (`turnSingle=0`): a tactical candidate with only one fleet to try keeps its 1-ply score instead of being played out again with the network's production. Against `turnSingle=1`, both `turnSearch=20`, 600 seeds from 9,760,000: +0.025 ± 0.025 wins per game, VP +0.11 ± 0.04, at 18.9 against 20.6 ms per decision. Likely because re-scoring only ever raises a candidate's score, so re-scoring the one-fleet ones lifted tactical actions over passing and strategic actions for nothing. On 600 fresh seeds from 9,770,000: +0.043 ± 0.026, VP +0.07 ± 0.04. **Pooled over 1,200 seeds: +0.034 ± 0.018 wins per game, VP +0.09 ± 0.03**, at 20.9 against 22.7 ms per decision. `turnSingle=0` is now the default; the loop's rounds 4 and 5 and the results above it were played with `turnSingle=1`.

**More combat samples for the searched fleets** (`turnSamples=8` against the default 4, both `turnSearch=20`), 600 seeds from 9,830,000: +0.008 ± 0.025 wins per game, VP +0.03 ± 0.04, at 20.0 against 15.9 ms per decision. The dice are not what limits the fleet choice; 4 stays.

**My next action too** (`followUp=1`: add the gain of my best next tactical action from each candidate's end, the others' turns skipped), on top of `turnSearch=20`, 600 seeds from 9,820,000: −0.020 ± 0.027 wins per game, VP −0.05 ± 0.04, at 25.5 against 15.7 ms per decision. Searching within the action pays; looking past it, even at my own next one, does not.

What the search does (`turnSearch=3`, 20 seeds): 17% of searched movement steps pick a fleet other than the rule's (most often no ships: activating to produce in place), 7.5% of action choices change, and a re-scored candidate's score rises by 0.017 VP on average (never falls, since the rule's fleet is among those tried).

Why this search works where looking ahead over other players' turns did not: the fleet is my own choice, made with full information about the position, and the alternatives are valued on the same dice. The network's value of a position already averages over what the others will do; it cannot average over what I will do in this action, since that is what the bot is choosing.

**Against the best blend.** `mvbn-003` with `netOnly=1,turnSearch=20` and network cards and trades, against `bnet-002` blended at 0.527 with network cards and trades, 600 seeds from 9,730,000: **+0.082 ± 0.028 wins per game, VP +0.19 ± 0.04** (24.6 against 9.3 ms per decision, with the loop running alongside). That comparison gives the search to one side only. **With the search on both sides** (`bnet-002` blended at 0.527 with `turnSearch=20` as well), 600 seeds from 9,840,000: −0.053 ± 0.027 wins per game, VP −0.02 ± 0.04 for the network alone. The gain over the blend was the search's; given the same search, the blend wins slightly more often at level VP, as the 0.627 head (`mvs-001`) suggested: `evaluate` still adds something the network lacks. On 600 fresh seeds from 9,850,000: −0.003 ± 0.027, VP −0.05 ± 0.04. **Pooled over 1,200 seeds: −0.028 ± 0.019 wins per game, VP −0.04 ± 0.03.** Under the same search the network alone is level with the blend or slightly behind; the strongest bots are the two with the search, within noise of each other.

From round 4 on, the network-only loop plays its self-play and both sides of its gates with `turnSearch=20`, so the network learns from games played with the search. Round 4 (nl-004; value net vmse_result 0.1090 on a validation set that now includes search games, head agree 91.4%, regret 0.0021) ran to the cap against `mvbn-003`: +0.007 ± 0.024 wins per game, VP −0.01 ± 0.04, not kept. Self-play with the search took 59 minutes against 14 without (with other matches alongside), so a round now takes about 3 hours.

Four rounds of heads level with `mvbn-003` point at the target: each copies a blend that is 47% `evaluate`. `mvs-001` tests moving it toward the network: `mvbn-003`'s recipe on `bnet-002` (head from `mvbn-003`, 1 epoch, bnet-001–006 candidates, anchored on bnet-002–004), but rescored at netShare 0.627. Agree 92.7%, regret 0.0018 VP. Gated against `mvbn-003`, both `netOnly=1,turnSearch=20` with network cards and trades, from 9,780,000: rejected at 400 seeds, −0.020 ± 0.032 wins per game, **VP −0.15 ± 0.06**. Moving the target toward the network costs VP: `evaluate`'s half of the blend still ranks moves in ways the value network does not. The head cannot simply follow a higher netShare yet; the network has to improve first, or the head has to learn from something other than the blend (the search's own choices).

Round 5 (nl-005; vmse_result 0.1097, head agree 92.2%, regret 0.0022): rejected at 100 seeds, −0.180 ± 0.064 wins per game, VP −0.15 ± 0.10. A recheck on 300 fresh seeds from 9,800,000 (both `turnSearch=20` with `turnSingle=0`): +0.040 ± 0.036, VP +0.05 ± 0.07. The gate's early stop caught an extreme run; nl-005 is level like the rest. The loop was stopped after round 5 (16:42).

**Are the loop's heads under-trained?** The loop trains each head for 1 epoch (regret 0.0017–0.0024 VP); `mvbn-003` had 2 (0.0011). `nl-004b`: round 4's head retrained for 2 epochs on the same data, regret 0.0010, agree 94.2%. Gated against `mvbn-003`, both `netOnly=1,turnSearch=20` (`turnSingle=0`) with network cards and trades, from 9,790,000: ran to the cap ahead, **+0.018 ± 0.023 wins per game, VP +0.07 ± 0.04**, where the 1-epoch `nl-004` had +0.007 and VP −0.01. On 600 fresh seeds from 9,810,000: −0.035 ± 0.028 wins per game, VP +0.10 ± 0.05. **Pooled over 1,400 seeds: −0.005 ± 0.018 wins per game, VP +0.08 ± 0.03.** It wins as often as `mvbn-003` and scores about 0.08 VP more per seat; not ahead on both, so `mvbn-003` stays the best. The second epoch helps the head's fit and its VP, not yet its wins. `netloop.py` now trains heads for 2 epochs.

Round 6 (nl-006, the first with a 2-epoch head and `turnSingle=0`; vmse_result 0.1091, head agree 94.5%, regret 0.0012): rejected at 400 seeds from 7,506,000, −0.022 ± 0.032 wins per game, VP −0.09 ± 0.06. Six rounds of the network-only loop, none better than `mvbn-003`.

### Teaching the head the search's fleets (2026-12-18 to 19)

Under the search the network alone is level with the blend or slightly behind (−0.028 ± 0.019 over 1,200 seeds). A likely reason: the move head was only ever trained on the ends of the rule's fleet, but the search asks it to value every fleet it tries (all ships, none), where `evaluate` is exact and the head has never been taught.

Self-play now records, for a sampled candidate, its fleets as a decision of their own (FORMAT.md, "Candidate shards": `ply >= 2^20`). nlf-001–003: 3 × 1,200 games of `mvbn-003` with `netOnly=1,turnSearch=20`, network cards and trades, `explorePicks=0.3`, candidates at 0.5 (seeds 7,900,000, 7,910,000, 7,920,000; about 40 minutes each). About 80% of the recorded decisions are fleet decisions (60% of rows), most with 2 or 3 fleets.

`mvf-001`: `mvbn-003`'s recipe (`bnet-002`, 2 epochs, trunk lr 1e-4, rescored at 0.527 / 23.8, bnet candidates, anchored at 0.5) plus nlf-001's candidates and fleet decisions, starting from `mvbn-003`'s head. On held-out decisions that include fleet decisions, `mvbn-003`'s head agreed with the blend 80.8% (regret 0.0108 VP), against 94.5% on its own data: it does misrank the fleets. `mvf-001`: 95.6%, regret 0.0006 VP.

**Against the blend, both with the search** (`mvf-001` with `netOnly=1` against `bnet-002` at netShare 0.527, both `turnSearch=20`, network cards and trades; the same seeds as `mvbn-003`'s comparison): from 9,840,000, +0.003 ± 0.026 wins per game, VP −0.03 ± 0.04; from 9,850,000, −0.062 ± 0.027, VP −0.05 ± 0.04. **Pooled over 1,200 seeds: −0.029 ± 0.019 wins per game, VP −0.04 ± 0.03**, against `mvbn-003`'s −0.028 ± 0.019 and −0.04 ± 0.03. Teaching the head the fleets fixed its fit and changed nothing in play: the head's misranking of fleets was not what keeps the network alone behind the blend. `mvf-002` (from `bnet-002` with `mvf-001`'s head, all of nlf-001–003, 1 epoch, anchored also on nlf-001–003): agree 94.1%, regret 0.0013 VP on its held-out set.

### The blend loop with the search in self-play (2026-12-19)

Since the network alone does not yet beat the blend under the search, the overnight run went back to improving the value network inside the blend, now with the search in every game: `loop2.py --best bnet-002 --start-gen 7 --prefix bts --share 0.527 --win-discount 0.85 --dropout 0.1 --keep-ties --cands 0.5 --extra/--best-extra netCards=1,tradeNet=1,tradeNotes=0,tradeMargin=0,turnSearch=20 --selfplay-extra explorePicks=0.3 --teacher nC-008`, base nC-009–011, cards-001, bigd-035, bnet-005, bnet-006, tracked against `mvbn-003` with `netOnly=1` and the search. Self-play records fleet decisions too.

Generation 7 (`bts-007`; 00:46 to 03:04; self-play 30 minutes, training 25, scale 18.3, vmse_result 0.1087): **accepted at 600 seeds against `bnet-002`, both with the search: +0.067 ± 0.027 wins per game, VP +0.09 ± 0.05.** At netShare 0.627 it ran to the cap at +0.024 ± 0.023 and was not kept there, so it plays at 0.527. Against `mvbn-003` alone with the search (150 seeds): +0.033 ± 0.056, VP +0.16 ± 0.10. The first network since `bnet-002` to pass a gate: games played with the search taught the value network something the blend uses.

`mvf-002` alone against `bnet-002` (both with the search, from 9,840,000): +0.020 ± 0.026 wins per game, VP −0.03 ± 0.04, where `mvf-001` had +0.003 and `mvbn-003` −0.053 on the same seeds.

`mvf-002` from 9,850,000: −0.023 ± 0.027, VP −0.08 ± 0.04. **Pooled over 1,200 seeds: −0.002 ± 0.019 wins per game, VP −0.05 ± 0.03** (`mvf-001` −0.029, `mvbn-003` −0.028 on the same seeds): level with the blend on wins, a little behind on VP.

**Confirming `bts-007`** on 600 fresh seeds from 9,860,000, against `bnet-002`, both with the search: +0.028 ± 0.027 wins per game, **VP +0.11 ± 0.05**. Ahead on both, so it stands.

Generation 8 (vmse_result 0.1096, scale 21.4): rejected at 300 seeds against `bts-007`, −0.030 ± 0.040, VP −0.09 ± 0.07. Generation 9 (0.1104, scale 22.3): rejected at 100 seeds, −0.120 ± 0.059, VP −0.23 ± 0.14. The loop was stopped at 05:55, as generation 10 could not be trained and gated by 07:00 (its partial data removed). Generations took 80–138 minutes: self-play with the search 29–39 minutes, training 25–43, gates up to 75 (two of 600 and 800 seeds in generation 7).

**A head on `bts-007`.** `mvf-003`: from `bts-007` with `mvf-002`'s head, 1 epoch, trunk lr 1e-4, rescored with `bts-007` (0.527 / 18.3), on the candidates of bnet-004–006, nlf-002–003 and bts-007–008 (the last two recorded with the search, fleet decisions included), anchored at 0.5 on bnet-006, nlf-003, bts-007–008. Agree 94.5%, regret 0.0009 VP. Alone (`netOnly=1`) against `bts-007` in the blend, both `turnSearch=20` with network cards and trades: from 9,870,000, +0.035 ± 0.033, VP +0.05 ± 0.05; from 9,880,000, −0.005 ± 0.035, VP +0.03 ± 0.06. **Pooled over 800 seeds: +0.015 ± 0.024 wins per game, VP +0.04 ± 0.04.** The first time the network alone is ahead of the current blend on both wins and VP, though well within noise: it is level with the blend, where every earlier head was behind it.

The best bots now, level with each other:

- `scorer:learned=mvf-003,netShare=0.527,learnedScale=18.30,netOnly=1,netCards=1,tradeNet=1,tradeNotes=0,tradeMargin=0,turnSearch=20` (the network alone).
- `scorer:learned=bts-007,netShare=0.527,learnedScale=18.30,netCards=1,tradeNet=1,tradeNotes=0,tradeMargin=0,turnSearch=20` (the blend).

What the night says: what improved the network was self-play with the search, not teaching the head the search's fleets. A head trained on top of the better value network, from games played with the search, caught up with the blend. The next step is `netloop.py` restarted from `mvf-003` / `bts-007` with the search in self-play and gates (`--extra ...,turnSearch=20`), 2-epoch heads, and bts-007–009 and nlf-001–003 in the windows; and the blend loop's gate made cheaper (generation 7 spent 75 minutes in gates) by capping the netShare step's gate at 400 seeds.

### The committed model (2026-12-19)

Models stay out of git (`learn/models/` is ignored), except one: the current best, committed so any checkout can play it. It is `mvf-003` (`.safetensors`, which the engine loads, and its `.json` record of how it was trained), and the arena's `best` preset plays it: `--bots best` is `scorer:learned=mvf-003,netShare=0.527,learnedScale=18.30,netOnly=1,netCards=1,tradeNet=1,tradeNotes=0,tradeMargin=0,turnSearch=20`, the network alone with the turn search. It was adopted over the `bts-007` blend on an equal result (+0.015 ± 0.024 wins per game over 800 seeds) because the network as the only evaluator is the direction the project is going. `best` reproduces the explicit spec's games exactly (checked on seed 9,870,000). The plain `scorer` and the other presets are unchanged, so parity and the decision checks against the TypeScript are unaffected.

When a new best is adopted: `git rm` the old model's two files, add the new one's, change the `!learn/models/...` lines in `.gitignore` and the `best` preset in `engine/src/arena/bots.rs`, and confirm `best` reproduces the new spec's games.
