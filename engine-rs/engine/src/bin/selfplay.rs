//! Self-play for training (engine-rs/TRAINING.md): plays arena games in
//! parallel and writes sampled positions as shards (engine-rs/learn/FORMAT.md).
//!
//!   cargo run --release --bin selfplay -- --bots scorer --games 2000 --first-seed 3000000
//!       --threads 10 --out engine-rs/learn/data/warm --sample-every 3 [--temperature 0.1]
//!       [--factions all|test] [--maps drafted|fixed] [--raw] [--first-shard N]
//!
//! `--first-shard N` resumes into a directory that already holds shards
//! 0..N-1 (games.jsonl is appended to; a killed run keeps every line written).
//! Every `--sample-every` moves, the position is encoded once for every seat
//! that is not eliminated (setup and finished phases skipped). `--temperature`
//! makes scorer bots sample their choices (see ScorerOptions::temperature).
//! Shards are zstd-compressed safetensors (`.safetensors.zst`) unless `--raw`.
//! `--policy` also records every action choice of a learned scorer seat
//! (all candidates evaluated) into `policy-NNNNN` shards (FORMAT.md, "Policy
//! shards"); it is not resumable with `--first-shard`.
//! `--cands P` records a fraction P of a learned scorer seat's action choices
//! with every candidate's simulated end positions into `cands-NNNNN` shards
//! (FORMAT.md, "Candidate shards"); not resumable with `--first-shard` either.
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use ti4_engine::actions::GameAction;
use ti4_engine::arena::arena::{play_game, schedule, ArenaOptions, FactionPool, GameJob, MapPool, DEFAULT_OPTIONS};
use ti4_engine::arena::bots::{bot_named, Bot};
use ti4_engine::bots::value::{evaluate, DEFAULT_WEIGHTS};
use ti4_engine::learn::encode::{encode_with, schema, seats_from, Encoded, Shared, P_MAX};
use ti4_engine::learn::cands::{self, CandBatch, CANDS_SHARD_SIZE};
use ti4_engine::learn::policy::{self, PolicyBatch, POLICY_SHARD_SIZE};
use ti4_engine::learn::shard::{Batch, Labels, SHARD_SIZE};
use ti4_engine::state::{GameState, Phase, PlayerId};

/// `bots.split(/,(?![^,:]*=)/)`: commas between bots, not inside settings.
fn split_bots(spec: &str) -> Vec<String> {
    let chars: Vec<char> = spec.chars().collect();
    let mut out = Vec::new();
    let mut current = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c == ',' {
            let rest: String = chars[i + 1..].iter().take_while(|&&c| c != ',' && c != ':').collect();
            let followed_by_eq = chars.get(i + 1 + rest.chars().count()) == Some(&'=') || rest.contains('=');
            if !followed_by_eq {
                out.push(std::mem::take(&mut current));
                continue;
            }
        }
        current.push(c);
    }
    out.push(current);
    out
}

/// The bot with exploration: `scorer` -> `scorer:temperature=τ`.
fn with_temperature(name: &str, temperature: f64) -> String {
    if temperature <= 0.0 || !(name.starts_with("scorer") || name.starts_with("hand") || name.starts_with("v4")) {
        return name.to_string();
    }
    if name.contains(':') {
        format!("{name},temperature={temperature}")
    } else {
        format!("{name}:temperature={temperature}")
    }
}

struct Sink {
    dir: PathBuf,
    compress: bool,
    state: Mutex<(Batch, usize)>,
    bytes: AtomicU64,
    positions: AtomicUsize,
}

impl Sink {
    fn path(&self, index: usize) -> PathBuf {
        let ext = if self.compress { "safetensors.zst" } else { "safetensors" };
        self.dir.join(format!("shard-{index:05}.{ext}"))
    }

    fn write(&self, batch: &Batch, index: usize) {
        let path = self.path(index);
        let written = batch.write(&path).unwrap_or_else(|e| panic!("Cannot write shard {}: {e}", path.display()));
        self.bytes.fetch_add(written, Ordering::SeqCst);
        self.positions.fetch_add(batch.n, Ordering::SeqCst);
    }

    /// Adds a game's positions, writing every full shard.
    fn push(&self, game: Batch) {
        let mut full: Vec<(Batch, usize)> = Vec::new();
        {
            let mut guard = self.state.lock().unwrap();
            let (pending, next) = &mut *guard;
            pending.extend_from(&game, 0, game.n);
            while pending.n >= SHARD_SIZE {
                let mut shard = Batch::with_capacity(SHARD_SIZE);
                shard.extend_from(pending, 0, SHARD_SIZE);
                let mut rest = Batch::with_capacity(pending.n - SHARD_SIZE);
                rest.extend_from(pending, SHARD_SIZE, pending.n);
                *pending = rest;
                full.push((shard, *next));
                *next += 1;
            }
        }
        for (shard, index) in full {
            self.write(&shard, index);
        }
    }

    fn finish(&self) {
        let mut guard = self.state.lock().unwrap();
        let (pending, next) = &mut *guard;
        if pending.n > 0 {
            let batch = std::mem::take(pending);
            self.write(&batch, *next);
            *next += 1;
        }
    }
}

/// Policy rows, written as `policy-NNNNN` shards.
struct PolicySink {
    dir: PathBuf,
    compress: bool,
    state: Mutex<(PolicyBatch, usize)>,
    rows: AtomicUsize,
    bytes: AtomicU64,
}

impl PolicySink {
    fn write(&self, batch: &PolicyBatch, index: usize) {
        let ext = if self.compress { "safetensors.zst" } else { "safetensors" };
        let path = self.dir.join(format!("policy-{index:05}.{ext}"));
        let written = batch.write(&path).unwrap_or_else(|e| panic!("Cannot write {}: {e}", path.display()));
        self.bytes.fetch_add(written, Ordering::SeqCst);
        self.rows.fetch_add(batch.n(), Ordering::SeqCst);
    }

    fn push(&self, game: PolicyBatch) {
        let mut full = Vec::new();
        {
            let mut guard = self.state.lock().unwrap();
            let (pending, next) = &mut *guard;
            pending.append(game);
            while pending.n() >= POLICY_SHARD_SIZE {
                full.push((pending.split_front(POLICY_SHARD_SIZE), *next));
                *next += 1;
            }
        }
        for (b, i) in full {
            self.write(&b, i);
        }
    }

    fn finish(&self) {
        let mut guard = self.state.lock().unwrap();
        let (pending, next) = &mut *guard;
        if pending.n() > 0 {
            let b = std::mem::take(pending);
            self.write(&b, *next);
            *next += 1;
        }
    }
}

/// Candidate rows, written as `cands-NNNNN` shards.
struct CandSink {
    dir: PathBuf,
    compress: bool,
    state: Mutex<(CandBatch, usize)>,
    rows: AtomicUsize,
    bytes: AtomicU64,
}

impl CandSink {
    fn write(&self, batch: &CandBatch, index: usize) {
        let ext = if self.compress { "safetensors.zst" } else { "safetensors" };
        let path = self.dir.join(format!("cands-{index:05}.{ext}"));
        let written = batch.write(&path).unwrap_or_else(|e| panic!("Cannot write {}: {e}", path.display()));
        self.bytes.fetch_add(written, Ordering::SeqCst);
        self.rows.fetch_add(batch.n(), Ordering::SeqCst);
    }

    fn push(&self, game: CandBatch) {
        let mut full = Vec::new();
        {
            let mut guard = self.state.lock().unwrap();
            let (pending, next) = &mut *guard;
            pending.append(game);
            while pending.n() >= CANDS_SHARD_SIZE {
                full.push((pending.split_front(CANDS_SHARD_SIZE), *next));
                *next += 1;
            }
        }
        for (b, i) in full {
            self.write(&b, i);
        }
    }

    fn finish(&self) {
        let mut guard = self.state.lock().unwrap();
        let (pending, next) = &mut *guard;
        if pending.n() > 0 {
            let b = std::mem::take(pending);
            self.write(&b, *next);
            *next += 1;
        }
    }
}

struct GameSummary {
    seed: i32,
    winner: Option<PlayerId>,
    rounds: i32,
    moves: usize,
    end: &'static str,
    positions: usize,
    vp: Vec<i32>,
    errors: usize,
}

fn play(
    job: &GameJob,
    options: &ArenaOptions,
    sample_every: usize,
    encode_ns: &AtomicU64,
    encoded: &AtomicUsize,
    record_policy: bool,
    cands_p: f64,
) -> (Batch, PolicyBatch, CandBatch, GameSummary) {
    // The playing bots' value functions: one per distinct bot in the lineup.
    let names: Vec<String> = {
        let mut v: Vec<String> = Vec::new();
        for n in &job.lineup {
            if !v.contains(n) {
                v.push(n.clone());
            }
        }
        v
    };
    let valuers: Vec<Box<dyn Bot>> = names.iter().map(|n| bot_named(n)).collect();
    let bot_of_seat: Vec<usize> = job.lineup.iter().map(|n| names.iter().position(|m| m == n).unwrap()).collect();

    let mut batch = Batch::with_capacity(1024);
    let mut scratch = Encoded::new();
    let mut seats_of_rows: Vec<PlayerId> = Vec::new();
    if record_policy {
        policy::start_recording();
    }
    if cands_p > 0.0 {
        cands::start_recording(cands_p, job.seed as u64);
    }
    let mut observe = |state: &GameState, moves: usize, _player: PlayerId, _action: &GameAction| {
        policy::note_ply(moves);
        cands::note_ply(moves);
        if moves % sample_every != 0 || matches!(state.phase, Phase::Setup | Phase::Finished) {
            return;
        }
        let ids: Vec<PlayerId> = state.seating.clone();
        let started = Instant::now();
        let shared = Shared::new(state);
        encode_ns.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        // value[bot][player], eval[player]
        let mut values: Vec<HashMap<PlayerId, f64>> = vec![HashMap::new(); valuers.len()];
        let mut evals: HashMap<PlayerId, f64> = HashMap::new();
        for &p in &ids {
            if state.players[&p].eliminated {
                continue;
            }
            evals.insert(p, evaluate(state, p, &DEFAULT_WEIGHTS));
        }
        for &me in &ids {
            if state.players[&me].eliminated {
                continue;
            }
            let b = bot_of_seat.get(me as usize).copied().unwrap_or(0);
            let learned = valuers[b].learned_net();
            if learned.is_none() && values[b].is_empty() {
                for &p in &ids {
                    if !state.players[&p].eliminated {
                        if let Some(v) = valuers[b].value_estimate(state, p) {
                            values[b].insert(p, v);
                        }
                    }
                }
            }
            let started = Instant::now();
            encode_with(state, me, &shared, &mut scratch);
            encode_ns.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
            encoded.fetch_add(1, Ordering::Relaxed);
            let seats = seats_from(state, me);
            let mut labels = Labels {
                game: job.seed,
                seat: me,
                ply: moves as i32,
                round: state.round,
                evaluate: evals[&me] as f32,
                ..Default::default()
            };
            if let Some(net) = learned {
                // The learned bot's own value: the network's shares, already
                // rotated like the encoding (index 0 = me). Eliminated seats
                // are zeroed as for scorer values.
                let out = net.evaluate(&scratch);
                for (k, p) in seats.order.iter().enumerate().take(P_MAX) {
                    labels.value_now[k] = if state.players[p].eliminated { 0.0 } else { out.value[k] };
                }
            } else {
                for (k, p) in seats.order.iter().enumerate().take(P_MAX) {
                    labels.value_now[k] = values[b].get(p).copied().unwrap_or(0.0) as f32;
                }
            }
            batch.push(&scratch, &labels);
            seats_of_rows.push(me);
        }
    };
    let result = play_game(job, options, Some(&mut observe));

    // Final labels, rotated per row.
    let n_players = result.seats.len();
    let final_vp: HashMap<PlayerId, f32> = result.seats.iter().map(|s| (s.seat, s.vp as f32)).collect();
    let total: f32 = final_vp.values().map(|v| v.max(0.0)).sum();
    let share = |p: PlayerId| -> f32 {
        match result.winner {
            Some(w) => (w == p) as i32 as f32,
            None if total > 0.0 => final_vp[&p].max(0.0) / total,
            None => 1.0 / n_players as f32,
        }
    };
    // Seating is fixed for the game: rotation from any seat is the same
    // permutation of `seating`. Recompute from the game's initial seating.
    let seating: Vec<PlayerId> = {
        let st = ti4_engine::arena::arena::initial_state(job, options);
        st.seating.clone()
    };
    for (row, &me) in seats_of_rows.iter().enumerate() {
        let start = seating.iter().position(|&p| p == me).unwrap();
        for k in 0..seating.len().min(P_MAX) {
            let p = seating[(start + k) % seating.len()];
            batch.final_vp[row * P_MAX + k] = final_vp[&p];
            batch.result[row * P_MAX + k] = share(p);
        }
    }
    let mut policy_rows = PolicyBatch::default();
    for d in policy::take_recorded() {
        let start = seating.iter().position(|&p| p == d.seat).unwrap();
        let mut labels = Labels { game: job.seed, seat: d.seat, ply: d.ply, round: d.round, ..Default::default() };
        for k in 0..seating.len().min(P_MAX) {
            let p = seating[(start + k) % seating.len()];
            labels.final_vp[k] = final_vp[&p];
            labels.result[k] = share(p);
        }
        policy_rows.push(&d, &labels);
    }
    let mut cand_rows = CandBatch::default();
    for d in cands::take_recorded() {
        let start = seating.iter().position(|&p| p == d.seat).unwrap();
        let mut labels = Labels { game: job.seed, seat: d.seat, ply: d.ply, round: d.round, ..Default::default() };
        for k in 0..seating.len().min(P_MAX) {
            let p = seating[(start + k) % seating.len()];
            labels.final_vp[k] = final_vp[&p];
            labels.result[k] = share(p);
        }
        cand_rows.push(&d, &labels);
    }
    let summary = GameSummary {
        seed: job.seed,
        winner: result.winner,
        rounds: result.rounds,
        moves: result.moves,
        end: result.end_reason.as_str(),
        positions: batch.n,
        vp: result.seats.iter().map(|s| s.vp).collect(),
        errors: result.errors.len(),
    };
    (batch, policy_rows, cand_rows, summary)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut bots = "scorer".to_string();
    let mut games = 1usize;
    let mut first = 1i32;
    let mut threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let mut out = PathBuf::from("learn/data/selfplay");
    let mut sample_every = 1usize;
    let mut temperature = 0.0f64;
    let mut compress = true;
    let mut first_shard = 0usize;
    let mut record_policy = false;
    let mut cands_p = 0.0f64;
    let mut options = ArenaOptions { factions: FactionPool::All, ..DEFAULT_OPTIONS };
    let mut i = 0;
    let value = |i: usize| args.get(i + 1).cloned().unwrap_or_else(|| panic!("{} needs a value", args[i]));
    while i < args.len() {
        match args[i].as_str() {
            "--bots" => bots = value(i),
            "--games" => games = value(i).parse().unwrap(),
            "--first-seed" => first = value(i).parse().unwrap(),
            "--threads" => threads = value(i).parse().unwrap(),
            "--out" => out = PathBuf::from(value(i)),
            "--sample-every" => sample_every = value(i).parse::<usize>().unwrap().max(1),
            "--temperature" => temperature = value(i).parse().unwrap(),
            "--factions" => {
                options.factions = if value(i) == "test" { FactionPool::Test } else { FactionPool::All };
            }
            "--maps" => options.maps = if value(i) == "fixed" { MapPool::Fixed } else { MapPool::Drafted },
            "--first-shard" => first_shard = value(i).parse().unwrap(),
            "--cands" => cands_p = value(i).parse().unwrap(),
            "--policy" => {
                record_policy = true;
                i += 1;
                continue;
            }
            "--raw" => {
                compress = false;
                i += 1;
                continue;
            }
            other => panic!("Unknown option {other}"),
        }
        i += 2;
    }
    let bot_names: Vec<String> = split_bots(&bots).iter().map(|b| with_temperature(b, temperature)).collect();
    // One game per seed: rotate the lineup with the seed rather than playing
    // every rotation of every seed.
    let jobs: Vec<GameJob> = (0..games)
        .map(|g| {
            let seed = first + g as i32;
            let mut all = schedule(&bot_names, &[seed]);
            let r = g % all.len();
            all.swap_remove(r)
        })
        .collect();
    std::fs::create_dir_all(&out).unwrap_or_else(|e| panic!("Cannot create {}: {e}", out.display()));
    let existing = std::fs::read_dir(&out).unwrap().filter_map(|e| e.ok()).any(|e| {
        e.file_name().to_string_lossy().starts_with("shard-")
    });
    if existing && first_shard == 0 {
        panic!("{} already holds shards; choose another --out, or resume with --first-shard", out.display());
    }
    if first_shard > 0
        && ["safetensors", "safetensors.zst"]
            .iter()
            .any(|ext| out.join(format!("shard-{first_shard:05}.{ext}")).exists())
    {
        panic!("shard {first_shard} already exists in {}", out.display());
    }
    let s = schema();
    println!(
        "{games} games of {bot_names:?} on {threads} threads, sampling every {sample_every} moves, into {} (F_sys {} F_pl {} F_obj {} F_g {})",
        out.display(),
        s.f_sys,
        s.f_pl,
        s.f_obj,
        s.f_g
    );

    let sink = Sink {
        dir: out.clone(),
        compress,
        state: Mutex::new((Batch::with_capacity(SHARD_SIZE), first_shard)),
        bytes: AtomicU64::new(0),
        positions: AtomicUsize::new(0),
    };
    let policy_sink = PolicySink {
        dir: out.clone(),
        compress,
        state: Mutex::new((PolicyBatch::default(), 0)),
        rows: AtomicUsize::new(0),
        bytes: AtomicU64::new(0),
    };
    let cand_sink = CandSink {
        dir: out.clone(),
        compress,
        state: Mutex::new((CandBatch::default(), 0)),
        rows: AtomicUsize::new(0),
        bytes: AtomicU64::new(0),
    };
    let encode_ns = AtomicU64::new(0);
    let encoded = AtomicUsize::new(0);
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let summaries: Mutex<Vec<GameSummary>> = Mutex::new(Vec::new());
    // One line per finished game, appended as games finish (and kept across
    // resumed runs). Its positions are in the shards once the next shard is
    // written; a killed run loses only the positions still pending.
    let games_path = out.join("games.jsonl");
    let games_file = Mutex::new(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&games_path)
            .unwrap_or_else(|e| panic!("Cannot open {}: {e}", games_path.display())),
    );
    let started = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..threads.max(1) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some(job) = jobs.get(i) else { break };
                let (batch, policy_rows, cand_rows, summary) =
                    play(job, &options, sample_every, &encode_ns, &encoded, record_policy, cands_p);
                sink.push(batch);
                if policy_rows.n() > 0 {
                    policy_sink.push(policy_rows);
                }
                if cand_rows.n() > 0 {
                    cand_sink.push(cand_rows);
                }
                {
                    let g = &summary;
                    let line = serde_json::json!({
                        "game": g.seed, "winner": g.winner, "rounds": g.rounds, "moves": g.moves,
                        "end": g.end, "positions": g.positions, "vp": g.vp, "errors": g.errors,
                    });
                    writeln!(games_file.lock().unwrap(), "{line}").expect("write games.jsonl");
                }
                summaries.lock().unwrap().push(summary);
                let d = done.fetch_add(1, Ordering::SeqCst) + 1;
                if d % 50 == 0 || d == jobs.len() {
                    let secs = started.elapsed().as_secs_f64();
                    println!(
                        "{d}/{} games, {:.1} games/s, {} positions encoded, {:.2} GB written, {:.0}s",
                        jobs.len(),
                        d as f64 / secs,
                        encoded.load(Ordering::Relaxed),
                        sink.bytes.load(Ordering::SeqCst) as f64 / 1e9,
                        secs
                    );
                }
            });
        }
    });
    sink.finish();
    policy_sink.finish();
    cand_sink.finish();
    let secs = started.elapsed().as_secs_f64();

    let mut summaries = summaries.into_inner().unwrap();
    summaries.sort_by_key(|g| g.seed);
    let positions = sink.positions.load(Ordering::SeqCst);
    let bytes = sink.bytes.load(Ordering::SeqCst);
    let n_encoded = encoded.load(Ordering::Relaxed).max(1);
    // What value_now holds for each bot's rows (FORMAT.md).
    let value_now: serde_json::Map<String, serde_json::Value> = bot_names
        .iter()
        .map(|n| {
            let kind = match bot_named(n).learned_net() {
                Some(net) => format!("learned:{}", net.name),
                None => "scorer".to_string(),
            };
            (n.clone(), serde_json::Value::String(kind))
        })
        .collect();
    let meta = serde_json::json!({
        "encoding_version": s.version,
        "bots": bot_names,
        "value_now": value_now,
        "games": games,
        "first_seed": first,
        "first_shard": first_shard,
        "sample_every": sample_every,
        "temperature": temperature,
        "factions": if options.factions == FactionPool::All { "all" } else { "test" },
        "maps": if options.maps == MapPool::Drafted { "drafted" } else { "fixed" },
        "compressed": compress,
        "shard_size": SHARD_SIZE,
        "positions": positions,
        "bytes": bytes,
        "seconds": secs,
        "policy_rows": policy_sink.rows.load(Ordering::SeqCst),
        "policy_bytes": policy_sink.bytes.load(Ordering::SeqCst),
        "cands": cands_p,
        "cand_rows": cand_sink.rows.load(Ordering::SeqCst),
        "cand_bytes": cand_sink.bytes.load(Ordering::SeqCst),
        "encode_us_per_position": encode_ns.load(Ordering::Relaxed) as f64 / 1000.0 / n_encoded as f64,
    });
    let meta_name = if first_shard == 0 { "meta.json".to_string() } else { format!("meta-from-shard-{first_shard:05}.json") };
    std::fs::write(out.join(meta_name), serde_json::to_string_pretty(&meta).unwrap() + "\n").unwrap();
    let wins = summaries.iter().filter(|g| g.winner.is_some()).count();
    println!(
        "done: {} games ({} won) in {:.0}s, {} positions in {} shards, {:.2} GB, encode {:.1} µs/position (one thread)",
        summaries.len(),
        wins,
        secs,
        positions,
        positions.div_ceil(SHARD_SIZE),
        bytes as f64 / 1e9,
        encode_ns.load(Ordering::Relaxed) as f64 / 1000.0 / n_encoded as f64
    );
}
