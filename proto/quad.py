"""Variant grounding loop: explores the kiro advisor's ideas on top of the cells-mode quadrant loop.

Knobs (all optional, default = the 7/10 baseline):
  overlap       float   cells overlap by this fraction of a cell on each side
  beam          int     1=argmax, 2=keep top-2 cells alive using first-token logprobs
  ctx_pad       float   send each cell crop padded by this fraction of a cell, with the cell
                        outline drawn, so neighbouring labels anchor the decision
  ensemble_from int     if >0: once region max side <= this value, fork 3 shifted-split variants
                        and take the median final point
  verify        str     None | "clef": when the chosen cell's probability is < verify_thr, ask
                        clef (systemone choice) for the cell and use its answer if confident
"""
import math
import os
import sys
import time
from concurrent.futures import ThreadPoolExecutor

from PIL import Image, ImageDraw

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import evren  # noqa: E402
from locate import _fit, build_cells_prompt  # noqa: E402

MODEL = "qwen3-vl-30b"


def split_cells(region, grid, overlap=0.0):
    x0, y0, x1, y1 = region
    w, h = x1 - x0, y1 - y0
    cw, ch = w / grid, h / grid
    ovx, ovy = overlap * cw, overlap * ch
    cells = []
    for r in range(grid):
        for c in range(grid):
            cx0 = max(x0, round(x0 + c * cw - ovx))
            cx1 = min(x1, round(x0 + (c + 1) * cw + ovx))
            cy0 = max(y0, round(y0 + r * ch - ovy))
            cy1 = min(y1, round(y0 + (r + 1) * ch + ovy))
            cells.append((cx0, cy0, cx1, cy1))
    return cells


def split_fractions(region, grid, fx, fy):
    """Split region with vertical line at fraction fx and horizontal line at fy (grid=2)."""
    x0, y0, x1, y1 = region
    w, h = x1 - x0, y1 - y0
    xm = round(x0 + w * fx)
    ym = round(y0 + h * fy)
    return [(x0, y0, xm, ym), (xm, y0, x1, ym), (x0, ym, xm, y1), (xm, ym, x1, y1)]


def cell_image(img, cell, ctx_pad=0.0, upscale=None):
    if ctx_pad <= 0:
        return _fit(img.crop(cell), upscale)
    W, H = img.size
    x0, y0, x1, y1 = cell
    padx = int((x1 - x0) * ctx_pad)
    pady = int((y1 - y0) * ctx_pad)
    bx0, by0, bx1, by1 = max(0, x0 - padx), max(0, y0 - pady), min(W, x1 + padx), min(H, y1 + pady)
    crop = img.crop((bx0, by0, bx1, by1)).convert("RGB")
    d = ImageDraw.Draw(crop)
    lw = max(2, int(min(crop.size) / 160))
    d.rectangle((x0 - bx0, y0 - by0, x1 - bx0 - 1, y1 - by0 - 1), outline=(255, 40, 40), width=lw)
    return _fit(crop, upscale)


DIGITS = {str(i): i for i in range(1, 10)}


def digit_probs(raw, grid):
    """Extract probabilities over cell numbers from first-token logprobs."""
    try:
        lp = raw["choices"][0]["logprobs"]["content"][0]
    except (KeyError, IndexError, TypeError):
        return {}
    probs = {}
    for cand in lp.get("top_logprobs") or []:
        tok = cand["token"].strip().rstrip(".,:")
        if tok in DIGITS and 1 <= DIGITS[tok] <= grid * grid:
            probs[DIGITS[tok]] = max(probs.get(DIGITS[tok], 0.0), math.exp(cand["logprob"]))
    tot = sum(probs.values())
    if tot > 0:
        probs = {k: v / tot for k, v in probs.items()}
    return probs


def ask_cells(model, target, grid, images, wording="element", cell_w=None, cell_h=None, logprobs=True):
    prompt = build_cells_prompt(target, grid, len(images), cell_w or 0, cell_h or 0, wording)
    extra = {"logprobs": True, "top_logprobs": 6} if logprobs else None
    r = evren.vlm(model, prompt, images, max_tokens=8, temperature=0.0, extra=extra)
    text = r["text"]
    ans = None
    for ch in text.strip():
        if ch.isdigit():
            v = int(ch)
            if 1 <= v <= grid * grid:
                ans = v
            break
    probs = digit_probs(r["raw"], grid) if logprobs else {}
    if ans is None and probs:
        ans = max(probs, key=probs.get)
    return {"ans": ans, "probs": probs, "latency": r["latency"], "text": text, "usage": r.get("usage", {})}


def clef_cells(model, target, grid, images, cache={}):
    n = grid * grid
    crit = {str(i + 1): f"row {i // grid + 1} col {i % grid + 1}" for i in range(n)}
    state = (f"Desktop screenshot cut into a {grid}x{grid} grid; you get {n} images, IMAGE 1..{n} in reading order "
             f"(row 1 = top, col 1 = left). Each image is one cell.")
    q = {"img": {"type": "choice",
                 "instructions": f"Which image shows the target element: {target}?", "criteria": crit}}
    d, dt = evren.systemone(model, state, q, images=[evren.img_b64(im) for im in images])
    a = d["answers"]["img"]
    return {"ans": int(a["choice"]), "probs": {int(k): v for k, v in a["probabilities"].items()},
            "latency": dt, "text": a["choice"]}


class Ctx:
    def __init__(self, verbose=False):
        self.calls = 0
        self.tokens = 0
        self.time_model = 0.0
        self.verbose = verbose

    def account(self, r):
        self.calls += 1
        self.time_model += r.get("latency", 0.0)
        u = r.get("usage", {})
        self.tokens += u.get("prompt_tokens", 0) + u.get("completion_tokens", 0)


def _run_single(img, target, region, grid, ctx, model=MODEL, upscale=None, max_side_stop=100,
                overlap=0.0, ctx_pad=0.0, beam=1, beam_second_min=0.08, verify=None,
                verify_thr=0.6, max_steps=16, trace=None):
    """Run the loop from `region` until max side <= max_side_stop. Returns list of finished
    candidates (region, score) best-first; score = sum log prob of chosen cells."""
    # candidate: (score, region)
    cands = [(0.0, region)]
    for step in range(max_steps):
        if all(max(c[1][2] - c[1][0], c[1][3] - c[1][1]) <= max_side_stop for c in cands):
            break
        new = []
        for score, reg in cands:
            if max(reg[2] - reg[0], reg[3] - reg[1]) <= max_side_stop:
                new.append((score, reg))
                continue
            cells = split_cells(reg, grid, overlap)
            images = [cell_image(img, c, ctx_pad, upscale) for c in cells]
            cw, ch = (reg[2] - reg[0]) / grid, (reg[3] - reg[1]) / grid
            r = ask_cells(model, target, grid, images, "element", int(cw), int(ch))
            ctx.account({"latency": r["latency"], "usage": r["usage"]})
            if trace is not None:
                trace.append({"step": step, "region": reg, "ans": r["ans"], "probs": r["probs"],
                              "text": r["text"]})
            if ctx.verbose:
                print(f"  step{step} reg={reg} -> {r['ans']} probs={ {k: round(v,2) for k,v in r['probs'].items()} }")
            probs = r["probs"]
            ans = r["ans"]
            if ans is None:
                continue
            # optional clef verification on a low-confidence choice
            if verify == "clef" and probs and probs.get(ans, 0.0) < verify_thr:
                cr = clef_cells("clef", target, grid, images)
                ctx.account({"latency": cr["latency"], "usage": {}})
                # trust clef only if it is confident and disagrees with the low-conf qwen pick
                if cr["probs"].get(cr["ans"], 0.0) > verify_thr:
                    if ctx.verbose:
                        print(f"    clef override: {ans} -> {cr['ans']} ({cr['latency']:.2f}s)")
                    ans = cr["ans"]
                    probs = cr["probs"]
            if beam > 1 and probs:
                ranked = sorted(probs.items(), key=lambda kv: -kv[1])
                choices = [ranked[0][0]]
                if len(ranked) > 1 and ranked[1][1] >= beam_second_min:
                    choices.append(ranked[1][0])
                for ch in choices[:beam]:
                    new.append((score + math.log(max(probs.get(ch, 1e-6), 1e-6)), cells[ch - 1]))
            else:
                new.append((score, cells[ans - 1]))
        # keep best `beam` candidates
        new.sort(key=lambda t: -t[0])
        # de-dup identical regions
        seen = set()
        cands = []
        for s, reg in new:
            if reg in seen:
                continue
            seen.add(reg)
            cands.append((s, reg))
            if len(cands) >= beam:
                break
    return cands


def locate_quad(img, target, grid=2, model=MODEL, upscale=1024, max_side_stop=100,
                overlap=0.0, ctx_pad=0.0, beam=1, ensemble_from=0, verify=None,
                verbose=False, max_steps=16, trace=None):
    t0 = time.time()
    ctx = Ctx(verbose=verbose)
    W, H = img.size
    region = (0, 0, W, H)
    if ensemble_from:
        # advance to the region(s) via normal beam loop until small enough, then fork
        # We reuse _run_single but need to stop at ensemble_from: easiest: run loop with stop at
        # max(max_side_stop, ensemble_from) then for each candidate run shifted variants.
        cands = _run_single(img, target, region, grid, ctx, model, upscale,
                            max_side_stop=max(max_side_stop, ensemble_from), overlap=overlap,
                            ctx_pad=ctx_pad, beam=beam, verify=verify, max_steps=max_steps, trace=trace)
        # for each candidate region, run 3 variants with split fractions and collect final points
        variants = [(0.5, 0.5), (0.25, 0.25), (0.75, 0.75)]
        points = []

        def run_variant(cand_res, frac):
            score, reg = cand_res
            if max(reg[2] - reg[0], reg[3] - reg[1]) <= max_side_stop:
                return (reg[0] + reg[2]) / 2, (reg[1] + reg[3]) / 2, score
            fx, fy = frac
            x0, y0, x1, y1 = reg
            w, h = x1 - x0, y1 - y0
            xm = round(x0 + w * fx)
            ym = round(y0 + h * fy)
            cells = [(x0, y0, xm, ym), (xm, y0, x1, ym), (x0, ym, xm, y1), (xm, ym, x1, y1)]
            images = [cell_image(img, c, ctx_pad, upscale) for c in cells]
            r = ask_cells(model, target, grid, images, "element", int(w / grid), int(h / grid))
            ctx.account({"latency": r["latency"], "usage": r["usage"]})
            if r["ans"] is None:
                return (reg[0] + reg[2]) / 2, (reg[1] + reg[3]) / 2, score
            sub = _run_single(img, target, cells[r["ans"] - 1], grid, ctx, model, upscale,
                              max_side_stop=max_side_stop, overlap=overlap, ctx_pad=ctx_pad,
                              beam=1, verify=verify, max_steps=max_steps, trace=trace)
            greg = sub[0][1]
            return (greg[0] + greg[2]) / 2, (greg[1] + greg[3]) / 2, score + sub[0][0]

        jobs = [(c, f) for c in cands for f in variants]
        with ThreadPoolExecutor(max_workers=len(jobs)) as ex:
            results = list(ex.map(lambda cf: run_variant(*cf), jobs))
        xs = sorted(p[0] for p in results)
        ys = sorted(p[1] for p in results)
        px, py = round(xs[len(xs) // 2]), round(ys[len(ys) // 2])
        return {"ok": True, "point": (px, py), "calls": ctx.calls, "time": time.time() - t0,
                "latency_model": ctx.time_model, "tokens": ctx.tokens, "variants": results}
    cands = _run_single(img, target, region, grid, ctx, model, upscale, max_side_stop=max_side_stop,
                        overlap=overlap, ctx_pad=ctx_pad, beam=beam, verify=verify,
                        max_steps=max_steps, trace=trace)
    if not cands:
        return {"ok": False, "reason": "no candidates", "calls": ctx.calls, "time": time.time() - t0}
    reg = cands[0][1]
    return {"ok": True, "point": ((reg[0] + reg[2]) // 2, (reg[1] + reg[3]) // 2), "region": reg,
            "calls": ctx.calls, "time": time.time() - t0, "latency_model": ctx.time_model,
            "tokens": ctx.tokens, "cands": [(round(s, 2), r) for s, r in cands]}
