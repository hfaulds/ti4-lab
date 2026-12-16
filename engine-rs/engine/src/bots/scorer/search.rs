//! Tree search over action-phase turns, guided by the policy head
//! (engine-rs/TRAINING.md, "Search"; scorer option `search=<simulations>`).
//!
//! A node is the start of some player's action-phase turn. Its edges are that
//! player's candidates (passing, `strategic_actions`, `tactical_targets`, as
//! the 1-ply choice uses), each with a prior from the policy head (uniform
//! without one). An edge is simulated only when the search first follows it:
//! its turn is played out as the 1-ply choice does, then the game is advanced
//! with the bot's simulated choices (secondaries, combat, status, agenda,
//! strategy picks) to the next player's turn, which becomes a new node.
//!
//! Every new node is valued for all six seats at once: one pass of the learned
//! network, each seat's share blended with `evaluate` as `blend_learned` does,
//! in VP. Each node's player maximises their own value (max^n): selection is
//! PUCT, Q + c × prior × sqrt(N) / (1 + n), with an unvisited edge's Q the
//! node's own value for its player.
//!
//! The root's candidates are all simulated first, as the 1-ply choice does,
//! so with no further simulations the search picks as the 1-ply bot (up to
//! the advance to the next turn). Then `search` more simulations, and the most
//! visited root candidate is played. Combat samples: an edge's first visit
//! values every sample's end; deeper search follows the first sample only.
use super::*;

/// Player ids index these (base game: up to 6 seats, ids 0..5).
const IDS: usize = 8;
type Vals = [f64; IDS];

/// Moves played to get from one node's move to the next node, at most.
const MAX_ADVANCE: usize = 600;

struct Edge {
    action: GameAction,
    salt: Option<usize>,
    prior: f64,
    n: u32,
    w: Vals,
    child: Option<usize>,
    dead: bool,
}

struct Node {
    /// The player to move; None when the game is over (or could not go on).
    player: Option<PlayerId>,
    state: GameState,
    value: Vals,
    edges: Vec<Edge>,
    expanded: bool,
    n: u32,
}

fn add(a: &mut Vals, b: &Vals) {
    for i in 0..IDS {
        a[i] += b[i];
    }
}

/// The start of an action-phase turn: nothing pending, the active player yet to act.
fn at_turn(state: &GameState) -> Option<PlayerId> {
    if state.phase != Phase::Action
        || !open_prompts(state).is_empty()
        || state.tactical.is_some()
        || state.strategic.is_some()
        || state.pending.is_some()
        || state.actions_this_turn > 0
    {
        return None;
    }
    let id = state.active_player?;
    let p = &state.players[&id];
    (!p.passed && !p.eliminated).then_some(id)
}

impl ScorerBot {
    /// The policy network for priors: `policy=`, else the learned model if it has a policy head.
    fn prior_net(&self) -> Option<&Arc<ValueNet>> {
        self.o.policy.as_ref().or(self.o.learned.as_ref().filter(|n| n.has_policy()))
    }

    /// Plays on from `state` with the bot's simulated choices until some
    /// player's next action-phase turn or the end of the game.
    fn advance(&self, state: &GameState) -> Option<(GameState, Option<PlayerId>)> {
        self.advance_until(state, false)
    }

    /// `advance`; with `in_round`, it also stops when the action phase ends.
    fn advance_until(&self, state: &GameState, in_round: bool) -> Option<(GameState, Option<PlayerId>)> {
        let mut s = state.clone();
        s.transactions.clear();
        for _ in 0..MAX_ADVANCE {
            if s.phase == Phase::Finished || (in_round && s.phase != Phase::Action) {
                return Some((s, None));
            }
            if let Some(id) = at_turn(&s) {
                return Some((s, Some(id)));
            }
            let prompt = open_prompts(&s).first().map(|p| p.player);
            let who = prompt.or(s.active_player)?;
            let mut action = None;
            if prompt.is_none() && s.phase == Phase::Strategy {
                action = Some(self.pick_card(&s, who));
            } else if prompt.is_none() && s.phase == Phase::Action && s.tactical.is_none() && s.actions_this_turn > 0 {
                action = Some(GameAction::EndTurn);
            }
            if action.is_none() {
                action = self.react(&s, who, true);
            }
            let action = match action {
                Some(a) => a,
                None => bot_move(&s)?.action,
            };
            s = match apply_action(&s, who, &action) {
                Ok(next) => next,
                Err(_) => {
                    let fallback = bot_move(&s)?;
                    apply_action(&s, fallback.player, &fallback.action).ok()?
                }
            };
        }
        None
    }

    /// Every seat's value of each position, in VP: the learned share blended
    /// with `evaluate` (`blend_learned`), one batched network pass, the
    /// position encoded as `viewer` sees it (the network's shares depend a
    /// little on whose view it is; siblings are compared from one view).
    fn seat_values(&self, states: &[&GameState], viewer: PlayerId) -> Vec<Vals> {
        let net = self.o.learned.as_ref().expect("search needs a learned model");
        let encoded: Vec<(Encoded, Vec<PlayerId>)> = states
            .iter()
            .map(|s| {
                let me = viewer;
                let mut e = Encoded::new();
                encode_with(s, me, &Shared::new(s), &mut e);
                (e, crate::learn::encode::seats_from(s, me).order)
            })
            .collect();
        let outputs = net.evaluate_batch(&encoded.iter().map(|(e, _)| Inputs::from(e)).collect::<Vec<_>>());
        let vp = self.o.weights.vp;
        states
            .iter()
            .zip(encoded.iter().zip(outputs))
            .map(|(s, ((_, order), out))| {
                let mut v = [0.0; IDS];
                for (k, &id) in order.iter().enumerate() {
                    v[id as usize] = if s.players[&id].eliminated {
                        evaluate(s, id, &self.o.weights) / vp
                    } else {
                        self.blend_learned(s, id, out.value[k]) / vp
                    };
                }
                v
            })
            .collect()
    }

    /// A node's edges with their priors: passing (unless a strategy card is
    /// unused) and the generated moves.
    fn edges_of(&self, state: &GameState, id: PlayerId) -> Vec<Edge> {
        let must_use_card = state.players[&id].strategy_cards.iter().any(|c| !c.exhausted);
        let mut moves: Vec<(GameAction, Option<usize>)> = Vec::new();
        if !must_use_card {
            moves.push((GameAction::Pass, None));
        }
        moves.extend(self.action_moves(state, id));
        let priors = match self.prior_net() {
            Some(net) if moves.len() > 1 => {
                let mut ranks = vec![0];
                let generated = &moves[usize::from(!must_use_card)..];
                let mut r = move_ranks(generated);
                if must_use_card {
                    ranks.clear();
                }
                ranks.append(&mut r);
                let refs: Vec<(&GameAction, usize)> = moves.iter().zip(&ranks).map(|((a, _), &r)| (a, r)).collect();
                let (e, feats, systems) = self.policy_inputs(state, id, &refs);
                let logits = net.policy_logits(Inputs::from(&e), &feats, &systems);
                let top = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                let exp: Vec<f64> = logits.iter().map(|&l| ((l - top) as f64).exp()).collect();
                let total: f64 = exp.iter().sum();
                exp.into_iter().map(|x| x / total).collect()
            }
            _ => vec![1.0 / moves.len().max(1) as f64; moves.len()],
        };
        moves
            .into_iter()
            .zip(priors)
            .map(|((action, salt), prior)| Edge { action, salt, prior, n: 0, w: [0.0; IDS], child: None, dead: false })
            .collect()
    }

    /// An edge's end positions: its turn played out (several for combat samples).
    fn edge_ends(&self, state: &GameState, id: PlayerId, edge: &Edge) -> Option<Vec<GameState>> {
        match edge.action {
            GameAction::Pass => apply_action(state, id, &GameAction::Pass).ok().map(|s| vec![s]),
            _ => self.simulate_move(state, id, &edge.action, edge.salt),
        }
    }

    /// Follows edges `which` of node `at` for the first time: plays them out,
    /// advances each to the next turn, values the results, and adds the new
    /// nodes. Returns each edge's value (the mean over combat samples), or
    /// None for an edge that could not be played.
    fn expand_edges(&self, tree: &mut Vec<Node>, at: usize, which: &[usize]) -> Vec<Option<Vals>> {
        let id = tree[at].player.unwrap();
        // (edge, sample ends advanced, next player of the first sample)
        let mut played: Vec<(usize, Vec<GameState>, Option<PlayerId>)> = Vec::new();
        let mut out = vec![None; which.len()];
        for (k, &e) in which.iter().enumerate() {
            let ends = self.edge_ends(&tree[at].state, id, &tree[at].edges[e]);
            let advanced: Option<Vec<(GameState, Option<PlayerId>)>> =
                ends.and_then(|ends| ends.iter().map(|s| self.advance(s)).collect());
            match advanced {
                Some(mut list) if !list.is_empty() => {
                    let next = list[0].1;
                    let states: Vec<GameState> = list.drain(..).map(|(s, _)| s).collect();
                    played.push((k, states, next));
                }
                _ => tree[at].edges[e].dead = true,
            }
        }
        let all: Vec<&GameState> = played.iter().flat_map(|(_, s, _)| s.iter()).collect();
        let mut values = self.seat_values(&all, id).into_iter();
        for (k, states, next) in played {
            let vals: Vec<Vals> = values.by_ref().take(states.len()).collect();
            let mut mean = [0.0; IDS];
            for v in &vals {
                add(&mut mean, v);
            }
            for x in mean.iter_mut() {
                *x /= vals.len() as f64;
            }
            let first = states.into_iter().next().unwrap();
            let child = tree.len();
            tree.push(Node { player: next, state: first, value: vals[0], edges: vec![], expanded: false, n: 0 });
            tree[at].edges[which[k]].child = Some(child);
            out[k] = Some(mean);
        }
        out
    }

    /// The edge to follow at a node: PUCT for the node's player, live edges only.
    fn select(&self, node: &Node) -> Option<usize> {
        let id = node.player? as usize;
        let c = self.o.search_c;
        let sqrt_n = (node.n.max(1) as f64).sqrt();
        let mut best = None;
        let mut top = f64::NEG_INFINITY;
        for (i, e) in node.edges.iter().enumerate() {
            if e.dead {
                continue;
            }
            let q = if e.n > 0 { e.w[id] / e.n as f64 } else { node.value[id] };
            let u = q + c * e.prior * sqrt_n / (1.0 + e.n as f64);
            if u > top {
                top = u;
                best = Some(i);
            }
        }
        best
    }

    /// The search's choice for `id` at the start of its turn, if it found one.
    pub(super) fn search_action(&self, state: &GameState, id: PlayerId) -> Option<GameAction> {
        let mut tree: Vec<Node> = Vec::new();
        let root_value = self.seat_values(&[state], id)[0];
        tree.push(Node {
            player: Some(id),
            state: without_log(state),
            value: root_value,
            edges: self.edges_of(state, id),
            expanded: true,
            n: 0,
        });
        // Every root candidate once, as the 1-ply choice.
        let all: Vec<usize> = (0..tree[0].edges.len()).collect();
        let values = self.expand_edges(&mut tree, 0, &all);
        for (e, v) in all.into_iter().zip(values) {
            if let Some(v) = v {
                let edge = &mut tree[0].edges[e];
                edge.n = 1;
                edge.w = v;
                tree[0].n += 1;
            }
        }
        for _ in 0..self.o.search.unwrap_or(0) {
            let mut path: Vec<(usize, usize)> = Vec::new();
            let mut at = 0;
            let value = loop {
                let Some(e) = self.select(&tree[at]) else { break tree[at].value };
                path.push((at, e));
                match tree[at].edges[e].child {
                    None => match self.expand_edges(&mut tree, at, &[e]).pop().flatten() {
                        Some(v) => break v,
                        None => {
                            path.pop();
                            continue;
                        }
                    },
                    Some(child) => {
                        at = child;
                        if !tree[at].expanded {
                            tree[at].expanded = true;
                            if let Some(p) = tree[at].player {
                                tree[at].edges = self.edges_of(&tree[at].state, p);
                            }
                        }
                    }
                }
            };
            for &(node, e) in &path {
                tree[node].n += 1;
                let edge = &mut tree[node].edges[e];
                edge.n += 1;
                add(&mut edge.w, &value);
            }
        }
        let root = &tree[0];
        let id = id as usize;
        root.edges
            .iter()
            .filter(|e| !e.dead && e.n > 0)
            .max_by(|a, b| (a.w[id] / a.n as f64).total_cmp(&(b.w[id] / b.n as f64)))
            .map(|e| e.action.clone())
    }

    /// Fixed-depth lookahead (`lookahead=<turns>`): the top `lookahead_top`
    /// candidates by 1-ply score are each played forward over the next
    /// `turns` turns of other players in this round, every one of them
    /// choosing, by its own value, among the policy head's top `reply_k`
    /// moves. A candidate's score becomes its 1-ply score plus the change in
    /// my value over those turns (from the end of my turn, resolved, to the
    /// end of the last); the other candidates are dropped, so every
    /// candidate compared has been looked ahead equally. With no turns this is
    /// the 1-ply choice among the top candidates.
    pub(super) fn look_ahead(&self, state: &GameState, id: PlayerId, candidates: &mut Vec<Candidate>, turns: usize) {
        let mut order: Vec<usize> = (0..candidates.len()).collect();
        order.sort_by(|&a, &b| candidates[b].score.total_cmp(&candidates[a].score));
        order.truncate(self.o.lookahead_top.max(1));
        let mut deep: Vec<(usize, f64)> = Vec::new();
        for &i in &order {
            let c = &candidates[i];
            let start = match &c.end {
                Some(end) => end.clone(),
                None => match apply_action(state, id, &c.action) {
                    Ok(after) => after,
                    Err(_) => continue,
                },
            };
            let (resolved, end) = self.play_replies(&start, id, turns);
            let v = self.values(&[&resolved, &end], id);
            deep.push((i, c.score + (v[1] - v[0])));
        }
        if deep.is_empty() {
            return;
        }
        let mut kept: Vec<Option<Candidate>> = candidates.drain(..).map(Some).collect();
        for (i, score) in deep {
            let mut c = kept[i].take().unwrap();
            c.score = score;
            candidates.push(c);
        }
    }

    /// From the end of my move: up to `turns` turns of the other players,
    /// each the best of its policy's top `reply_k` moves by its own value.
    /// Returns the end of my turn, resolved, and the end of the last turn played.
    fn play_replies(&self, start: &GameState, me: PlayerId, turns: usize) -> (GameState, GameState) {
        let Some((mut s, mut next)) = self.advance_until(start, true) else { return (start.clone(), start.clone()) };
        let resolved = s.clone();
        for _ in 0..turns {
            let Some(q) = next.filter(|&q| q != me) else { break };
            if self.o.reply_k == 0 {
                let Some(end) = self.one_ply_move(&s, q) else { break };
                let Some(a) = self.advance_until(&end, true) else { break };
                (s, next) = a;
                continue;
            }
            let mut edges = self.edges_of(&s, q);
            edges.sort_by(|a, b| b.prior.total_cmp(&a.prior));
            edges.truncate(self.o.reply_k.max(1));
            let mut options: Vec<(GameState, Option<PlayerId>)> = Vec::new();
            for e in &edges {
                let Some(mut ends) = self.edge_ends(&s, q, e) else { continue };
                if ends.is_empty() {
                    continue;
                }
                if let Some(a) = self.advance_until(&ends.swap_remove(0), true) {
                    options.push(a);
                }
            }
            if options.is_empty() {
                break;
            }
            let values = self.values(&options.iter().map(|(o, _)| o).collect::<Vec<_>>(), q);
            let best = (0..options.len()).max_by(|&a, &b| values[a].total_cmp(&values[b])).unwrap();
            (s, next) = options.swap_remove(best);
        }
        (resolved, s)
    }

    /// The end of `id`'s move as the 1-ply choice makes it (`reply_k` 0): every
    /// candidate simulated and valued, passing valued as the position now.
    fn one_ply_move(&self, state: &GameState, id: PlayerId) -> Option<GameState> {
        let must_use_card = state.players[&id].strategy_cards.iter().any(|c| !c.exhausted);
        let pending = self.action_candidates(state, id);
        let mut all: Vec<&GameState> = Vec::new();
        if !must_use_card {
            all.push(state);
        }
        all.extend(pending.iter().flat_map(|(_, ends)| ends.iter()));
        let mut scores = self.values(&all, id).into_iter();
        let mut best: Option<(f64, Option<usize>)> = None;
        if !must_use_card {
            best = Some((scores.next().unwrap(), None));
        }
        for (i, (_, ends)) in pending.iter().enumerate() {
            let own: Vec<f64> = scores.by_ref().take(ends.len()).collect();
            let score = mean_score(&own);
            if best.as_ref().is_none_or(|b| score > b.0) {
                best = Some((score, Some(i)));
            }
        }
        match best? {
            (_, None) => apply_action(state, id, &GameAction::Pass).ok(),
            (_, Some(i)) => pending.into_iter().nth(i).map(|(_, mut ends)| ends.swap_remove(0)),
        }
    }

    /// Measurement (examples/lookahead_noise.rs): the top `top` candidates
    /// by 1-ply score (first combat sample), each with its 1-ply score and
    /// its lookahead change over `turns` turns for each salt (the start of
    /// the lookahead reseeded: dice and decks).
    pub fn lookahead_samples(&self, state: &GameState, id: PlayerId, turns: usize, top: usize, salts: &[i32])
        -> Vec<(GameAction, f64, Vec<f64>)> {
        let vp = self.o.weights.vp;
        let mut cands: Vec<(GameAction, GameState, f64)> = Vec::new();
        for e in self.edges_of(state, id) {
            let Some(mut ends) = self.edge_ends(state, id, &e) else { continue };
            if ends.is_empty() {
                continue;
            }
            let end = ends.swap_remove(0);
            let score = if matches!(e.action, GameAction::Pass) { self.values(&[state], id)[0] } else { self.values(&[&end], id)[0] };
            cands.push((e.action, end, score / vp));
        }
        cands.sort_by(|a, b| b.2.total_cmp(&a.2));
        cands.truncate(top);
        cands
            .into_iter()
            .map(|(action, start, score)| {
                let deltas = salts
                    .iter()
                    .map(|&salt| {
                        let (resolved, end) = self.play_replies(&reseeded(&start, salt), id, turns);
                        let v = self.values(&[&resolved, &end], id);
                        (v[1] - v[0]) / vp
                    })
                    .collect();
                (action, score, deltas)
            })
            .collect()
    }

    /// Measurement: the lookahead's model of `id`'s move at the start of its
    /// turn (the best by its own value of the policy's top `reply_k`), and
    /// the policy's top `reply_k` moves in order.
    pub fn reply_model(&self, state: &GameState, id: PlayerId) -> (Option<GameAction>, Vec<GameAction>) {
        let mut edges = self.edges_of(state, id);
        edges.sort_by(|a, b| b.prior.total_cmp(&a.prior));
        edges.truncate(self.o.reply_k.max(1));
        let mut options: Vec<(GameAction, GameState)> = Vec::new();
        for e in &edges {
            let Some(mut ends) = self.edge_ends(state, id, e) else { continue };
            if ends.is_empty() {
                continue;
            }
            if let Some((s, _)) = self.advance_until(&ends.swap_remove(0), true) {
                options.push((e.action.clone(), s));
            }
        }
        let top: Vec<GameAction> = edges.iter().map(|e| e.action.clone()).collect();
        if options.is_empty() {
            return (None, top);
        }
        let values = self.values(&options.iter().map(|(_, s)| s).collect::<Vec<_>>(), id);
        let best = (0..options.len()).max_by(|&a, &b| values[a].total_cmp(&values[b])).unwrap();
        (Some(options.swap_remove(best).0), top)
    }
}
