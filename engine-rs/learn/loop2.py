"""loop2: loop.py, plus the learned value's weight (netShare) can grow: each
generation's gate also tries the new network at netShare + --share-step, and keeps
whichever of the two candidates is ahead of the best by more VP per seat.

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
  4. gate       — paired arena games, new against best; kept only if it is
                  ahead on VP per seat and not behind on wins.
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


def bot(model, scale, share, temperature=0.0):
    spec = f"scorer:learned={model},netShare={share},learnedScale={scale:.2f}"
    return spec + (f",temperature={temperature}" if temperature else "")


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
ap.add_argument("--gate-seeds", type=int, default=150)
ap.add_argument("--track-seeds", type=int, default=150)
ap.add_argument("--lr", type=float, default=1e-4)
ap.add_argument("--threads", type=int, default=10)
ARGS = ap.parse_args()

end = deadline(ARGS.until)
best = ARGS.best
best_scale = measure_scale(best)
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
        run([os.path.join(BIN, "selfplay"), "--bots", bot(best, best_scale, share, ARGS.temperature),
             "--games", str(ARGS.games), "--first-seed", str(4_000_000 + g * 10_000), "--threads", str(ARGS.threads),
             "--sample-every", str(ARGS.sample_every), "--out", data], out=os.path.join(HERE, f"logs/{ARGS.prefix}-{g:03d}.selfplay"))
        gens.append(data)
        if dt.datetime.now() >= end:
            log("deadline reached after self-play")
            break
        # 2. train
        name = f"{ARGS.prefix}-{g:03d}"
        window = ARGS.base + gens[-ARGS.window:]
        run([PY, os.path.join(HERE, "train.py"), "--name", name, "--data", *window, "--target", "td", "--lam", "0.7",
             "--epochs", "1", "--lr", str(ARGS.lr), "--dropout", "0.3", "--wd", "0.05", "--group", "32",
             "--init", os.path.join(HERE, "models", f"{best}.pt"),
             "--win-discount", str(ARGS.win_discount)], out=os.path.join(HERE, f"logs/{name}.train"))
        with open(os.path.join(HERE, "models", f"{name}.json")) as f:
            rec["val"] = {k: v for k, v in json.load(f).get("best", {}).items() if not isinstance(v, (dict, list))}
        # 3. scale
        scale = measure_scale(name)
        rec["scale"] = scale
        # 4. gate: the new network at the current share, and at share + step
        rec["gate"] = arena(bot(name, scale, share), bot(best, best_scale, share), ARGS.gate_seeds,
                            5_000_000 + g * 1_000, os.path.join(HERE, f"logs/{name}.gate.jsonl"))
        options = [(rec["gate"], share)]
        up = round(min(share + ARGS.share_step, ARGS.share_max), 3)
        if up > share:
            rec["gate_up"] = arena(bot(name, scale, up), bot(best, best_scale, share), ARGS.gate_seeds,
                                   5_500_000 + g * 1_000, os.path.join(HERE, f"logs/{name}.gate-up.jsonl"))
            rec["share_up"] = up
            options.append((rec["gate_up"], up))
        passed = [(r, s_) for r, s_ in options if r["vp"] > 0 and r["win"] > -0.02]
        kept = bool(passed)
        rec["kept"] = kept
        if kept:
            r, share = max(passed, key=lambda o: o[0]["vp"])
            best, best_scale = name, scale
            # 5. track against the old model
            rec["vs_old"] = arena(bot(best, best_scale, share), "scorer", ARGS.track_seeds,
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
