# Self-play shard format (encoding version 1)

`selfplay` (engine/src/bin/selfplay.rs) writes these files to a directory such as `learn/data/warm/`:

- **`shard-NNNNN.safetensors.zst`**: zstd-compressed safetensors. With `--raw`, the files are plain `shard-NNNNN.safetensors`.
  - Each shard holds 4,096 positions. The last shard can hold fewer.
  - Positions are grouped by game, but shards don't follow game boundaries.
- **`games.jsonl`**: one line per game, with `game` (the seed, which is the game id), `winner`, `rounds`, `moves`, `end`, `positions`, final `vp` by player id, and `errors`.
  It gets one line per game as each game finishes.
- **`meta.json`**: the run's settings, total positions and bytes, seconds taken, and encode µs per position.
- **`meta-from-shard-NNNNN.json`**: the same, for a run resumed with `--first-shard`. A resumed run writes shards from NNNNN onwards and appends to `games.jsonl`.

The game ids in the shards are the reliable record of which games a directory holds. If a run is killed, the positions it was still holding back from a shard are lost. The positions already written stay valid, because each one carries its game's final labels. `value_now` maps each bot to what its rows' `value_now` holds: `"scorer"` (scorer units) or `"learned:<model>"` (the network's result shares).

Shards are compressed because the dense tensors are about 45 KB per position, and most of that is zeros. 4.5M positions would be about 200 GB raw and about 0.6 GB compressed. To load a shard:

```python
import zstandard
from safetensors.torch import load
raw = open(path, "rb").read()
if path.endswith(".zst"):
    raw = zstandard.ZstdDecompressor().decompress(raw, max_output_size=1 << 31)
tensors = load(raw)  # dict name -> tensor
```

One decompressed shard is about 180 MB. Stream shards; don't concatenate a whole replay window in memory. The safetensors metadata holds `encoding_version`, `F_sys`, `F_pl`, `F_obj` and `F_g`.

## Tensors

N is the number of positions in the shard. Dimensions and every feature name, in order, are in `learn/schema.json`, which `cargo run --release --bin schema` writes. Version 1 has S_MAX = 64, E_MAX = 512, O_MAX = 16, P = 6, F_sys = 123, F_pl = 164, F_obj = 109 and F_g = 260.

| name | dtype | shape | meaning |
| --- | --- | --- | --- |
| systems | f32 | [N, 64, F_sys] | One row per system, in `state.systems` key order (including off-board systems). Padding rows are zero. |
| system_mask | f32 | [N, 64] | 1 for a real system row. |
| edges | i32 | [N, 512, 2] | Directed adjacency (source row, target row) from `board::adjacent_systems` with wormholes, with both directions stored. Padding is (0, 0). |
| edge_mask | f32 | [N, 512] | 1 for a real edge. |
| players | f32 | [N, 6, F_pl] | Row 0 is the encoded seat (`me`), then clockwise by seating. Rows past the player count are zero. |
| objectives | f32 | [N, 16, F_obj] | Rows in this order: revealed publics, `me`'s unscored secrets, then `me`'s scored secrets. |
| objective_mask | f32 | [N, 16] | 1 for a real objective row. |
| global | f32 | [N, F_g] | Global features (see below). |
| game | i32 | [N] | Game id, which is the game's seed and unique within a dataset. |
| seat | i32 | [N] | Player id of `me`. |
| ply | i32 | [N] | Number of moves played when the position was reached (the arena's move count). |
| round | i32 | [N] | Game round. |
| final_vp | f32 | [N, 6] | Each seat's VP at the end of the game, raw (not divided by 10). Rotated like `players`. |
| result | f32 | [N, 6] | If someone won: 1 for the winner and 0 for everyone else. If nobody won (move limit): final VP divided by the sum of final VP. Rotated. |
| value_now | f32 | [N, 6] | The playing bot's value of the position for each seat, at that moment. For a bot with a learned network (`scorer:learned=<model>`): the network's `value[6]` for the row's encoding, the predicted result shares in [0, 1], already rotated (see below). For other bots: `ScorerBot::value` (the evaluate/v4-network blend) per seat, in raw scorer units (tens to hundreds, ±1000 at a win), rotated. Zero for eliminated seats and bots without a value. `meta.json` `value_now` says which, per bot. |
| evaluate | f32 | [N] | `bots::value::evaluate(state, me, DEFAULT_WEIGHTS)`, raw. |

For learned bots, `value_now` comes straight from the network's softmax for the row's own encoding (seat `me` at index 0), so it is a bootstrap target in the same units as `result`; its entries for eliminated seats are zeroed, so a row need not sum to 1 then. A lineup can mix bots, so check the row's bot (by `seat` and the game's lineup) before mixing units.

"Rotated" means index k is the k-th seat clockwise from `me`, so index 0 is `me`.

## Feature scaling

Each feature name in schema.json carries its scaling. `x/4` is the raw count divided by 4, and names without a divisor are flags or small raw counts. `pK_...`, `..._pK` and `scored_pK`-style names are per seat, rotated from `me`.

- **systems**
  - Tile: planet count, total resources and influence (/6), anomalies, wormholes now in effect, red or hyperlane tile, on board.
  - Per seat: units by type, counted over space and the system's planets (/4), damaged units (/4), and command token present.
  - Planets, summed over the system's planets: how many each seat controls, plus uncontrolled; exhausted; specialties; traits; legendary; attachments.
  - Flags: home of seat k, Mecatol Rex, frontier token, the active system of the current tactical action.
  - Expansion slots, zero in base games: sleeper tokens, ion storm, galvanized units.
- **players**
  - Values divided by 10: VP, VP to go, planets, resources, influence, ready resources and influence, public points.
  - Values divided by 5: command tokens, trade goods, commodities, commodity limit.
  - Technologies by colour, unit upgrades, count and faction technologies.
  - Flags: passed, speaker, active.
  - Counts: action cards, secrets held and scored, promissory notes held, in play, and Support for the Throne in play, laws owned.
  - Strategy cards held and exhausted, by kind.
  - Expansion slots: leaders unlocked, relics, fragments, breakthrough, and bonus VP.
  - A multi-hot over the 37 non-faction technologies. A faction unit upgrade sets the generic upgrade it replaces.
  - A one-hot over all factions.
- **objectives**
  - Points (/2), stage, public or secret, and whether it's `me`'s secret, scored or unscored.
  - When it's scored: status, action or agenda.
  - Scored by seat k.
  - Progress for seat k: have/need from `objective_progress`, clipped to 1, and `has_progress`.
  - Met now for seat k (`objective_status`).
  - Every seat's progress and met values are given for publics. On `me`'s secrets, only `me`'s are given.
  - A one-hot over all objective ids.
- **global**
  - Round (/10), `my_turn`, tactical action in progress, custodians token on Mecatol, VP target (/10), players (/6).
  - Publics revealed, stage I and stage II decks left, agenda number.
  - Phase one-hot (strategy, action, status, agenda), speaker and active player one-hot, per seat.
  - Strategy cards available to pick and their trade-good bonus (/3), during the strategy phase.
  - Laws in play (multi-hot).
  - `me`'s action cards, as counts by card name, and `me`'s promissory notes (generic ones by id, plus how many faction notes).
  - The 65 features of `bots/net/features.rs` for `me` (`hand:*`), standardised with the means and deviations of the v4 network (`v4-td-large`).

## Hidden information

An encoding uses only what `me` can see:
- other players' action cards, secret objectives and promissory notes only as counts;
- `me`'s own hand, notes and secrets in full.

The deck order isn't used. `engine/tests/learn.rs` checks this by changing other players' hidden cards.

## Policy shards

`selfplay --policy` also writes **`policy-NNNNN.safetensors.zst`** (4,096 rows each, the last fewer) beside the value shards. Each row is one action-phase choice of a scorer seat with a learned network (`ScorerBot::choose_action`: passing, the strategic actions of `bots/plans.rs` `strategic_actions` and the tactical targets of `tactical_targets`), made with every candidate simulated and valued, and with at least two candidates. Trade and Support for the Throne offers, which the bot makes before this choice, are not rows. Neither are other choices (production, secondaries, votes).

A row is self-contained: it holds its own position, encoded for the deciding seat at the moment of the choice, rather than an index into the value shards. Value shards sample positions only every `--sample-every` moves, after a move, so the decision positions mostly aren't there. Position tensors compress to a few hundred bytes, so the copy is cheap: 5,000 games gave about 720,000 rows in about 0.5 GB.

The candidate features are computed from the current position and the move alone, never from its simulated result. A policy can therefore rank the candidates before anything is simulated. Their names and order are in `learn/policy_schema.json`, which `cargo run --release --bin schema` writes. They are defined in `engine/src/learn/policy.rs`:
- a kind one-hot (pass, peaceful tactical, attack, and each strategy card);
- `rank`, the move's index in its generator's list (the generators sort by their own heuristics);
- for tactical targets: the enemy fleet's and my fleet's worth there, my ships adjacent, landing targets and their worth, custodians, my production, hops from home, enemy ground forces, home and Mecatol flags, and planets;
- for strategic payloads: influence spent and tokens gained (Leadership), planets readied (Diplomacy), structures built (Construction), whether a token is removed (Warfare), research count and a multi-hot over the researched technologies (Technology, in the encoding's technology slots), and the objective scored and its points (Imperial).

The tensors of a value shard are all present: positions, `game`, `seat`, `ply` (moves played before the choice), `round`, and `final_vp` and `result` rotated as usual. `value_now` and `evaluate` are zero. These tensors are added:

| name | dtype | shape | meaning |
| --- | --- | --- | --- |
| cand | f32 | [N, 32, F_cand] | Candidate feature rows, raw (see `policy_schema.json`; F_cand = 74 in version 1). Padding is zero. |
| cand_mask | f32 | [N, 32] | 1 for a real candidate. |
| cand_sys | i32 | [N, 32] | The candidate's target system as a row of `systems` (tactical target, Warfare's token, Diplomacy's system, Construction's first planet), or -1. |
| cand_value | f32 | [N, 32] | The scorer's blended value of the candidate (score ÷ `weights.vp`, so in VP), averaged over combat samples, as `choose_action` compares them. |
| chosen | i32 | [N] | The candidate played (it differs from `best` when self-play samples with a temperature). |
| best | i32 | [N] | The candidate of highest `cand_value`, the first of equal ones: the greedy scorer's choice. |
| n_cand | i32 | [N] | Candidates before truncation to 32 (in practice ≤ 16). |

Candidates are in the bot's order: passing first when it is allowed, then strategic actions, then tactical targets. The safetensors metadata adds `policy_version`, `F_cand` and `C_MAX`. `learn/policy_data.py` reads policy shards. Validation holds out the same games as for values (`is_val_game` of the game id).

## Candidate shards

`selfplay --cands P` records a fraction P of each learned scorer seat's action choices, with every candidate's simulated end positions, as `cands-NNNNN.safetensors[.zst]` beside the value shards (`engine/src/learn/cands.rs`). They are for teaching a network to tell one decision's candidates apart, and to stand in for the scorer's blend with `evaluate`. Decisions are sampled by a generator seeded with the game's seed, never the game's own, so recording does not change the games. Only decisions with at least two candidates are kept. The value-shard loader (`data.py`) reads `shard-*` only, so it skips these.

One row per end position: Pass is valued as the current position (one row), and a tactical action has one row per combat sample. Rows of a decision are consecutive and share `game` and `ply`. With the turn search (`turnSearch`), a sampled candidate's fleets are also recorded as a decision of their own: its candidates are the fleets tried, its rows their ends, `chosen` and `best` the best fleet. Its `ply` is `2^20 | (n << 14) | ply` for the n-th such decision at that ply, so that (`game`, `ply`, `seat`) still names one decision; `ply >= 2^20` marks one.

The tensors of a value shard are all present, with these meanings:
- the position tensors: the end position, encoded for the deciding seat;
- `game`, `seat`, `ply`, `round`: the decision's;
- `final_vp`, `result`: the game's, rotated as usual (the game went on along the chosen candidate, not necessarily this one);
- `value_now`: the playing network's result shares for the end position, rotated (index 0 = the deciding seat);
- `evaluate`: `evaluate(end, me, the bot's weights)`, raw scorer units. The value shards' `evaluate` uses the default weights instead.

These are added, each `[N]`:

| Tensor | Type | Meaning |
|---|---|---|
| `cand` | i32 | The candidate's index in the decision (0 is Pass when Pass was a candidate) |
| `score` | f32 | This end's blended score as the bot computed it (`values`: the learned term, `evaluate`, the planner's term), divided by `weights.vp`, so in VP |
| `cand_score` | f32 | The candidate's score as the bot compared them: the mean of its ends' `score` |
| `chosen` | i32 | 1 if this candidate was played (sampled under the bot's temperature) |
| `best` | i32 | 1 if this candidate had the highest `cand_score` |

Metadata adds `cands_version` (1). `meta.json` records `cands`, `cand_rows` and `cand_bytes`.

`cand_data.py` reads them for `train_move.py` (TRAINING.md, "Move score head"). It uses only decisions whose rows all lie in one shard (a shard can cut one in two) and that hold no won game. With a TD target it joins each decision to the same run's value shards by `game`, `seat` and `round` (`td_returns`).

Size: with `nC-008` a decision has about 10 candidates and 16.5 rows, and a game about 2,000 rows at P = 1. Rows compress to about 125 bytes each, since a decision's ends differ little.
