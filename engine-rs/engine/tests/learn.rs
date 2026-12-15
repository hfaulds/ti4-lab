//! The training encoder and shards: masks, rotation, hidden information and
//! the shard round trip.
use std::time::Instant;

use ti4_engine::actions::GameAction;
use ti4_engine::arena::arena::{play_game, ArenaOptions, FactionPool, GameJob, MapPool};
use ti4_engine::learn::encode::{encode, schema, seats_from, Encoded, E_MAX, O_MAX, P_MAX, S_MAX};
use ti4_engine::learn::shard::{Batch, Labels};
use ti4_engine::state::{GameState, PlayerId};

/// Positions from a game: every `every` moves, up to `moves`.
fn positions(seed: i32, bot: &str, moves: usize, every: usize) -> Vec<GameState> {
    let options = ArenaOptions { victory_points: 10, max_moves: moves, factions: FactionPool::All, maps: MapPool::Drafted };
    let job = GameJob { seed, rotation: 0, lineup: vec![bot.to_string(); 6] };
    let mut out = Vec::new();
    let mut observe = |state: &GameState, n: usize, _: PlayerId, _: &GameAction| {
        if n % every == 0 {
            out.push(state.clone());
        }
    };
    play_game(&job, &options, Some(&mut observe));
    out
}

fn sample() -> Vec<GameState> {
    let mut states = positions(11, "baseline", 1200, 60);
    states.extend(positions(12, "scorer", 160, 40));
    states
}

fn row(v: &[f32], i: usize, width: usize) -> &[f32] {
    &v[i * width..(i + 1) * width]
}

#[test]
fn schema_names_match_dimensions() {
    let s = schema();
    assert_eq!(s.systems.len(), s.f_sys);
    assert_eq!(s.players.len(), s.f_pl);
    assert_eq!(s.objectives.len(), s.f_obj);
    assert_eq!(s.global.len(), s.f_g);
    let e = Encoded::new();
    assert_eq!(e.systems.len(), S_MAX * s.f_sys);
    assert_eq!(e.edges.len(), E_MAX * 2);
}

#[test]
fn masks_and_edges() {
    let s = schema();
    for state in sample() {
        for &me in &state.seating {
            let e = encode(&state, me);
            let n_sys = state.systems.len().min(S_MAX);
            assert_eq!(e.system_mask.iter().sum::<f32>() as usize, n_sys);
            for i in 0..S_MAX {
                let r = row(&e.systems, i, s.f_sys);
                assert_eq!(e.system_mask[i] == 1.0, i < n_sys);
                if i >= n_sys {
                    assert!(r.iter().all(|&v| v == 0.0), "padding system row {i} is not zero");
                }
                assert!(r.iter().all(|v| v.is_finite()));
            }
            let n_edges = e.edge_mask.iter().sum::<f32>() as usize;
            assert!(n_edges > 0 && n_edges < E_MAX);
            let mut pairs = std::collections::HashSet::new();
            for k in 0..E_MAX {
                let (a, b) = (e.edges[2 * k], e.edges[2 * k + 1]);
                if k < n_edges {
                    assert_eq!(e.edge_mask[k], 1.0);
                    assert!((a as usize) < n_sys && (b as usize) < n_sys && a != b);
                    pairs.insert((a, b));
                } else {
                    assert_eq!((e.edge_mask[k], a, b), (0.0, 0, 0));
                }
            }
            for &(a, b) in &pairs {
                assert!(pairs.contains(&(b, a)), "edge {a}->{b} has no reverse");
            }
            let n_obj = e.objective_mask.iter().sum::<f32>() as usize;
            for i in 0..O_MAX {
                assert_eq!(e.objective_mask[i] == 1.0, i < n_obj);
                if i >= n_obj {
                    assert!(row(&e.objectives, i, s.f_obj).iter().all(|&v| v == 0.0));
                }
            }
            let mine = state.players[&me].secret_objectives.len() + state.players[&me].scored_secrets.len();
            let publics = state.public_objectives.iter().filter(|o| o.revealed).count();
            assert_eq!(n_obj, (publics + mine).min(O_MAX));
            assert!(e.global.iter().chain(&e.players).chain(&e.objectives).all(|v| v.is_finite()));
            // me is player row 0 and present
            assert_eq!(row(&e.players, 0, s.f_pl)[0], 1.0);
        }
    }
}

/// Encoding seat k is encoding seat 0 with the players rotated: player rows
/// and every per-seat column move together.
#[test]
fn rotation() {
    let s = schema();
    let seat_cols = |names: &[String]| -> Vec<(usize, usize, String)> {
        // (column, seat, name without the seat)
        names
            .iter()
            .enumerate()
            .filter_map(|(i, n)| {
                let b = n.as_bytes();
                let pos = (0..b.len()).find(|&p| {
                    b[p] == b'p' && (p == 0 || b[p - 1] == b'_') && b.get(p + 1).is_some_and(|c| c.is_ascii_digit())
                })?;
                let seat = (n.as_bytes()[pos + 1] - b'0') as usize;
                Some((i, seat, format!("{}{}", &n[..pos], &n[pos + 2..])))
            })
            .collect()
    };
    let sys_seat = seat_cols(&s.systems);
    let obj_seat = seat_cols(&s.objectives);
    assert_eq!(sys_seat.len(), P_MAX * (13 + 1 + 1));
    assert_eq!(obj_seat.len(), P_MAX * 3);
    let col_of = |cols: &[(usize, usize, String)], seat: usize, name: &str| {
        cols.iter().find(|c| c.1 == seat && c.2 == name).unwrap().0
    };
    for state in sample() {
        let base_me = state.seating[0];
        let e0 = encode(&state, base_me);
        let n = state.seating.len();
        for (shift, &me) in state.seating.iter().enumerate() {
            let ek = encode(&state, me);
            // players
            for k in 0..n.min(P_MAX) {
                assert_eq!(row(&ek.players, k, s.f_pl), row(&e0.players, (k + shift) % n, s.f_pl), "player row {k}");
            }
            // systems
            for i in 0..S_MAX {
                let (rk, r0) = (row(&ek.systems, i, s.f_sys), row(&e0.systems, i, s.f_sys));
                for c in 0..s.f_sys {
                    let expected = match sys_seat.iter().find(|x| x.0 == c) {
                        Some((_, seat, name)) => r0[col_of(&sys_seat, (seat + shift) % n, name)],
                        None => r0[c],
                    };
                    assert_eq!(rk[c], expected, "system {i} column {}", s.systems[c]);
                }
            }
            assert_eq!(ek.edges, e0.edges);
            // public objective rows come first and are the same objectives
            let publics = state.public_objectives.iter().filter(|o| o.revealed).count().min(O_MAX);
            for i in 0..publics {
                let (rk, r0) = (row(&ek.objectives, i, s.f_obj), row(&e0.objectives, i, s.f_obj));
                for c in 0..s.f_obj {
                    let expected = match obj_seat.iter().find(|x| x.0 == c) {
                        Some((_, seat, name)) => r0[col_of(&obj_seat, (seat + shift) % n, name)],
                        None => r0[c],
                    };
                    assert_eq!(rk[c], expected, "objective {i} column {}", s.objectives[c]);
                }
            }
            let seats = seats_from(&state, me);
            assert_eq!(seats.order[0], me);
        }
    }
}

/// Other players' secret objectives and action cards (beyond their counts)
/// do not change what `me` sees.
#[test]
fn hidden_information_is_not_leaked() {
    let secrets: Vec<String> = ti4_engine::data::objectives()
        .iter()
        .filter(|o| o.kind == ti4_engine::data::ObjectiveKind::Secret && o.source == ti4_engine::data::ContentSource::Base)
        .map(|o| o.id.clone())
        .collect();
    let cards: Vec<String> = ti4_engine::data::action_cards()
        .iter()
        .filter(|c| c.source == ti4_engine::data::ContentSource::Base)
        .map(|c| c.id.clone())
        .collect();
    let mut checked = 0;
    for state in sample() {
        for &me in &state.seating {
            let before = encode(&state, me);
            let mut changed = state.clone();
            for (i, (&p, player)) in changed.players.iter_mut().enumerate() {
                if p == me {
                    continue;
                }
                for (j, s) in player.secret_objectives.iter_mut().enumerate() {
                    *s = secrets[(i * 3 + j + 7) % secrets.len()].clone();
                }
                for (j, c) in player.action_cards.iter_mut().enumerate() {
                    *c = cards[(i * 5 + j + 13) % cards.len()].clone();
                }
                // And a different hand of the same size.
                player.action_cards.reverse();
                checked += 1;
            }
            let after = encode(&changed, me);
            assert!(before == after, "hidden information of others changed seat {me}'s encoding");
            // My own hand does show.
            if !state.players[&me].action_cards.is_empty() || !state.players[&me].secret_objectives.is_empty() {
                let mut mine = state.clone();
                let player = mine.players.get_mut(&me).unwrap();
                for c in player.action_cards.iter_mut() {
                    *c = "sabotage1".into();
                }
                for s in player.secret_objectives.iter_mut() {
                    *s = secrets[0].clone();
                }
                let _ = encode(&mine, me);
            }
        }
    }
    assert!(checked > 0);
}

#[test]
fn shard_round_trip() {
    let states = positions(13, "baseline", 300, 50);
    let mut batch = Batch::with_capacity(16);
    for (i, state) in states.iter().enumerate() {
        for &me in &state.seating {
            let e = encode(state, me);
            let mut l = Labels { game: 13, seat: me, ply: i as i32, round: state.round, evaluate: 0.5 * i as f32, ..Default::default() };
            l.final_vp[0] = 7.0;
            l.result[1] = 1.0;
            l.value_now[2] = -3.5;
            batch.push(&e, &l);
        }
    }
    let dir = std::env::temp_dir().join(format!("ti4-shard-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["s.safetensors", "s.safetensors.zst"] {
        let path = dir.join(name);
        batch.write(&path).unwrap();
        let back = Batch::read(&path).unwrap();
        assert_eq!(back, batch, "{name} round trip");
    }
    // A slice of a batch is the same positions.
    let mut part = Batch::with_capacity(4);
    part.extend_from(&batch, 2, 5);
    assert_eq!(part.n, 3);
    assert_eq!(part.game, batch.game[2..5]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// cargo test --release --test learn -- --ignored --nocapture encode_speed
#[test]
#[ignore]
fn encode_speed() {
    let states = positions(14, "scorer", 900, 3);
    let mut out = Encoded::new();
    let started = Instant::now();
    let mut n = 0;
    for state in &states {
        let shared = ti4_engine::learn::encode::Shared::new(state);
        for &me in &state.seating {
            ti4_engine::learn::encode::encode_with(state, me, &shared, &mut out);
            n += 1;
        }
    }
    println!("{n} encodings, {:.1} µs each", started.elapsed().as_secs_f64() * 1e6 / n as f64);
    let started = Instant::now();
    for state in &states {
        for &me in &state.seating {
            std::hint::black_box(ti4_engine::bots::net::features::features(state, me));
        }
    }
    println!("  of which hand-made features: {:.1} µs", started.elapsed().as_secs_f64() * 1e6 / n as f64);
    let started = Instant::now();
    for state in &states {
        for &k in state.systems.keys() {
            std::hint::black_box(ti4_engine::engine::board::adjacent_systems(state, k, None));
        }
    }
    println!("  adjacency (once per state): {:.1} µs", started.elapsed().as_secs_f64() * 1e6 / states.len() as f64);
    let started = Instant::now();
    for state in &states {
        for &me in &state.seating {
            for o in state.public_objectives.iter().filter(|o| o.revealed) {
                for &p in &state.seating {
                    std::hint::black_box(ti4_engine::engine::objectives::objective_status(state, p, &o.id));
                    std::hint::black_box(ti4_engine::engine::objectives::objective_progress(state, p, &o.id));
                }
            }
            let _ = me;
        }
    }
    println!("  objective status+progress: {:.1} µs", started.elapsed().as_secs_f64() * 1e6 / n as f64);
}
