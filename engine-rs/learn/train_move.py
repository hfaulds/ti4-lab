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
of the head over its ends.

With --td-weight w above 0 the target is not only the blend's: each
candidate's target becomes

  (1 - w) * cand_score + w * td_scale * q,
  q = the playing network's share for the candidate (value_now[0], mean
      over its ends), except for the candidate played, whose q is the
      decision's TD(lambda) return from the rest of the game (cand_data.py
      `td_returns`, data.py's rule, from the run's value shards).

So the head learns the network's own view of every candidate, corrected
by what happened after the one that was played.

With --td-mode advantage the blend stays the target of every candidate,
and the played one's gets its advantage added: what happened after it
compared with what the network expected of it,

  cand_score + w * td_scale * (return - q), for the played candidate only.

The listwise term then stays on the blend alone, so the noisy return
reaches the head only through the MSE.

With --rescore-share s and --rescore-scale k the blend is recomputed with
the --init network instead of the recording one, so a network that did not
play the games can get its own move head from them: each end's score
becomes s * k * value[0] + (1 - s) * evaluate / --rescore-vp (the scorer's
blend without plan or win bonus, in VP), and value_now becomes the init
network's shares. With --trunk-lr above 0 the whole network trains
too, and the value and vp heads are held to the recording network's outputs
on the same positions (value_now) so they stay as they were:

  loss = move + value_weight * (MSE(value, value_now) + 0.1 * MSE(vp, vp_init))

With --anchor DIRS (value shard directories; needs --rescore-share) each
step also takes --anchor-rows positions of every kind, not only the action
choice's ends, and fits the head to the frozen start network's blend on
them, with the batch's mean difference removed (the head's level is free):

  loss += anchor_weight * mean((d - mean(d))^2),  d = score - blend

so that the head can stand in for the blend in every decision (the
scorer's netOnly). --head-from M starts the head from model M's head on
--init's trunk.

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
from data import HERE, INPUTS, Window
from model import SIZES, ValueNet, export_tensors
from train import device, load_schema, own_proj_from_schema


def heads(model, b, dev):
    t, _ = model.trunk_forward(*[b[k].to(dev, non_blocking=True) for k in INPUTS])
    return torch.softmax(model.value_head(t), -1), model.vp_head(t), model.move_score(t)


def targets(b, dev, nd, nc, td_weight, td_scale, td_mode="mix"):
    """[ND, C] blend scores, the MSE's targets and the listwise term's
    (module docstring)."""
    dec, cand = b["dec"].to(dev), b["cand"].long().to(dev)
    blend, _ = per_candidate(b["cand_score"].to(dev), dec, cand, nd, nc)
    if not td_weight:
        return blend, blend, blend
    q, _ = per_candidate(b["value_now"][:, 0].to(dev), dec, cand, nd, nc)
    played, _ = per_candidate(b["chosen"].float().to(dev), dec, cand, nd, nc)
    td, _ = per_candidate(b["td"].nan_to_num(-1.0).to(dev), dec, cand, nd, nc)
    use = (played > 0.5) & (td >= 0)
    if td_mode == "advantage":
        return blend, blend + td_weight * td_scale * (td - q) * use, blend
    t = (1 - td_weight) * blend + td_weight * td_scale * torch.where(use, td, q)
    return blend, t, t


def move_loss(m, b, dev, tau, beta, td_weight=0.0, td_scale=17.9, td_mode="mix"):
    """(loss, [ND, C] head means, [ND, C] blend scores, mask, mse, ce) for
    one batch; mse and ce are against the training targets."""
    dec, cand = b["dec"].to(dev), b["cand"].long().to(dev)
    nd, nc = int(dec.max()) + 1, int(cand.max()) + 1
    p, mask = per_candidate(m, dec, cand, nd, nc)
    blend, t, tce = targets(b, dev, nd, nc, td_weight, td_scale, td_mode)
    pc, tc = centred(p, mask), centred(t, mask)
    mse = ((pc - tc) ** 2).sum() / mask.sum()
    neg = torch.finfo(p.dtype).min / 4
    logp = torch.log_softmax((p / tau).masked_fill(~mask, neg), -1)
    target = torch.softmax((tce / tau).masked_fill(~mask, neg), -1)
    ce = -(target * logp.masked_fill(~mask, 0)).sum(-1).mean()
    return mse + beta * ce, p, blend, mask, mse, ce


def picks(p, t, mask):
    """(agree, regret) sums of picking argmax p, judged by targets t."""
    neg = -1e9
    pick = p.masked_fill(~mask, neg).argmax(-1)
    tb = t.masked_fill(~mask, neg)
    best = tb.argmax(-1)
    r = torch.arange(len(p), device=p.device)
    return float((pick == best).sum()), float((tb[r, best] - t[r, pick]).sum())


def rescorer(net, share, scale, vp, dev):
    """A batch hook: the blend recomputed with `net` (module docstring)."""
    def prep(b):
        with torch.no_grad():
            v, _ = net(*[b[k].to(dev) for k in INPUTS])
        v = v.cpu()
        b["value_now"] = v
        b["cand_score"] = share * scale * v[:, 0] + (1 - share) * b["evaluate"] / vp
        return b
    return prep


def evaluate(model, win, dev, tau, beta, td_weight=0.0, td_scale=17.9, td_mode="mix", prep=lambda b: b):
    model.eval()
    tot, n = {}, 0
    add = lambda k, x: tot.__setitem__(k, tot.get(k, 0.0) + float(x))
    with torch.no_grad():
        for b in win.val_batches():
            b = prep(b)
            v, vp, m = heads(model, b, dev)
            loss, p, t, mask, mse, ce = move_loss(m, b, dev, tau, beta, td_weight, td_scale, td_mode)
            nd = len(p)
            if td_weight:
                # The played candidates' TD return minus the network's value
                # of them (shares): positive when the play turned out better.
                pl = (b["chosen"] > 0) & ~b["td"].isnan()
                add("td_minus_value", (b["td"][pl] - b["value_now"][pl, 0]).sum() * nd / max(int(pl.sum()), 1))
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
    ap.add_argument("--td-weight", type=float, default=0.0,
                    help="share of the target from the network's values and TD returns instead of the blend")
    ap.add_argument("--td-mode", choices=["mix", "advantage"], default="mix",
                    help="mix: the network's values replace the blend's by --td-weight; advantage: the played "
                         "candidate's advantage is added to the blend's")
    ap.add_argument("--rescore-share", type=float, help="recompute the blend with --init at this netShare")
    ap.add_argument("--rescore-scale", type=float, help="... and this learnedScale")
    ap.add_argument("--rescore-vp", type=float, default=19.0, help="... and weights.vp")
    ap.add_argument("--td-scale", type=float, default=17.9, help="VP per unit of result share in that target")
    ap.add_argument("--lam", type=float, default=0.7)
    ap.add_argument("--value-temp", type=float, default=40.0)
    ap.add_argument("--win-discount", type=float, default=0.85)
    ap.add_argument("--win-round", type=int, default=6)
    ap.add_argument("--wd", type=float, default=0.0)
    ap.add_argument("--val-keep", type=float, default=0.15)
    ap.add_argument("--eval-every", type=int, default=0)
    ap.add_argument("--anchor", nargs="*", default=[],
                    help="value shard directories: also fit the head to the blend on these positions (needs --rescore-share)")
    ap.add_argument("--anchor-weight", type=float, default=1.0)
    ap.add_argument("--head-from", help="start the move head from this model's (models/<name>.pt), on --init's trunk")
    ap.add_argument("--anchor-rows", type=int, default=512)
    a = ap.parse_args()

    dev = device()
    t0 = time.time()
    td = dict(lam=a.lam, value_temp=a.value_temp, win_discount=a.win_discount, win_round=a.win_round)
    win = CandWindow(a.data, val_keep=a.val_keep, td=td if a.td_weight else None)
    if win.td is not None:
        print(f"TD returns for {len(win.td)} of {len(win.total)} decisions", flush=True)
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
    if a.head_from:
        hf = torch.load(os.path.join(HERE, "models", f"{a.head_from}.pt"))["model"]
        model.move.load_state_dict({k[len("move."):]: v for k, v in hf.items() if k.startswith("move.")})
    model.to(dev)
    frozen = None
    if a.trunk_lr > 0 or a.rescore_share is not None:
        # The starting network, to hold the vp head to (value_now holds the
        # value head), and to rescore with.
        frozen = ValueNet(**dims, own_proj=own_proj_from_schema(schema), **sizes)
        frozen.load_state_dict({k: v for k, v in torch.load(init)["model"].items() if not k.startswith("move.")})
        frozen.to(dev).eval()
        for p_ in frozen.parameters():
            p_.requires_grad_(False)
    prep = (rescorer(frozen, a.rescore_share, a.rescore_scale, a.rescore_vp, dev)
            if a.rescore_share is not None else (lambda b: b))
    head = list(model.move.parameters())
    rest = [p_ for n_, p_ in model.named_parameters() if not n_.startswith("move.")]
    for p_ in rest:
        p_.requires_grad_(a.trunk_lr > 0)
    groups = [dict(params=head, lr=a.head_lr)] + ([dict(params=rest, lr=a.trunk_lr)] if a.trunk_lr > 0 else [])
    opt = torch.optim.AdamW(groups, weight_decay=a.wd)
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, a.epochs)

    awin, anchor_batches = None, None
    if a.anchor:
        # Positions of every kind (not only the action choice's ends), so that
        # the head also stands in for the blend in prompts, production and
        # card picks (the scorer's netOnly). Target: the blend by the frozen
        # starting network, absolute, in VP.
        assert a.rescore_share is not None, "--anchor needs --rescore-share/--rescore-scale"
        t2 = time.time()
        awin = Window(a.anchor, target="result", val_keep=0.05, evaluate=True)
        print(f"anchor: {awin.n} positions, {len(awin.val['target'])} val, in {time.time() - t2:.0f}s", flush=True)

        def anchor_stream():
            ep = 0
            while True:
                for b_ in awin.train_batches(a.anchor_rows, group=32, seed=1000 + ep):
                    yield b_
                ep += 1
        anchor_batches = anchor_stream()

    def anchor_target(b_):
        with torch.no_grad():
            v0, _ = frozen(*[b_[k].to(dev) for k in INPUTS])
        return a.rescore_share * a.rescore_scale * v0[:, 0] + (1 - a.rescore_share) * b_["evaluate"].to(dev) / a.rescore_vp

    def anchor_eval():
        if awin is None:
            return {}
        model.eval()
        sp = []
        with torch.no_grad():
            for b_ in awin.val_batches(2048):
                _, _, m_ = heads(model, b_, dev)
                tgt = anchor_target(b_)
                sp.append(m_ - tgt)
        d_ = torch.cat(sp)
        return {"anchor_mse": float(((d_ - d_.mean()) ** 2).mean()), "anchor_offset": float(d_.mean())}

    m0 = evaluate(model, win, dev, a.tau, a.beta, a.td_weight, a.td_scale, a.td_mode, prep)
    m0.update(anchor_eval())
    print("before", json.dumps({k: round(v, 4) for k, v in m0.items()}), flush=True)
    ckpt = os.path.join(HERE, "models", f"{a.name}.pt")
    history, best = [], None

    def keep_best(m, where):
        nonlocal best
        # Copying the blend: closest to it. With a TD target: lowest loss.
        key = "loss" if a.td_weight else "regret"
        if best is None or m[key] < best[key]:
            best = dict(m, at=where)
            torch.save({"model": model.state_dict(), "at": where}, ckpt)

    for ep in range(a.epochs):
        model.train()
        if a.trunk_lr == 0:
            model.eval()  # no dropout in the frozen part
        t1 = time.time()
        tl, nb, nrows = torch.zeros((), device=dev), 0, 0
        for b in win.train_batches(a.rows, seed=ep):
            b = prep(b)
            v, vp, m = heads(model, b, dev)
            loss, *_ = move_loss(m, b, dev, a.tau, a.beta, a.td_weight, a.td_scale, a.td_mode)
            if frozen is not None:
                with torch.no_grad():
                    _, vp0 = frozen(*[b[k].to(dev) for k in INPUTS])
                loss = loss + a.value_weight * (F.mse_loss(v, b["value_now"].to(dev)) + 0.1 * F.mse_loss(vp, vp0))
            if anchor_batches is not None:
                ab = next(anchor_batches)
                _, _, am = heads(model, ab, dev)
                d_ = am - anchor_target(ab)
                loss = loss + a.anchor_weight * ((d_ - d_.mean()) ** 2).mean()  # the head's level is free
            opt.zero_grad(set_to_none=True)
            loss.backward()
            opt.step()
            tl += loss.detach()
            nb += 1
            nrows += len(b["score"])
            if a.eval_every and nb % a.eval_every == 0:
                m_ = evaluate(model, win, dev, a.tau, a.beta, a.td_weight, a.td_scale, a.td_mode, prep)
                keep_best(m_, f"epoch {ep + 1} batch {nb}")
                model.train() if a.trunk_lr > 0 else model.eval()
                print(f"  epoch {ep + 1} batch {nb} train {tl.item() / nb:.4f} val mse {m_['mse']:.4f} "
                      f"agree {m_['agree']:.3f} regret {m_['regret']:.4f}", flush=True)
            elif nb % 200 == 0:
                print(f"  epoch {ep + 1} batch {nb} loss {tl.item() / nb:.4f} {nrows / (time.time() - t1):.0f} rows/s",
                      flush=True)
        sched.step()
        dt = time.time() - t1
        m_ = evaluate(model, win, dev, a.tau, a.beta, a.td_weight, a.td_scale, a.td_mode, prep)
        m_.update(anchor_eval())
        m_.update(epoch=ep + 1, train_loss=tl.item() / max(nb, 1), epoch_s=round(dt, 1))
        history.append(m_)
        keep_best(m_, f"epoch {ep + 1} end")
        print(json.dumps({k: round(v, 4) if isinstance(v, float) else v for k, v in m_.items()}), flush=True)

    model.load_state_dict(torch.load(ckpt)["model"])
    print("best", best["at"], f"regret {best['regret']:.4f} agree {best['agree']:.3f}")
    save_file(export_tensors(model), os.path.join(HERE, "models", f"{a.name}.safetensors"))
    out = dict(side, name=a.name, dims=model.dims, init=a.init, move_data=a.data, move_epochs=a.epochs,
               move_rows=a.rows, head_lr=a.head_lr, trunk_lr=a.trunk_lr, tau=a.tau, beta=a.beta,
               value_weight=a.value_weight, td_weight=a.td_weight, td_scale=a.td_scale, td_mode=a.td_mode,
               rescore=dict(share=a.rescore_share, scale=a.rescore_scale, vp=a.rescore_vp) if a.rescore_share is not None else None,
               anchor=dict(data=a.anchor, weight=a.anchor_weight, rows=a.anchor_rows) if a.anchor else None,
               head_from=a.head_from,
               td=td if a.td_weight else None, move_before=m0, move_best=best, move_history=history)
    with open(os.path.join(HERE, "models", f"{a.name}.json"), "w") as f:
        json.dump(out, f, indent=1)


if __name__ == "__main__":
    main()
