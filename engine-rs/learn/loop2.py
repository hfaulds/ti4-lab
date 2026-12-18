"""loop2: loop.py, plus the learned value's weight (netShare) can grow: a new
network that passes the gate is also tried at netShare + --share-step, and kept
at the higher weight if it passes there too.

The gate is sequential (gate.py): paired games in batches of 50 seeds until a
test on the win difference per game decides, at most --gate-max-seeds. A
network no better than the best is kept about 2% of the time, one better by
0.07 wins per game about 78% (the fixed 150-seed gate kept 44% and 90%).

Expert-iteration loop (TRAINING.md "Loop"): self-play with the best network,
train the next network on a replay window, gate it against the best, repeat
until a deadline.

Each generation g:
  1. selfplay   — `--games` games, every seat the best bot (scorer with the
                  learned value blended in), a little exploration, into
                  learn/data/gen-NNN.
  2. train      — TD(lambda) targets over the window (the base dataset plus the
                  last `--window` generations), starting from the best
                  network's weights.
  3. scale      — measure learnedScale for the new network (`learned scale`).
  4. gate       — paired arena games, new against best, until the sequential
                  test accepts or rejects it.
  5. track      — a kept network also plays the old model (plain `scorer`).

Everything is appended to learn/loop.jsonl (one line per generation) and
learn/loop.log. Run from engine-rs/:

    learn/.venv/bin/python learn/loop.py --best warm-td --until 07:00
"""
import argparse
import datetime as dt
import json
import os
import re
import subprocess
import sys
import time

from gate import sprt

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)  # engine-rs
PY = os.path.join(HERE, ".venv", "bin", "python")
BIN = os.path.join(ROOT, "target", "release")


def log(msg):
    line = f"{dt.datetime.now():%H:%M:%S} {msg}"
    print(line, flush=True)
    with open(os.path.join(HERE, f"{ARGS.log_name}.log"), "a") as f:
        f.write(line + "\n")


def run(cmd, out=None):
    log("$ " + " ".join(cmd))
    t = time.time()
    p = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    if out:
        with open(out, "w") as f:
            f.write(p.stdout + p.stderr)
    if p.returncode != 0:
        raise RuntimeError(f"{cmd[0]} failed ({p.returncode}):\n{p.stdout[-2000:]}\n{p.stderr[-2000:]}")
    log(f"  done in {time.time() - t:.0f}s")
    return p.stdout


def bot(model, scale, share, temperature=0.0, extra=""):
    spec = f"scorer:learned={model},netShare={share},learnedScale={scale:.2f}"
    return spec + (f",temperature={temperature}" if temperature else "") + (f",{extra}" if extra else "")


def measure_scale(model):
    out = run([os.path.join(BIN, "learned"), "scale", "--model", model])
    m = re.search(r"matching medians: ([0-9.]+)", out)
    return float(m.group(1)) if m else 25.0


def arena(a, b, seeds, first_seed, out):
    run([os.path.join(BIN, "arena"), "--bots", f"{a},{b}", "--seeds", str(seeds), "--first-seed", str(first_seed),
         "--threads", str(ARGS.threads), "--quiet", "--out", out])
    res = run([PY, os.path.join(HERE, "compare.py"), out, a, b])
    m = re.search(r"win diff per game ([-+0-9.]+) ± ([0-9.]+)\s+VP per seat ([-+0-9.]+) ± ([0-9.]+)", res)
    w, wse, v, vse = map(float, m.groups())
    return {"win": w, "win_se": wse, "vp": v, "vp_se": vse}


def tied_ahead(r):
    """A gate that ran to the seed cap without a decision but finished ahead on both wins and VP."""
    return r["decision"] == "reject (max seeds)" and r["win"] > 0 and r["vp"] > 0


def deadline(spec):
    now = dt.datetime.now()
    h, m = map(int, spec.split(":"))
    d = now.replace(hour=h, minute=m, second=0, microsecond=0)
    return d if d > now else d + dt.timedelta(days=1)


ap = argparse.ArgumentParser()
ap.add_argument("--best", required=True, help="starting network (models/<name>)")
ap.add_argument("--until", default="07:00")
ap.add_argument("--start-gen", type=int, default=1)
ap.add_argument("--games", type=int, default=1200)
ap.add_argument("--sample-every", type=int, default=6)
ap.add_argument("--temperature", type=float, default=0.05, help="exploration in self-play, in VP")
ap.add_argument("--share", type=float, default=0.5, help="starting netShare of the learned value in the blend")
ap.add_argument("--share-step", type=float, default=0.1)
ap.add_argument("--share-max", type=float, default=0.9)
ap.add_argument("--log-name", default="loop2")
ap.add_argument("--prefix", default="gen", help="names of generations' data and models")
ap.add_argument("--win-discount", type=float, default=1.0)
ap.add_argument("--base", nargs="*", default=["learn/data/warm-sparse"], help="always in the replay window")
ap.add_argument("--window", type=int, default=4, help="generations in the replay window")
ap.add_argument("--gate-delta", type=float, default=0.05, help="win diff per game the gate tests for")
ap.add_argument("--gate-max-seeds", type=int, default=800)
ap.add_argument("--track-seeds", type=int, default=150)
ap.add_argument("--lr", type=float, default=1e-4)
ap.add_argument("--dropout", type=float, default=0.3)
ap.add_argument("--track-bot", default="scorer", help="what a kept network is tracked against")
ap.add_argument("--threads", type=int, default=10)
ap.add_argument("--teacher", help="also distil each generation from this model (train.py --teacher)")
ap.add_argument("--teacher-weight", type=float, default=0.5)
ap.add_argument("--extra", default="",
                help="bot options for each new network (and the best once one is kept), e.g. netCards=1,tradeNet=1")
ap.add_argument("--best-extra", default="", help="bot options for the starting best")
ap.add_argument("--selfplay-extra", default="", help="bot options added in self-play only, e.g. explorePicks=0.3")
ap.add_argument("--keep-ties", action="store_true",
                help="also keep a network whose gate runs to the seed cap ahead on both wins and VP")
ap.add_argument("--cands", type=float, default=0.0,
                help="also record this share of action choices' candidates in self-play (FORMAT.md, \"Candidate shards\")")
ARGS = ap.parse_args()

end = deadline(ARGS.until)
best = ARGS.best
best_scale = measure_scale(best)
best_extra = ARGS.best_extra
share = ARGS.share
gens = []  # generation data directories, oldest first
g = ARGS.start_gen
log(f"loop2: best {best} (learnedScale {best_scale:.1f}, netShare {share}), until {end:%H:%M}")
while True:
    t0 = time.time()
    rec = {"gen": g, "best_before": best, "share_before": share}
    try:
        # 1. self-play
        data = f"learn/data/{ARGS.prefix}-{g:03d}"
        run([os.path.join(BIN, "selfplay"), "--bots", bot(best, best_scale, share, ARGS.temperature, ",".join(x for x in (ARGS.extra, ARGS.selfplay_extra) if x)),
             "--games", str(ARGS.games), "--first-seed", str(4_000_000 + g * 10_000), "--threads", str(ARGS.threads),
             "--sample-every", str(ARGS.sample_every), "--out", data,
             *(["--cands", str(ARGS.cands)] if ARGS.cands else [])], out=os.path.join(HERE, f"logs/{ARGS.prefix}-{g:03d}.selfplay"))
        gens.append(data)
        if dt.datetime.now() >= end:
            log("deadline reached after self-play")
            break
        # 2. train
        name = f"{ARGS.prefix}-{g:03d}"
        window = ARGS.base + gens[-ARGS.window:]
        run([PY, os.path.join(HERE, "train.py"), "--name", name, "--data", *window, "--target", "td", "--lam", "0.7",
             "--epochs", "1", "--lr", str(ARGS.lr), "--dropout", str(ARGS.dropout), "--wd", "0.05", "--group", "32",
             "--init", os.path.join(HERE, "models", f"{best}.pt"),
             "--win-discount", str(ARGS.win_discount),
             *(["--teacher", ARGS.teacher, "--teacher-weight", str(ARGS.teacher_weight)] if ARGS.teacher else [])], out=os.path.join(HERE, f"logs/{name}.train"))
        with open(os.path.join(HERE, "models", f"{name}.json")) as f:
            rec["val"] = {k: v for k, v in json.load(f).get("best", {}).items() if not isinstance(v, (dict, list))}
        # 3. scale
        scale = measure_scale(name)
        rec["scale"] = scale
        # 4. gate: the new network at the current share; if it passes, also at share + step
        def gate(new_share, first_seed, tag):
            log(f"gate {name} at netShare {new_share} against {best}")
            return sprt(bot(name, scale, new_share, extra=ARGS.extra), bot(best, best_scale, share, extra=best_extra), first_seed,
                        os.path.join(HERE, f"logs/{name}.{tag}.jsonl"), delta=ARGS.gate_delta,
                        max_seeds=ARGS.gate_max_seeds, threads=ARGS.threads, log=log)
        rec["gate"] = gate(share, 5_000_000 + g * 1_000, "gate")
        kept = rec["gate"]["accept"] or (ARGS.keep_ties and tied_ahead(rec["gate"]))
        rec["kept"] = kept
        if kept:
            up = round(min(share + ARGS.share_step, ARGS.share_max), 3)
            if up > share:
                rec["gate_up"] = gate(up, 5_500_000 + g * 1_000, "gate-up")
                rec["share_up"] = up
            best, best_scale, best_extra = name, scale, ARGS.extra
            if rec.get("gate_up", {}).get("accept"):
                share = up
            # 5. track against the old model
            rec["vs_old"] = arena(bot(best, best_scale, share, extra=best_extra), ARGS.track_bot, ARGS.track_seeds,
                                  6_000_000 + g * 1_000, os.path.join(HERE, f"logs/{name}.old.jsonl"))
    except Exception as e:  # keep going: a failed generation is logged and skipped
        rec["error"] = str(e)[-1500:]
        log(f"generation {g} failed: {e}")
    rec["best_after"] = best
    rec["share_after"] = share
    rec["minutes"] = round((time.time() - t0) / 60, 1)
    with open(os.path.join(HERE, f"{ARGS.log_name}.jsonl"), "a") as f:
        f.write(json.dumps(rec) + "\n")
    log(f"gen {g}: {json.dumps(rec)}")
    g += 1
    if dt.datetime.now() >= end:
        break
log(f"loop2 finished; best {best} at netShare {share}")
