"""Train the move-score head on candidate shards (TRAINING.md, "Move score head").

  .venv/bin/python train_move.py --name mv-001 --init nC-008 --data data/cands-nC008

The head scores a candidate's end position for the deciding seat, in VP,
so that the bot can choose its action by the network alone, without
`evaluate` and the blend. It learns the recording bot's blended score of
each candidate (`cand_score`, which is the mean of its ends' `score`) up to
a constant per decision, since only differences between one decision's
candidates matter:

  move = MSE(centred head means, centred cand_score)
         + beta * CE(softmax(head means / tau), softmax(cand_score / tau))

over each decision's candidates, where a candidate's head mean is the mean
of the head over its ends. With --trunk-lr above 0 the whole network trains
too, and the value and vp heads are held to the recording network's outputs
on the same positions (value_now) so they stay as they were:

  loss = move + value_weight * (MSE(value, value_now) + 0.1 * MSE(vp, vp_init))

Reports on held-out decisions: how often the head's pick is the recorded
bot's best, and the regret (VP of the best candidate's score minus that of
the head's pick, by the recorded scores), beside the same for the value
head alone and for `evaluate` alone."""
import argparse
import json
import os
import time

import torch
import torch.nn.functional as F
from safetensors.torch import save_file

from cand_data import CandWindow, centred, per_candidate
from data import HERE, INPUTS
from model import SIZES, ValueNet, export_tensors
from train import device, load_schema, own_proj_from_schema


def heads(model, b, dev):
    t, _ = model.trunk_forward(*[b[k].to(dev, non_blocking=True) for k in INPUTS])
    return torch.softmax(model.value_head(t), -1), model.vp_head(t), model.move_score(t)


def move_loss(m, b, dev, tau, beta):
    """(loss, [ND, C] head means, [ND, C] targets, mask) for one batch."""
    dec, cand = b["dec"].to(dev), b["cand"].long().to(dev)
    nd, nc = int(dec.max()) + 1, int(cand.max()) + 1
    p, mask = per_candidate(m, dec, cand, nd, nc)
    t, _ = per_candidate(b["cand_score"].to(dev), dec, cand, nd, nc)
    pc, tc = centred(p, mask), centred(t, mask)
    mse = ((pc - tc) ** 2).sum() / mask.sum()
    neg = torch.finfo(p.dtype).min / 4
    logp = torch.log_softmax((p / tau).masked_fill(~mask, neg), -1)
    target = torch.softmax((t / tau).masked_fill(~mask, neg), -1)
    ce = -(target * logp.masked_fill(~mask, 0)).sum(-1).mean()
    return mse + beta * ce, p, t, mask, mse, ce


def picks(p, t, mask):
    """(agree, regret) sums of picking argmax p, judged by targets t."""
    neg = -1e9
    pick = p.masked_fill(~mask, neg).argmax(-1)
    tb = t.masked_fill(~mask, neg)
    best = tb.argmax(-1)
    r = torch.arange(len(p), device=p.device)
    return float((pick == best).sum()), float((tb[r, best] - t[r, pick]).sum())


def evaluate(model, win, dev, tau, beta):
    model.eval()
    tot, n = {}, 0
    add = lambda k, x: tot.__setitem__(k, tot.get(k, 0.0) + float(x))
    with torch.no_grad():
        for b in win.val_batches():
            v, vp, m = heads(model, b, dev)
            loss, p, t, mask, mse, ce = move_loss(m, b, dev, tau, beta)
            nd = len(p)
            n += nd
            add("loss", loss * nd)
            add("mse", mse * nd)
            add("ce", ce * nd)
            add("value_mse", F.mse_loss(v.cpu(), b["value_now"]) * nd)
            a, r = picks(p, t, mask)
            add("agree", a)
            add("regret", r)
            dec, cand = b["dec"].to(dev), b["cand"].long().to(dev)
            nc = p.shape[1]
            for name, x in (("value_only", b["value_now"][:, 0]), ("evaluate_only", b["evaluate"]),
                            ("network_now", v[:, 0].cpu())):
                q, _ = per_candidate(x.to(dev).float(), dec, cand, nd, nc)
                a, r = picks(q, t, mask)
                add(f"agree_{name}", a)
                add(f"regret_{name}", r)
            add("candidates", mask.sum())
    return {k: x / max(n, 1) for k, x in tot.items()} | {"decisions": n}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--name", required=True)
    ap.add_argument("--init", required=True, help="value model to start from (models/<init>.pt)")
    ap.add_argument("--data", nargs="+", required=True, help="candidate shard directories")
    ap.add_argument("--schema", default=os.path.join(HERE, "schema.json"))
    ap.add_argument("--epochs", type=int, default=4)
    ap.add_argument("--rows", type=int, default=1024, help="end positions per batch (whole decisions)")
    ap.add_argument("--move-hidden", type=int, default=64)
    ap.add_argument("--head-lr", type=float, default=1e-3)
    ap.add_argument("--trunk-lr", type=float, default=0.0, help="0 freezes everything but the move head")
    ap.add_argument("--tau", type=float, default=0.1, help="VP: softness of the listwise target")
    ap.add_argument("--beta", type=float, default=0.05, help="weight of the listwise term")
    ap.add_argument("--value-weight", type=float, default=1.0)
    ap.add_argument("--wd", type=float, default=0.0)
    ap.add_argument("--val-keep", type=float, default=0.15)
    ap.add_argument("--eval-every", type=int, default=0)
    a = ap.parse_args()

    dev = device()
    t0 = time.time()
    win = CandWindow(a.data, val_keep=a.val_keep)
    print(f"indexed {win.decisions} whole decisions in {len(win.paths)} shards; {int(win.val['_d'].max()) + 1} val "
          f"decisions ({len(win.val['score'])} rows); systems<={win.s_cap}, edges<={win.e_cap} in {time.time() - t0:.0f}s "
          f"on {dev}", flush=True)

    schema = load_schema(a.schema)
    dims = {k: win.val[x].shape[-1] for k, x in (("f_sys", "systems"), ("f_pl", "players"),
                                                   ("f_obj", "objectives"), ("f_g", "global"))}
    init = os.path.join(HERE, "models", f"{a.init}.pt")
    side = json.load(open(os.path.join(HERE, "models", f"{a.init}.json")))
    sizes = {k: v for k, v in side["dims"].items() if k in SIZES}
    model = ValueNet(**dims, own_proj=own_proj_from_schema(schema), move_hidden=a.move_hidden, **sizes)
    missing, unexpected = model.load_state_dict(torch.load(init)["model"], strict=False)
    assert all(k.startswith("move.") for k in missing) and not unexpected, (missing, unexpected)
    model.to(dev)
    frozen = None
    if a.trunk_lr > 0:
        # The starting network, to hold the vp head to (value_now holds the value head).
        frozen = ValueNet(**dims, own_proj=own_proj_from_schema(schema), **sizes)
        frozen.load_state_dict(torch.load(init)["model"])
        frozen.to(dev).eval()
        for p_ in frozen.parameters():
            p_.requires_grad_(False)
    head = list(model.move.parameters())
    rest = [p_ for n_, p_ in model.named_parameters() if not n_.startswith("move.")]
    for p_ in rest:
        p_.requires_grad_(a.trunk_lr > 0)
    groups = [dict(params=head, lr=a.head_lr)] + ([dict(params=rest, lr=a.trunk_lr)] if a.trunk_lr > 0 else [])
    opt = torch.optim.AdamW(groups, weight_decay=a.wd)
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, a.epochs)

    m0 = evaluate(model, win, dev, a.tau, a.beta)
    print("before", json.dumps({k: round(v, 4) for k, v in m0.items()}), flush=True)
    ckpt = os.path.join(HERE, "models", f"{a.name}.pt")
    history, best = [], None

    def keep_best(m, where):
        nonlocal best
        if best is None or m["regret"] < best["regret"]:
            best = dict(m, at=where)
            torch.save({"model": model.state_dict(), "at": where}, ckpt)

    for ep in range(a.epochs):
        model.train()
        if a.trunk_lr == 0:
            model.eval()  # no dropout in the frozen part
        t1 = time.time()
        tl, nb, nrows = torch.zeros((), device=dev), 0, 0
        for b in win.train_batches(a.rows, seed=ep):
            v, vp, m = heads(model, b, dev)
            loss, *_ = move_loss(m, b, dev, a.tau, a.beta)
            if frozen is not None:
                with torch.no_grad():
                    _, vp0 = frozen(*[b[k].to(dev) for k in INPUTS])
                loss = loss + a.value_weight * (F.mse_loss(v, b["value_now"].to(dev)) + 0.1 * F.mse_loss(vp, vp0))
            opt.zero_grad(set_to_none=True)
            loss.backward()
            opt.step()
            tl += loss.detach()
            nb += 1
            nrows += len(b["score"])
            if a.eval_every and nb % a.eval_every == 0:
                m_ = evaluate(model, win, dev, a.tau, a.beta)
                keep_best(m_, f"epoch {ep + 1} batch {nb}")
                model.train() if a.trunk_lr > 0 else model.eval()
                print(f"  epoch {ep + 1} batch {nb} train {tl.item() / nb:.4f} val mse {m_['mse']:.4f} "
                      f"agree {m_['agree']:.3f} regret {m_['regret']:.4f}", flush=True)
            elif nb % 200 == 0:
                print(f"  epoch {ep + 1} batch {nb} loss {tl.item() / nb:.4f} {nrows / (time.time() - t1):.0f} rows/s",
                      flush=True)
        sched.step()
        dt = time.time() - t1
        m_ = evaluate(model, win, dev, a.tau, a.beta)
        m_.update(epoch=ep + 1, train_loss=tl.item() / max(nb, 1), epoch_s=round(dt, 1))
        history.append(m_)
        keep_best(m_, f"epoch {ep + 1} end")
        print(json.dumps({k: round(v, 4) if isinstance(v, float) else v for k, v in m_.items()}), flush=True)

    model.load_state_dict(torch.load(ckpt)["model"])
    print("best", best["at"], f"regret {best['regret']:.4f} agree {best['agree']:.3f}")
    save_file(export_tensors(model), os.path.join(HERE, "models", f"{a.name}.safetensors"))
    out = dict(side, name=a.name, dims=model.dims, init=a.init, move_data=a.data, move_epochs=a.epochs,
               move_rows=a.rows, head_lr=a.head_lr, trunk_lr=a.trunk_lr, tau=a.tau, beta=a.beta,
               value_weight=a.value_weight, move_before=m0, move_best=best, move_history=history)
    with open(os.path.join(HERE, "models", f"{a.name}.json"), "w") as f:
        json.dump(out, f, indent=1)


if __name__ == "__main__":
    main()
