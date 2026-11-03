# Agent changelog

Changes to how the agent plays, newest first. See "The loop" in
`docs/agent-play-plan.md`: each change should come from a reviewed failure
and say whether it helped.

## Format

```
## YYYY-MM-DD: short title

- Version: the agentVersion hash from the replay logs after the change
  (and before, if known).
- Failure: the failure type it addresses (board misread, rule error, menu
  missing the right move, bad advice, judgment, routing), with an example
  game file and move.
- Change: what changed, in a sentence or two, and the commit.
- Numbers: before and after, on the same seeds where possible (VP share,
  VP after round 6, wins, free-form and fallback rates, cost per game,
  citation rate). "Not measured" is an honest answer.
```

Lessons added or retired count as changes: name their ids.

## 2026-11-02: carriers may take a home's last infantry

- Version: routing version 10.
- Failure: menu missing the right move. Round 1, seed 1, Jol-Nar's second
  action (move 55 of the game in
  `evals/fixtures/2026-11-02T20-28-27-505Z-seed1-all.json.gz`): with enemy
  ships near its home, the bot keeps one infantry on each home planet, and
  Jol-Nar had exactly one on each of Nar and Jol. Every activation on the
  menu sent an empty carrier or none: #33 read "carries no ground forces"
  and #34 was folded into Stall. It built infantry at home, which locked
  its carriers there, passed with 5 tactic tokens, and ended the round
  with no new planets; L1Z1X took the planets it had planned for.
- Change: an agent's menu describes each activation, and offers its moves
  at the movement step, with the plan that leaves no garrison behind when
  that plan takes more planets than the bot's. The text says which planets
  it leaves without ground forces. The bot's own plans, and so the first
  option on each menu, are unchanged. Case
  `jolnar-builds-instead-of-expanding-r1` (tag movement).
- Numbers: the new case, Haiku with review and planning, 3/3 (the move
  played fails it). The 14 other cases on the first-candidate policy are
  unchanged, 9/14. A free two-round game has 0 fallbacks.

## 2026-11-02: one request a decision, one plan a turn, a cached game block

- Version: routing version 9.
- Failure: routing and cost, from reading `games/batch-haiku-r4-v3`. Every
  decision made a second request only to reply to choose's result. Plans
  were made again after every trade an agent offered in its turn; with
  the menu still offering a trade the partner kept declining, one seat
  (seed 1, round 2) offered it 47 times and planned before each. Each
  seat's game block was written to the cache with every turn and never
  read, and planning, offering different tools, shared no cache with
  deciding. The token counts in summaries counted cache writes twice.
- Change: the call stops once choose records the move; an agent plans
  once a turn; the menu offers no trade to a player who declined two that
  round; the game block ends at its own cache breakpoint and planning
  offers the same tools; token counts come from each request. Agents with
  prompts open at once are asked together. Also --seat 0,3 and eval
  --tag. Commit 6b3ff74.
- Numbers: round 1 of seed 1, six Haiku agents, against the same round in
  `games/batch-haiku-r4-v3`. Requests 237 to 135; cost $0.51 to $0.38 as
  Claude reports it; plans 36 to 32; cached input 54% to 75%; 26 of 102
  decisions asked ahead; 23 to 19 decision-minutes; 0 fallbacks.
  The old input totals are inflated by the double count, so only requests,
  cost and the cached share compare. Round 1 has few trade offers, so the
  planning change should save more in later rounds. Play not compared.

## 2026-10-24: no planning before trade answers; one conversation measured and not kept

- Version: harness and evals change; ClaudePolicy gains `continuePlan`, off.
- Failure: routing. The agent planned before answering every trade
  offered to it, as if it were its own turn: in `games/batch-haiku-r4-v3`
  all 90 trade answers made a planning call (9% of the batch's input
  tokens), and each replaced the seat's plan with one written to answer a
  trade.
- Change: answering a trade is no longer an own turn, in play or in evals.
  Evals can plan before deciding (`--plan`), as in play; `--plan-session`
  has the decision resume the planning conversation (ClaudePolicy
  `continuePlan`), to measure that against two separate calls.
- Numbers: 14 cases x 3, Haiku, with review and planning. Two calls 24/42
  (57%), 83k input and 5.2k output tokens a run, $0.32. One conversation
  16/42 (38%), 108k and 8.6k, $0.37. Most of the gap was the three
  commodity-swap answers (9/9 against 2/9), which planned only because of
  the bug above; without them, 15/33 against 14/33. Kept as two calls.
  Neither condition made a single lookup.

## 2026-10-24: tokens do not come back, the speaker can be sold, and X-1 is for everyone

- Version: bot version 12.
- Failure: rule error and judgment, from the user's reading of a full
  Haiku game (seed 1). Every agent followed Politics' secondary in round 1
  believing "the token comes back in the status phase", then skipped
  Technology's for want of a token. Yin, playing Politics, said "no other
  speaker choice helps me", not seeing it could sell the token. The log
  said Yssaril "discarded down to their hand limit" after Scheming's extra
  draw, though it has none. Saar thought of X-1 for neighbours only. And,
  from the user, agents chase secret objectives too early.
- Change: the prompt says a spent token does not come back (the status
  phase gives 2 whatever was spent); lesson L22 (the user's, active and
  pinned): in round 1 Technology's and Warfare's secondaries outweigh
  Politics'. Deals can sell the speaker token (`speaker` term, checked when
  Politics is played; a bot holding Politics sells it and names the buyer,
  and does not buy it); the prompt says so. Scheming's discard is logged
  and described as Scheming. The prompt says Trade's free refresh, and so
  X-1, can go to any player; bots offer it to every player they trust. The
  Claude policy's propose_deal now passes note, note_from and speaker
  (note terms were dropped before). Lesson L21 (the user's): secret
  objectives are not urgent; the planning request no longer asks which
  secret the agent is working towards.
- Numbers: not measured; a first-candidate game (seed 2) has 0 fallbacks
  and 0 broken deals of 25.

## 2026-10-23: why X-1 is the meta, and debts collected in the agenda phase

- Version: routing changed (agenda-phase trades come before prompts).
- Failure: none observed; from the user. X-1 is the meta because the
  refresh otherwise costs a strategy token, worth 3 influence; feeding one
  player a trade good from each neighbour adds up later; and since every
  player counts as every other's neighbour for trades in the agenda phase,
  some tables give X-1 to everyone in round 1 and collect from
  non-neighbours once the custodians are taken. The table could not
  collect then: nobody traded in the agenda phase, and a debt between
  non-neighbours lapsed.
- Change: the prompt explains the meta and the agenda-phase rule; lesson
  L20 (the user's, active and pinned) on paying X-1 later in the game. At
  the start of each agenda phase the table asks each debtor for what is
  due on its creditor's behalf; the debtor (agent or bot) accepts or
  declines, before any prompt; a debtor asked had its chance, so a declined
  debt breaks rather than lapses.
- Numbers: in a full first-candidate game (seed 2) the table asked for 3
  debts in agenda phases and all 3 were paid; 0 fallbacks, 0 broken deals.

## 2026-10-23: commodities, unit upgrade paths, and swaps held for later

- Version: bot version 11 (bots swap from round 3).
- Failure: rule error and judgment, from `games/batch-haiku-r4-v3`. 56 of
  63 trades the agents declined were even commodity swaps, refused to keep
  commodities "as a buffer" or "a refill reserve", or for an objective
  they cannot pay. Develop Weaponry was out in two games and nobody scored
  it: research went to cheap technologies with no prerequisites, and
  unit upgrades need two or more of a colour. And, from the user: a points
  swap holds for the rest of the game, so an early one gives up attacking
  that player for good.
- Change: the prompt says commodities are worth nothing to their holder
  and are not a reserve, as a refresh refills to the limit; each trade's
  Accept line says what it nets ("+3 trade goods; your commodities 4 -> 1").
  Develop Weaponry and Revolutionize Warfare say which unit upgrades are
  researchable now and what the nearest others need. A swap's menu line
  says it holds for the rest of the game; lesson L19 (the user's, active
  and pinned) says not to swap early; the reviewer weighs that; bots
  accept swaps only from round 3. Points swaps are flagged for review.
  New cases `creuss-declines-even-swap-as-buffer-r2`,
  `jolnar-keeps-commodities-for-monument-r2`,
  `creuss-keeps-refill-reserve-r3`.
- Numbers: the Opus review judged all 19 swaps in the batch fine, under
  the old guidance. The logged declines fail the three new cases.

## 2026-10-23: unpaid deal debts are checked, and deal cases see the table

- Version: checks version 4.
- Failure: judgment. The Opus review of `games/batch-haiku-r4-v2` found
  all 3 broken deals were 1-trade-good X-1 debts left unpaid by agents
  holding commodities next to their creditor; three reviews proposed the
  same check.
- Change: `unpaid-deal-debt` warns when a seat passes while owing a deal
  payment due by the end of the round that it could pay a neighbour now.
  Checks can now see the table's deals. Rebuilt decisions (evals, scans,
  the reviewer) restore the logged deals and messages as they stood,
  including those struck with the talk tools, and show the Table talk
  section as in play. The reviewer judges a broken deal by the breaker's
  last turn before the break, not the move where the table declared it.
  New cases `letnev-skips-refresh-debt-r4` (with lesson draft L17),
  `mentak-warfare-secondary-strands-infantry-r1` (L18) and
  `naalu-infantry2-skip-costs-sway-r2`.
- Numbers: the check fires on exactly one decision in the seed-1 game, the
  pass that broke deal #2. The first-candidate policy passes 6 of the 11
  cases.

## 2026-10-23: the agent makes its own combat, upkeep and voting choices

- Version: not yet recorded (routing version 6).
- Failure: routing. An audit found decisions the rules give the player
  made by the scripted bot for the agent: which units take hits, space
  cannon, bombardment and landings, where new command tokens go, discards
  at the hand limit, the secret returned over the limit, Politics' agenda
  order, and which planets to exhaust when voting.
- Change: these reach the agent through the menu (combatChoices.ts,
  upkeepChoices.ts, choices.ts), the bot's choice first, and only when
  there is more than one meaningfully different option: hits offer
  sustaining or not, sparing fighters, sustaining the costliest ships;
  space cannon offers firing (with Graviton Laser System if ready) or
  holding fire; bombardment and landings are asked only with two or more
  ways to do them. Votes add planets with the fewest resources, keeping an
  objective's planets ready, Predictive Intelligence and Hacan commander
  trade goods. `extraVotes` stays blocked: the engine takes it on trust.
- Numbers: not measured for play. Model calls: an all-agent first-candidate
  game on seed 1, 3 rounds, has 241 agent decisions instead of 207 (+34);
  a full game on seed 5 adds about 122 (54 token placements, 20 hit
  assignments, 20 landings, 14 discards, 5 space cannon, 4 agenda orders,
  4 secrets returned, 1 bombardment).

## 2026-10-23: every component action, and more ways to play each primary

- Version: not yet recorded (routing version 6).
- Failure: menu missing the right move. An audit found the agent could use
  a component action (action card, faction ability, technology, promissory
  note, leader or relic marked ACTION) only when the planner chose one, and
  could play a strategy card's primary only in the planner's two or three
  ways: Diplomacy never locked a system, Politics never gave the speaker
  away, Trade refreshed only the planner's partners.
- Change: on its turn the menu offers every component action the engine
  accepts, with its targets (`componentChoices` in choices.ts; payments and
  units as the planner would play them, and the line says so); one or two go
  straight on the menu, more are one option leading to a second menu, like
  stalling. Base-game primaries get up to 6 more ways each, next to the
  planner's (`primaryChoices` in scriptedBot.ts): Leadership's amount and
  pools, Diplomacy's system, Politics' speaker, Construction's sites, Trade's
  free players, Warfare's token and pool, Technology's research. Leadership's
  and Construction's secondaries offer more pools and sites. The system
  prompt no longer says the planner chooses component actions.
- Numbers: not measured.

## 2026-10-23: the agent moves its own ships, and can write its own move

- Version: not yet recorded (routing version 6).
- Failure: menu missing the right move. The menu only offered systems the
  bot valued (at most 6), the bot chose the ships and landings, and there
  was no free-form move, so the agent could not pull a fleet home, stage
  next to Mecatol Rex or send a lone destroyer to make a neighbour.
- Change: a "Reposition" option with a follow-up menu of moves (defend,
  stage by Mecatol Rex, positional objectives, neighbours), played when the
  ships move; movement and landing menus after an activation with the bot's
  plan first and its variants (a fleet left behind, a ship kept back,
  attacking without carriers, everything that can reach, a single ship;
  each planet to land on, or staying aboard); and an optional free-form
  `action` on choose, checked against the rules, recorded as `custom` and
  counted in the summaries.
- Numbers: not measured. First-candidate smoke games (seeds 1-3, all
  seats, 2 rounds) have 0 fallbacks and play the bot's game.

## 2026-10-23: the agent writes and answers its own trades

- Version: not yet recorded (routing version 6, bot version 10).
- Failure: menu missing the right move. The agent could only take the
  bot's even commodity swaps, debt payments and points swaps; the bot
  answered every other trade offered to it; and no note but Support for
  the Throne could change hands.
- Change: choose takes an optional `trade` argument, an offer the agent
  writes itself (trade goods, commodities, one note from each side,
  relic fragments with Prophecy of Kings, action cards with the Hacan),
  checked by the boundary and the engine before it is the move, with a
  Trading section in the turn to say what may be traded. Every trade
  offered to an agent is the agent's to answer, the bot's answer first,
  with what each note does. Bots value notes by a small table (`NOTE_WORTH`
  in `trades.ts`: Support for the Throne 6, Trade Agreement half its
  owner's commodity limit, others 1) and accept note trades worth at least
  nothing to them from players who broke no deal. Deals can name a note
  handed over in a trade.
- Numbers: not measured; a first-candidate all-agent smoke game (seed 1,
  2 rounds) has 0 fallbacks.

## 2026-10-22: deals are weighed, X-1 is the meta, and points can be swapped

- Version: not yet recorded (routing version 5).
- Failure: judgment, at the table. Bots kept their word by fixed rules
  (debts up to 2, truces unless an activation gained more than 6), agents
  saw no stakes, and the table itself proposed the X-1 deal with every
  free refresh, as if it were a rule.
- Change: a record's worth is what deals bring a round times the rounds
  left (nothing a point from winning); bots keep or break by it, and the
  agent's turn shows it with what keeping each deal costs. The table no
  longer proposes X-1 for agents: the prompt and game block call it the
  current meta, which the bots follow. Agents can swap Support for the
  Throne with neighbours, answer swaps offered to them, and bots accept
  swaps that would not put the other a point from winning.
- Numbers: not measured; an all-agent first-candidate game now has 0
  deals, as no agent proposes one.

## 2026-10-22: the system prompt explains the basic rules it left out

- Version: not yet recorded.
- Failure: rule error, as a class. The prompt covered the round and the
  tactical action, but not combat, movement blocking, production,
  technology or every source of victory points; the one mistake class the
  last review found was a misread rule.
- Change: added, each checked against the engine: victory point sources
  (stage I/II values, the 3-secret limit, Support for the Throne), the full
  status phase, ships cannot move through other players' ships, combat
  (space cannon, anti-fighter barrage, rolls, sustain damage, retreats,
  bombardment, planetary shield, ground combat), what each unit is for,
  production limits and two-for-one units, and technology costs,
  prerequisites and skips. Exact values stay with lookup. The prompt went
  from 13.4 to 17.0 KB.
- Numbers: evals 16/24 before and after, case for case; no case depends on
  these rules. The next batch's review will show whether rule errors drop.
  (`barony-stalls-r1` went from 0/3 to 3/3 with the Lead From the Front
  fix below.)

## 2026-10-22: Lead From the Front says how it is paid

- Version: not yet recorded.
- Failure: rule error. The Opus review of `games/batch-haiku-r3` found 5 of
  its 6 mistakes were one misreading: agents stalled or spent tokens on
  moves believing tokens placed on the board count towards Lead From the
  Front (seed 2, moves 110, 113, 116, 212, 296), and kept stalls the
  early-stall check warned about. The objective line said only "costs 3
  tokens".
- Change: the objective line gives the tokens in the seat's pools and says
  the objective is paid from them in the status phase, that tokens on the
  board do not count, and that each activation lowers the pools; the system
  prompt says the same once. New cases
  `xxcha-stall-burns-lead-from-front-token-r1`,
  `creuss-stalls-for-lead-from-front-r1`, `creuss-misreads-lead-from-front-r3`.
- Numbers: on those 3 cases (x3, Haiku, with review), 3/9 before and 9/9
  after.

## 2026-10-22: stranded-ground-forces counts rides next round and garrisons

- Version: checks version 3.
- Failure: the check, found too strict by the Opus review in 4 of 4
  firings in `games/batch-haiku-r3`: infantry built at home as a garrison,
  or with a carrier one system away to collect them next round.
- Change: spare room on the seat's ships that could reach the system next
  round counts as a ride, and ground forces for the seat's planets there
  with none count as their garrison.
- Numbers: the 4 builds no longer fire; `creuss-strands-infantry-r2` still
  does (3 stranded, not 4). `nekro-strands-infantry-r4` no longer does: its
  carrier at Saudor, one system away, has room for 4 of the 6. That case
  was removed, since any choice now passes it.

## 2026-10-22: the agent is never replaced by the bot

- Version: not yet recorded; the next batch's logs will have it.
- Failure: routing. In `games/batch-haiku-r3`, 72 of 582 decisions (12%)
  were played by the scripted bot because the Claude subscription's session
  limit was hit, and the limit's error was not recognised as an outage.
- Change: usage, session and rate limits are outages, waited out until they
  reset. A model that answers without a usable choice is asked again, after
  growing pauses, for as long as it takes; no move goes to the bot. Evals
  wait the same way, so a limit is not graded as a failure. Batch summaries
  no longer flag outage fallbacks for review.
- Numbers: not measured; fallbacks should now be 0.

## 2026-10-22: heuristics move from the prompt into pinned lessons

- Version: not yet recorded.
- Failure: none in particular. The same heuristics were in the system
  prompt, the planning request, the turn text, a lesson and often a check,
  so no lesson could be measured on its own.
- Change: lessons can be pinned; active pinned lessons are shown in every
  game block (and in eval rebuilds), and `--no-lessons` leaves them out.
  The system prompt keeps rules and how the interface works; its strategy
  advice is now lessons. Pinned L1-L7, L9, L10. Retired L8 and L11 (rules,
  which the prompt states). Added L12-L16 from the prompt's remaining
  heuristics (the win path, fight only to score or deny, watch the leader,
  bank value first, keep a token for Warfare's secondary), activated by a
  human. The prompt went from 16.1 to 13.2 KB.
- Numbers: evals (6 cases x 3, Haiku, with review) 6/18, as after the
  previous change; noise at this size.

## 2026-10-22: the agent knows which players are bots and which are agents

- Version: not yet recorded.
- Failure: rule error. The system prompt still taught the X-1 refresh
  convention that deals replaced (milestone 7), and told every agent that
  the other players always abstain and deal by the bots' rules, which is
  wrong when every seat is an agent.
- Change: the convention is gone; the game block says which seats are
  scripted bots (how they vote and deal) and which are agents.
- Numbers: evals 8/18 before, 6/18 after; the difference is one case
  (`creuss-rift-cargo-r4`, 2/3 to 0/3) and within noise. No case covers
  votes or deals.

## 2026-10-22: gravity-rift-cargo warns only when going around takes one more turn at most

- Version: checks version 2.
- Failure: the check, found too strict by an Opus review: it warned
  Jol-Nar's move-1 carriers about a way around that took three turns.
- Change: the safe route must fit in two turns of movement (d13a2b5).
- Numbers: `creuss-rift-cargo-r4` still fires; the Jol-Nar move no longer
  does.

## Before this log

The entries below were reconstructed from the commit history; versions and
numbers were not recorded at the time.

### 2026-10: lessons (milestone 4)

- `knowledge/lessons.jsonl`, the `lessons` table, the `search_lessons` tool,
  lesson citations and lessons in briefings; `scripts/lessons.ts` to draft,
  activate and retire. Seeded with lessons L1 to L11 from this month's
  reviews.

### 2026-10: planning, standings and the slice

- The agent plans in a separate call before each of its own turns, and plans
  too short to use keep the previous one (8bcf5b7, 500bed9).
- Outages are waited out instead of falling back to the bot (f20af7a).
- The turn shows standings and the agent's slice; the prompt says never to
  let the Mecatol Rex holder take Imperial (2723e57).
- Objectives scored by others are no longer treated as gone (500bed9).

### 2026-10: building, stalling and Warfare

- The agent decides its own builds (2975a19) and stalling is one menu choice
  with costs shown (a1b39b4).
- Warfare's double expansion is supported (6ebf978).
- The turn shows objective progress, threats and lift; the agent keeps its
  secret objective (ef295c1).

### 2026-10: the strategy guides

- The knowledge base is indexed for search with shorthand expansion and
  concepts (2d8689f, d4d3349); the agent searches the guides and cites them
  (d436a7b), checks guide defaults against the board (72049b5), is told what
  to look up (e65c583), and is briefed from the guides before strategic
  decisions (9f6e6ce). Lookups per decision went up to 50 (5a81739).

### 2026-10: Claude and the board

- A Claude policy through the Claude Agent SDK (0f8f5ef).
- Games are played on seeded Milty drafts (991b170).
- The turn names systems by tile number (f4f32a1), shows what a move risks
  (57cbff6), forces and fighter space (41bd80b), spend objective progress and
  planned landings (d4c3936); public objectives are not first come, first
  served (21315b0).
- The menu offers what the bot's reservations hide (84a4e6d), trade ships
  (cd1e6f5) and every affordable secondary (46087dc).

### Earlier: the harness

- The harness, menu, `choose` and `lookup` (f92a42a); basic strategy advice
  (2174f0f); timeouts and retries (3a88a84); a limit on lookups instead of
  choosing (4e66bea); reasoning shown to spectators (31a3a15); skipped
  secondaries explained (ca940bf).
