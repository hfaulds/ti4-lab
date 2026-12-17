"""Train the value network on a replay window of shard directories.

  .venv/bin/python train.py --name warm-v1 --data data/warm --epochs 10

Loss = MSE(value, target) + 0.1 * MSE(vp, final_vp / 10): the vp head
predicts final VP divided by 10, so both terms are on a ~0..1 scale."""
import argparse
import json
import os
import time

import torch
import torch.nn.functional as F
from safetensors.torch import save_file

from data import HERE, INPUTS, Window
from model import SIZES, ValueNet, export_tensors



def load_schema(path):
    with open(path) as f:
        return json.load(f)


UNITS = ["carrier", "cruiser", "destroyer", "dreadnought", "fighter", "flagship", "warsun",
         "infantry", "mech", "pds", "spacedock"]


def own_proj_from_schema(schema):
    """[F_sys, 6]: for seat k, the columns p{k}_<unit>/d (every unit type,
    not damaged or command tokens) and planets_controlled_p{k}, each weighted
    by its divisor d so one unit or one planet counts 1. After the min(., 1)
    in the model, own[s, k] = 1 when seat k has anything in system s."""
    names = schema["systems"]
    m = torch.zeros(len(names), 6)
    for c, name in enumerate(names):
        base, _, div = name.partition("/")
        for k in range(6):
            if base in [f"p{k}_{u}" for u in UNITS] + [f"planets_controlled_p{k}"]:
                m[c, k] = float(div or 1)
    return m


def device():
    return torch.device("mps" if torch.backends.mps.is_available() else "cpu")


def forward(model, b, dev):
    return model(*[b[k].to(dev, non_blocking=True) for k in INPUTS])


def evaluate(model, win, dev, vp_col):
    """Validation loss; value MSE against the training target and against the
    game result; vp MAE (in VP); and accuracy of naming the eventual winner
    (argmax of value) by round, for positions whose game has a winner.
    Baselines: the current VP leader (ties go to the lowest seat index, i.e.
    `me`) and the scorer's own value (value_now as shares)."""
    model.eval()
    tot = dict(loss=0.0, vmse=0.0, vmse_result=0.0, scorer_mse_result=0.0, vpmae=0.0)
    n, by_round = 0, {}  # round -> [positions, net right, vp leader right, scorer right]
    with torch.no_grad():
        for b in win.val_batches():
            v, vp = (x.cpu() for x in forward(model, b, dev))
            k = len(v)
            vmse = F.mse_loss(v, b["target"]).item()
            tot["loss"] += (vmse + 0.1 * F.mse_loss(vp, b["final_vp"] / 10).item()) * k
            tot["vmse"] += vmse * k
            tot["vmse_result"] += F.mse_loss(v, b["result"]).item() * k
            tot["scorer_mse_result"] += F.mse_loss(b["scorer"], b["result"]).item() * k
            tot["vpmae"] += (vp * 10 - b["final_vp"]).abs().mean().item() * k
            n += k
            has = b["winner"] >= 0
            base = b["players"][:, :, vp_col].argmax(1)
            for r in b["round"][has].unique().tolist():
                sel = has & (b["round"] == r)
                d = by_round.setdefault(int(r), [0, 0, 0, 0])
                d[3] += int((b["scorer"].argmax(1)[sel] == b["winner"][sel]).sum())
                d[0] += int(sel.sum())
                d[1] += int((v.argmax(1)[sel] == b["winner"][sel]).sum())
                d[2] += int((base[sel] == b["winner"][sel]).sum())
    out = {k: x / max(n, 1) for k, x in tot.items()}
    hn = sum(d[0] for d in by_round.values()) or 1
    out["winner_acc"] = sum(d[1] for d in by_round.values()) / hn
    out["winner_acc_vp_leader"] = sum(d[2] for d in by_round.values()) / hn
    out["winner_acc_scorer"] = sum(d[3] for d in by_round.values()) / hn
    out["winner_acc_by_round"] = {r: dict(n=d[0], net=round(d[1] / d[0], 4), vp_leader=round(d[2] / d[0], 4),
                                          scorer=round(d[3] / d[0], 4))
                                  for r, d in sorted(by_round.items())}
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--name", required=True)
    ap.add_argument("--data", nargs="+", required=True, help="shard directories (the replay window), oldest first")
    ap.add_argument("--schema", default=os.path.join(HERE, "schema.json"))
    ap.add_argument("--target", choices=["result", "td"], default="td",
                    help="value target: game result (warm start on scorer data) or TD(lambda)")
    ap.add_argument("--epochs", type=int, default=10)
    ap.add_argument("--batch", type=int, default=1024)
    ap.add_argument("--lr", type=float, default=1e-3)
    ap.add_argument("--lam", type=float, default=0.7)
    ap.add_argument("--value-temp", type=float, default=40.0, help="value_now scale for TD bootstrap shares")
    ap.add_argument("--init", help="start from this checkpoint (.pt)")
    ap.add_argument("--max-shards", type=int)
    ap.add_argument("--dropout", type=float, default=0.0)
    ap.add_argument("--group", type=int, default=16, help="shards shuffled together per worker")
    ap.add_argument("--wd", type=float, default=0.0, help="decoupled weight decay (AdamW); 0 = plain Adam")
    ap.add_argument("--win-discount", type=float, default=1.0,
                    help="late wins count for less: result moves toward an even split by this factor per round past --win-round")
    ap.add_argument("--win-round", type=int, default=6)
    ap.add_argument("--eval-every", type=int, default=0, help="also validate every N batches")
    ap.add_argument("--val-keep", type=float, default=0.1,
                    help="share of validation games' positions kept for validation (lower it for large windows: memory)")
    ap.add_argument("--width", type=int, help="embedding width d (default 64, or --init's)")
    ap.add_argument("--rounds", type=int, help="message-passing rounds (default 3, or --init's)")
    ap.add_argument("--h1", type=int, help="first trunk layer (default 256, or --init's)")
    ap.add_argument("--h2", type=int, help="second trunk layer (default 128, or --init's)")
    ap.add_argument("--teacher", help="distil from this model (models/<name>.pt): also match its value and vp")
    ap.add_argument("--teacher-weight", type=float, default=0.5,
                    help="share of each loss that is matching the teacher rather than the targets")
    a = ap.parse_args()

    dev = device()
    t0 = time.time()
    win = Window(a.data, target=a.target, lam=a.lam, value_temp=a.value_temp, max_shards=a.max_shards,
                 win_discount=a.win_discount, win_round=a.win_round, val_keep=a.val_keep)
    n_val = int(win.is_val.sum())
    print(f"indexed {win.n} positions in {len(win.paths)} shards ({win.n - n_val} train, {n_val} val games' "
          f"positions, {len(win.val['target'])} val sampled; systems<={win.s_cap}, edges<={win.e_cap}) "
          f"in {time.time() - t0:.0f}s on {dev}", flush=True)

    schema = load_schema(a.schema)
    dims = {k: win.val[x].shape[-1] for k, x in (("f_sys", "systems"), ("f_pl", "players"),
                                                   ("f_obj", "objectives"), ("f_g", "global"))}
    sizes = {}
    if a.init:
        side = os.path.splitext(a.init)[0] + ".json"
        if os.path.exists(side):
            sizes = {k: v for k, v in json.load(open(side))["dims"].items() if k in SIZES}
    for k, v in (("d", a.width), ("rounds", a.rounds), ("h1", a.h1), ("h2", a.h2)):
        if v:
            sizes[k] = v
    model = ValueNet(**dims, own_proj=own_proj_from_schema(schema), dropout=a.dropout, **sizes)
    print(f"sizes {model.dims}; {sum(p.numel() for p in model.parameters())} parameters", flush=True)
    if a.init:
        model.load_state_dict(torch.load(a.init)["model"])
    else:
        for name, (shift, scale) in win.fit_norm().items():
            getattr(model, f"norm_{name}_shift").copy_(shift)
            getattr(model, f"norm_{name}_scale").copy_(scale)
    model.to(dev)
    teacher, tw = None, a.teacher_weight if a.teacher else 0.0
    if a.teacher:
        tpath = os.path.join(HERE, "models", f"{a.teacher}.pt")
        tsizes = {k: v for k, v in json.load(open(os.path.splitext(tpath)[0] + ".json"))["dims"].items() if k in SIZES}
        teacher = ValueNet(**dims, own_proj=own_proj_from_schema(schema), **tsizes)
        teacher.load_state_dict(torch.load(tpath)["model"])
        teacher.to(dev).eval()
        for p_ in teacher.parameters():
            p_.requires_grad_(False)
        print(f"teacher {a.teacher} {teacher.dims}, weight {tw}", flush=True)
    vp_col = schema["players"].index("vp/10")
    opt = torch.optim.AdamW(model.parameters(), lr=a.lr, weight_decay=a.wd)
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, a.epochs)

    os.makedirs(os.path.join(HERE, "models"), exist_ok=True)
    history, best = [], None
    ckpt = os.path.join(HERE, "models", f"{a.name}.pt")

    def keep_best(m, where):
        """Early stopping: the checkpoint kept is the best by validation loss."""
        nonlocal best
        if best is None or m["loss"] < best["loss"]:
            best = dict(m, at=where)
            torch.save({"model": model.state_dict(), "at": where}, ckpt)
    for ep in range(a.epochs):
        model.train()
        t1 = time.time()
        tl, nb = torch.zeros((), device=dev), 0
        for b in win.train_batches(a.batch, group=a.group, seed=ep):
            v, vp = forward(model, b, dev)
            loss = F.mse_loss(v, b["target"].to(dev)) + 0.1 * F.mse_loss(vp, b["final_vp"].to(dev) / 10)
            if teacher is not None:
                with torch.no_grad():
                    tv, tvp = forward(teacher, b, dev)
                loss = (1 - tw) * loss + tw * (F.mse_loss(v, tv) + 0.1 * F.mse_loss(vp, tvp))
            opt.zero_grad(set_to_none=True)
            loss.backward()
            opt.step()
            tl += loss.detach()
            nb += 1
            if a.eval_every and nb % a.eval_every == 0:
                m = evaluate(model, win, dev, vp_col)
                keep_best(m, f"epoch {ep + 1} batch {nb}")
                model.train()
                print(f"  epoch {ep + 1} batch {nb} train {tl.item() / nb:.4f} val vmse {m['vmse']:.4f} vs result {m['vmse_result']:.4f} "
                      f"vpmae {m['vpmae']:.2f} acc {m['winner_acc']:.3f}", flush=True)
            elif nb % 500 == 0:
                print(f"  epoch {ep + 1} batch {nb} loss {tl.item() / nb:.4f} {nb * a.batch / (time.time() - t1):.0f} pos/s",
                      flush=True)
        sched.step()
        dt = time.time() - t1
        m = evaluate(model, win, dev, vp_col)
        m.update(epoch=ep + 1, train_loss=tl.item() / max(nb, 1), epoch_s=round(dt, 1), pos_per_s=round(nb * a.batch / dt))
        history.append(m)
        keep_best(m, f"epoch {ep + 1} end")
        print(json.dumps({k: x for k, x in m.items() if k != "winner_acc_by_round"}), flush=True)

    model.load_state_dict(torch.load(ckpt)["model"])
    print("best", best["at"], json.dumps(best["winner_acc_by_round"]))
    save_file(export_tensors(model), os.path.join(HERE, "models", f"{a.name}.safetensors"))
    side = dict(name=a.name, arch="value-net-v1 (ARCH.md)", schema_version=schema["version"], dims=model.dims,
                data=a.data, target=a.target, positions=win.n, val_positions=len(win.val["target"]),
                epochs=a.epochs, batch=a.batch, lr=a.lr, wd=a.wd, lam=a.lam, value_temp=a.value_temp,
                win_discount=a.win_discount, win_round=a.win_round, teacher=a.teacher, teacher_weight=tw,
                dropout=a.dropout, best=best, history=history)
    with open(os.path.join(HERE, "models", f"{a.name}.json"), "w") as f:
        json.dump(side, f, indent=1)


if __name__ == "__main__":
    main()
