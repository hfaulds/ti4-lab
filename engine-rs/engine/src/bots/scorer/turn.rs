//! Search within the bot's own turn (engine-rs/TRAINING.md, "Search within
//! the turn"; scorer option `turnSearch=<candidates>`).
//!
//! The 1-ply choice values a tactical action by playing it out with fixed
//! rules: `movement_for`'s fleet, `landing_for`, and production by
//! `estimate_best`'s resource-worth heuristic. With `turnSearch=K`, the top K
//! tactical candidates by 1-ply score are played out again with the movement
//! searched: each of a few fleets (`movement_for`'s, every ship that can
//! reach with `movement_all`, none, and with `turnFleets=4` every ship from
//! the nearest system only) is played to the end of the action
//! over the same combat samples, production chosen by the network as real
//! play chooses it, and the fleet whose ends have the best mean value is the
//! candidate's. The candidate's score becomes that mean (only for a candidate
//! with more than one fleet to try, unless `turnSingle=1`). In real play the
//! movement step then makes the same search, so the bot plays the fleet it
//! valued.
use super::*;
use crate::bots::plans::movement_all;

impl ScorerBot {
    /// Distinct fleets to try at the movement step.
    fn movement_options(&self, state: &GameState, id: PlayerId) -> Vec<GameAction> {
        let mut options: Vec<GameAction> = Vec::new();
        for m in [
            movement_for(state, id, self.o.attack_odds),
            movement_all(state, id, usize::MAX),
            GameAction::MoveShips { moves: vec![], cargo: vec![] },
            movement_all(state, id, 1),
        ] {
            if !options.contains(&m) {
                options.push(m);
            }
        }
        options.truncate(self.o.turn_fleets.max(1));
        options
    }

    /// One move of the play-out: the bot's own by real play's rules (production
    /// by the network, not the heuristic), the others' by `bot_move`.
    fn turn_step(&self, current: &GameState, id: PlayerId) -> Option<(PlayerId, GameAction)> {
        let who = open_prompts(current).first().map(|p| p.player).or(current.active_player)?;
        let mut action = None;
        if who == id {
            let producing = open_prompts(current).is_empty()
                && current.tactical.as_ref().is_some_and(|t| t.step == TacticalStep::Production);
            action = if producing {
                self.best(current, id, production_actions(current, id), false)
            } else {
                self.react(current, id, true)
            };
        }
        if action.is_none() {
            action = bot_move(current).map(|m| m.action);
        }
        Some((who, action?))
    }

    fn apply_step(current: &GameState, who: PlayerId, action: &GameAction) -> Option<GameState> {
        match apply_action(current, who, action) {
            Ok(next) => Some(next),
            Err(_) => {
                let fallback = bot_move(current)?;
                apply_action(current, fallback.player, &fallback.action).ok()
            }
        }
    }

    /// From just after activating, plays on to the bot's movement step (None
    /// if the action ends first).
    fn to_movement(&self, state: GameState, id: PlayerId) -> Option<GameState> {
        let mut current = state;
        for _ in 0..MAX_SIMULATED_STEPS {
            let tactical = current.tactical.as_ref()?;
            if current.phase == Phase::Finished {
                return None;
            }
            if open_prompts(&current).is_empty()
                && tactical.step == TacticalStep::Movement
                && current.active_player == Some(id)
            {
                return Some(current);
            }
            let (who, action) = self.turn_step(&current, id)?;
            current = Self::apply_step(&current, who, &action)?;
        }
        None
    }

    /// Plays the tactical action on from its movement step with `movement`.
    fn play_out_movement(&self, start: &GameState, id: PlayerId, movement: &GameAction) -> Option<GameState> {
        let mut current = apply_action(start, id, movement).ok()?;
        for _ in 0..MAX_SIMULATED_STEPS {
            if current.phase == Phase::Finished || current.tactical.is_none() {
                break;
            }
            let Some((who, action)) = self.turn_step(&current, id) else { break };
            current = Self::apply_step(&current, who, &action)?;
        }
        Some(current)
    }

    /// The best fleet from these movement-step states (one per combat
    /// sample, the same position with different dice): its mean value and
    /// its ends. With `record`, a sampled self-play decision also records
    /// the fleets as the candidates of a decision of their own (cands.rs),
    /// so that the move head learns to value every fleet the search tries.
    fn best_movement(&self, starts: &[GameState], id: PlayerId, record: bool) -> Option<(GameAction, f64, Vec<GameState>)> {
        let mut best: Option<(GameAction, f64, Vec<GameState>)> = None;
        let mut which = usize::MAX;
        let options = self.movement_options(starts.first()?, id);
        let kinds = options.len();
        let record = record && kinds >= 2 && self.o.learned.is_some() && self.o.policy_top_k == 0 && cands::sample();
        // Each tried fleet's ends and their scores, for the record.
        let mut tried: Vec<(Vec<GameState>, Vec<f64>)> = Vec::new();
        for (k, option) in options.into_iter().enumerate() {
            let Some(ends) = starts.iter().map(|s| self.play_out_movement(s, id, &option)).collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            let scores = self.action_values(&ends.iter().collect::<Vec<_>>(), id);
            let score = mean_score(&scores);
            if record {
                tried.push((ends.clone(), scores));
            }
            if best.as_ref().is_none_or(|b| score > b.1) {
                best = Some((option, score, ends));
                which = k;
            }
        }
        if record && tried.len() >= 2 {
            self.record_fleets(starts.first()?, id, &tried);
        }
        if std::env::var_os("TURN_STATS").is_some() {
            eprintln!("turnstat {} options {} pick {}", if starts.len() > 1 { "contested" } else { "open" }, kinds, which);
        }
        best
    }

    /// Records the tried fleets as one decision's candidates: every end with
    /// its score, each fleet's mean as its candidate score, the best as both
    /// chosen and best.
    fn record_fleets(&self, start: &GameState, id: PlayerId, tried: &[(Vec<GameState>, Vec<f64>)]) {
        let ends: Vec<&GameState> = tried.iter().flat_map(|(e, _)| e.iter()).collect();
        let scores: Vec<f64> = tried.iter().flat_map(|(_, s)| s.iter().copied()).collect();
        let owner: Vec<i32> = tried.iter().enumerate().flat_map(|(k, (e, _))| std::iter::repeat_n(k as i32, e.len())).collect();
        let vp = self.o.weights.vp.abs().max(1e-9);
        let cand_scores: Vec<f32> = tried.iter().map(|(_, s)| (mean_score(s) / vp) as f32).collect();
        let best = (0..cand_scores.len()).max_by(|&a, &b| cand_scores[a].total_cmp(&cand_scores[b])).unwrap_or(0) as i32;
        cands::record_extra(cands::Decision {
            seat: id,
            round: start.round,
            ply: 0,
            rows: self.candidate_rows(&ends, &scores, &owner, id),
            cand_scores,
            chosen: best,
            best,
        });
    }

    /// A tactical candidate valued with its movement searched: the score and ends.
    pub(super) fn searched_tactical(&self, state: &GameState, id: PlayerId, target: SystemKey) -> Option<(f64, Vec<GameState>)> {
        let samples = if contested(state, id, target) { self.o.turn_samples.max(1) } else { 1 };
        let starts = (0..samples)
            .map(|sample| {
                let salt = target.wrapping_mul(31).wrapping_add(sample);
                let current = apply_action(
                    &reseeded(state, salt),
                    id,
                    &GameAction::ActivateSystem { system: target, influence: None },
                )
                .ok()?;
                self.to_movement(current, id)
            })
            .collect::<Option<Vec<_>>>()?;
        if !self.o.turn_single && self.movement_options(starts.first()?, id).len() < 2 {
            return None;
        }
        self.best_movement(&starts, id, true).map(|(_, score, ends)| (score, ends))
    }

    /// Real play's movement step under `turnSearch`: the same search from here.
    pub(super) fn searched_movement(&self, state: &GameState, id: PlayerId) -> Option<GameAction> {
        let target = state.tactical.as_ref()?.system;
        let samples = if contested(state, id, target) { self.o.turn_samples.max(1) } else { 1 };
        let starts: Vec<GameState> =
            (0..samples).map(|sample| reseeded(state, target.wrapping_mul(31).wrapping_add(sample))).collect();
        self.best_movement(&starts, id, false).map(|(movement, _, _)| movement)
    }

    /// Re-scores the top `turn_search` tactical candidates with their movement searched.
    pub(super) fn search_turns(&self, state: &GameState, id: PlayerId, candidates: &mut [Candidate]) {
        let before = Self::top(candidates);
        let mut leaders: Vec<usize> = (0..candidates.len())
            .filter(|&i| matches!(candidates[i].action, GameAction::ActivateSystem { .. }))
            .collect();
        leaders.sort_by(|&a, &b| sign(candidates[b].score - candidates[a].score));
        for i in leaders.into_iter().take(self.o.turn_search) {
            let GameAction::ActivateSystem { system, .. } = candidates[i].action else { continue };
            if let Some((score, mut ends)) = self.searched_tactical(state, id, system) {
                if std::env::var_os("TURN_STATS").is_some() {
                    eprintln!("turnscore {} {:.4}", i, score - candidates[i].score);
                }
                candidates[i].score = score;
                candidates[i].end = Some(ends.swap_remove(0));
            }
        }
        if std::env::var_os("TURN_STATS").is_some() {
            eprintln!("turnchoice {}", if Self::top(candidates) == before { "same" } else { "changed" });
        }
    }

    fn top(candidates: &[Candidate]) -> Option<usize> {
        (0..candidates.len()).max_by(|&a, &b| candidates[a].score.total_cmp(&candidates[b].score))
    }
}
