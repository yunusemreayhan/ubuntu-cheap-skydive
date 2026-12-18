"""Recursive quadrant (2x2 / 3x3) visual grounding prototype using EVREN qwen3-vl-30b.

Flow:
  screenshot -> ask "which numbered cell holds <target>?" on the current search region
             (with context padding dimmed) -> shrink region to that cell -> repeat until
             region is tiny -> click point = region center.

Only read-only image ops + HTTP model calls here; no mouse/keyboard yet.
"""
import argparse
import json
import os
import re
import sys
import time

from PIL import Image, ImageDraw, ImageFont

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import evren  # noqa: E402

FONT_BOLD = "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"
MODEL = "qwen3-vl-30b"


def _font(px):
    try:
        return ImageFont.truetype(FONT_BOLD, max(9, int(px)))
    except Exception:
        return ImageFont.load_default()


def render_region(img, region, grid, pad_frac=0.15, label_font_px=22, badge="corner"):
    """Return an RGBA crop showing the search `region` bright + grid lines + cell numbers,
    with a dimmed context pad around it. Also returns crop box (cx0, cy0, cx1, cy1)."""
    W, H = img.size
    x0, y0, x1, y1 = region
    w, h = x1 - x0, y1 - y0
    pad = max(12, int(max(w, h) * pad_frac))
    bx0, by0, bx1, by1 = max(0, x0 - pad), max(0, y0 - pad), min(W, x1 + pad), min(H, y1 + pad)
    base = img.crop((bx0, by0, bx1, by1)).convert("RGBA")
    cw, ch = base.size

    # dim the context pad outside the active region (keep region bright)
    mask = Image.new("L", (cw, ch), 0)
    md = ImageDraw.Draw(mask)
    md.rectangle((x0 - bx0, y0 - by0, x1 - bx0 - 1, y1 - by0 - 1), fill=255)
    dark = Image.new("RGBA", (cw, ch), (0, 0, 0, 255))
    dimmed = Image.blend(base, dark, 0.45)
    base = Image.composite(base, dimmed, mask)

    ov = Image.new("RGBA", (cw, ch), (0, 0, 0, 0))
    d = ImageDraw.Draw(ov)
    ox, oy = x0 - bx0, y0 - by0

    # grid lines (cyan, 2-3 px)
    lw = max(2, int(min(cw, ch) / 250))
    for i in range(1, grid):
        gx = ox + round(w * i / grid)
        gy = oy + round(h * i / grid)
        d.line((gx, oy, gx, oy + h), fill=(0, 255, 255, 235), width=lw)
        d.line((ox, gy, ox + w, gy), fill=(0, 255, 255, 235), width=lw)
    # active region border (red, thicker)
    bw = max(3, int(min(cw, ch) / 120))
    d.rectangle((ox, oy, ox + w - 1, oy + h - 1), outline=(255, 40, 40, 255), width=bw)

    # cell number badges at the top-left of each cell
    cwid, chei = w / grid, h / grid
    fpx = max(10, min(label_font_px, int(chei * 0.22), int(cwid * 0.28)))
    font = _font(fpx)
    n = 1
    for r in range(grid):
        for c in range(grid):
            cell_x0 = ox + c * cwid
            cell_y0 = oy + r * chei
            txt = str(n)
            tb = d.textbbox((0, 0), txt, font=font)
            tw, th = tb[2] - tb[0], tb[3] - tb[1]
            pad_b = max(2, fpx // 6)
            if badge == "center":
                bx = cell_x0 + cwid / 2 - tw / 2 - pad_b
                by = cell_y0 + chei / 2 - th / 2 - pad_b
            else:
                bx = cell_x0 + bw + pad_b
                by = cell_y0 + bw + pad_b
            d.rounded_rectangle((bx, by, bx + tw + 2 * pad_b, by + th + 2 * pad_b),
                                radius=max(2, fpx // 3), fill=(255, 235, 0, 235))
            d.text((bx + pad_b - tb[0], by + pad_b - tb[1]), txt, font=font, fill=(0, 0, 0, 255))
            n += 1

    out = Image.alpha_composite(base, ov).convert("RGB")
    return out, (bx0, by0, bx1, by1)


def cell_region(region, grid, idx):
    """idx: 1..grid*grid, reading order. Returns sub-rect (int)."""
    x0, y0, x1, y1 = region
    w, h = x1 - x0, y1 - y0
    r, c = divmod(idx - 1, grid)
    nx0 = x0 + round(w * c / grid)
    nx1 = x0 + round(w * (c + 1) / grid)
    ny0 = y0 + round(h * r / grid)
    ny1 = y0 + round(h * (r + 1) / grid)
    return (nx0, ny0, nx1, ny1)


def render_context(img, region, max_w=900):
    """Full-screen overview with the current search region outlined in red."""
    W, H = img.size
    scale = min(1.0, max_w / W)
    ov = img.resize((int(W * scale), int(H * scale)), Image.LANCZOS).convert("RGB")
    if region != (0, 0, W, H):
        d = ImageDraw.Draw(ov)
        x0, y0, x1, y1 = [int(v * scale) for v in region]
        d.rectangle((x0, y0, x1, y1), outline=(255, 40, 40), width=3)
    return ov


def build_prompt(target, grid, with_context, region, img_size):
    W, H = img_size
    x0, y0, x1, y1 = region
    cell_w = (x1 - x0) / grid
    cell_h = (y1 - y0) / grid
    parts = []
    if with_context:
        parts.append(f"Image 1 is the full {W}x{H} desktop screenshot; the red rectangle marks the current search area.")
        parts.append("Image 2 is that search area zoomed in.")
    else:
        parts.append("The image is a crop of a desktop screenshot.")
    parts.append(
        f"In the crop, the thick RED rectangle is the current search area "
        f"({x1 - x0}x{y1 - y0} px of the {W}x{H} screen, at x={x0}..{x1}, y={y0}..{y1}). "
        f"Everything outside it is dimmed context only. Cyan lines split the bright area into "
        f"{grid}x{grid} numbered cells (1..{grid * grid}, reading order left-to-right, top-to-bottom; "
        f"each cell is {cell_w:.0f}x{cell_h:.0f} screen px)."
    )
    parts.append(
        f"TARGET: {target}\n"
        f"Which numbered cell contains the CENTER of the target element? Look at the bright area only. "
        f"If the target is not visible in the bright area at all, answer 0."
    )
    parts.append("Reply with ONLY the single number (0 or the cell number).")
    return "\n".join(parts)


NUM_RE = re.compile(r"-?\d+")


def parse_choice(text, grid):
    t = text.strip()
    m = NUM_RE.search(t)
    if not m:
        return None
    v = int(m.group())
    if 0 <= v <= grid * grid:
        return v
    return None


POS_WORDS = {1: "top-left", 2: "top-right", 3: "bottom-left", 4: "bottom-right"}


def build_cells_prompt(target, grid, n_cells, cell_w, cell_h, wording="element"):
    """Prompt for the 'cells' mode: each grid cell is passed as a separate image."""
    names = []
    for i in range(n_cells):
        r, c = divmod(i, grid)
        names.append(f"IMAGE {i + 1}=row {r + 1} col {c + 1}")
    if wording == "center":
        q = "Which IMAGE number contains the CENTER of the target element? Only one image can be right."
    else:
        q = ("Which IMAGE number shows the target element? Only one image can be right. "
             "If the element is split across two images, pick the image that contains most of it.")
    return (
        f"You get {n_cells} images. Each one is a crop of ONE cell of a {grid}x{grid} grid cut out of a "
        f"desktop screenshot ({cell_w}x{cell_h} px per cell on screen, zero-based row/column).\n"
        + ", ".join(names) + ".\n"
        + f"TARGET: {target}\n"
        + q + " Reply with ONLY the single number (e.g. 2)."
    )


def _fit(im, long_side):
    """Resize crop so its longer side equals long_side (upscale small crops; never downscale)."""
    w, h = im.size
    m = max(w, h)
    if not long_side or m >= long_side:
        return im
    s = long_side / m
    return im.resize((max(1, round(w * s)), max(1, round(h * s))), Image.LANCZOS)


def locate(img, target, grid=2, model=MODEL, max_side_stop=24, max_steps=14,
           with_context=False, pad_frac=0.15, trace_dir=None, verbose=True, retries=1,
           mode="cells", upscale=None, wording="element", badge="corner", votes=1, vote_temp=0.3):
    """Find target on img. Returns dict with point, trace, timing, usage.

    mode="cells": each grid cell crop is sent as its own image (no overlay reading).
    mode="overlay": a single annotated crop with numbered cells (legacy).
    upscale: if set, cell crops are upscaled so their longer side is at least this many px.
    """
    W, H = img.size
    region = (0, 0, W, H)
    trace = []
    tokens = {"prompt": 0, "completion": 0}
    t_start = time.time()
    calls = 0
    answer = None
    for step in range(max_steps):
        if mode == "cells":
            cells = [cell_region(region, grid, i) for i in range(1, grid * grid + 1)]
            images = [_fit(img.crop(c), upscale) for c in cells]
            cell_w = (region[2] - region[0]) / grid
            cell_h = (region[3] - region[1]) / grid
            prompt = build_cells_prompt(target, grid, len(cells), int(cell_w), int(cell_h), wording)
            crop_box = cells[0]
            if trace_dir:
                os.makedirs(trace_dir, exist_ok=True)
                for i, im in enumerate(images, 1):
                    im.save(os.path.join(trace_dir, f"step{step:02d}_cell{i}.png"))
        else:
            crop, crop_box = render_region(img, region, grid, pad_frac=pad_frac, badge=badge)
            if upscale:
                crop = _fit(crop, upscale)
            prompt = build_prompt(target, grid, with_context, region, (W, H))
            images = ([render_context(img, region)] if with_context else []) + [crop]
            if trace_dir:
                os.makedirs(trace_dir, exist_ok=True)
                crop.save(os.path.join(trace_dir, f"step{step:02d}.png"))
        r = None
        if votes > 1 and mode == "cells":
            # self-consistency: sample `votes` times, plurality wins; ties broken by another sample
            tally = {}
            lat = 0.0
            for v in range(votes):
                rv = evren.vlm(model, prompt, images, max_tokens=8, temperature=vote_temp)
                calls += 1
                u = rv.get("usage", {})
                tokens["prompt"] += u.get("prompt_tokens", 0)
                tokens["completion"] += u.get("completion_tokens", 0)
                lat += rv["latency"]
                av = parse_choice(rv["text"], grid)
                if av and av != 0:
                    tally[av] = tally.get(av, 0) + 1
            r = rv
            r = {"text": f"{rv['text']} votes={tally}", "latency": lat / max(1, votes)}
            if tally:
                ranked = sorted(tally.items(), key=lambda kv: -kv[1])
                if len(ranked) == 1 or ranked[0][1] > ranked[1][1]:
                    answer = ranked[0][0]
                else:
                    break  # unresolved tie -> no valid answer
            else:
                answer = None
        else:
            for attempt in range(retries + 1):
                r = evren.vlm(model, prompt, images, max_tokens=8, temperature=0.0)
                calls += 1
                u = r.get("usage", {})
                tokens["prompt"] += u.get("prompt_tokens", 0)
                tokens["completion"] += u.get("completion_tokens", 0)
                answer = parse_choice(r["text"], grid)
                if mode == "cells" and answer == 0:
                    answer = None  # no "not visible" option in cells mode; ask again
                if answer is not None:
                    break
                prompt += f"\nInvalid reply {r['text']!r}. Reply with a single number 1-{grid * grid}."
        if verbose:
            print(f"  step {step}: region={region} size={region[2]-region[0]}x{region[3]-region[1]} "
                  f"reply={r['text']!r} -> {answer} ({r['latency']:.2f}s)")
        if answer is None:
            return {"ok": False, "reason": "no valid answer", "point": None, "trace": trace,
                    "calls": calls, "time": time.time() - t_start, "tokens": tokens}
        trace.append({"step": step, "region": region, "reply": r["text"], "answer": answer,
                      "latency": r["latency"], "crop_box": crop_box})
        if answer == 0:
            return {"ok": False, "reason": "model says target not visible", "point": None, "trace": trace,
                    "calls": calls, "time": time.time() - t_start, "tokens": tokens}
        region = cell_region(region, grid, answer)
        w, h = region[2] - region[0], region[3] - region[1]
        if max(w, h) <= max_side_stop:
            break
    px = (region[0] + region[2]) // 2
    py = (region[1] + region[3]) // 2
    return {"ok": True, "point": (px, py), "region": region, "trace": trace,
            "calls": calls, "time": time.time() - t_start, "tokens": tokens}


def save_marker(img, pt, path, box=None):
    im = img.copy().convert("RGB")
    d = ImageDraw.Draw(im)
    x, y = pt
    r = 14
    d.ellipse((x - r, y - r, x + r, y + r), outline=(255, 0, 0), width=4)
    d.line((x - r - 8, y, x + r + 8, y), fill=(255, 0, 0), width=2)
    d.line((x, y - r - 8, x, y + r + 8), fill=(255, 0, 0), width=2)
    if box:
        d.rectangle(box, outline=(0, 255, 0), width=2)
    im.save(path)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--image", required=True)
    ap.add_argument("--target", required=True)
    ap.add_argument("--grid", type=int, default=2)
    ap.add_argument("--model", default=MODEL)
    ap.add_argument("--context", action="store_true")
    ap.add_argument("--max-side", type=int, default=24)
    ap.add_argument("--max-steps", type=int, default=14)
    ap.add_argument("--pad", type=float, default=0.15)
    ap.add_argument("--trace-dir", default=None)
    ap.add_argument("--out", default=None)
    ap.add_argument("--gt", default=None, help="x,y ground truth point for error calc")
    ap.add_argument("--crop", action="store_true", help="save 220x220 crop around the point")
    ap.add_argument("--mode", choices=["cells", "overlay"], default="cells")
    a = ap.parse_args()
    img = Image.open(a.image).convert("RGB")
    t0 = time.time()
    res = locate(img, a.target, grid=a.grid, model=a.model, max_side_stop=a.max_side,
                 max_steps=a.max_steps, with_context=a.context, pad_frac=a.pad, trace_dir=a.trace_dir,
                 mode=a.mode)
    print(json.dumps({k: v for k, v in res.items() if k != "trace"}, default=str))
    if res["ok"]:
        pt = res["point"]
        print(f"POINT {pt}")
        if a.gt:
            gx, gy = [int(v) for v in a.gt.split(",")]
            err = ((pt[0] - gx) ** 2 + (pt[1] - gy) ** 2) ** 0.5
            print(f"GT ({gx},{gy}) error {err:.1f}px")
        out = a.out or (a.image + ".marked.png")
        save_marker(img, pt, out)
        print("marked:", out)
        if a.crop:
            x, y = pt
            c = img.crop((max(0, x - 110), max(0, y - 110), min(img.width, x + 110), min(img.height, y + 110)))
            c = c.resize((c.width * 2, c.height * 2), Image.LANCZOS)
            cp = out.replace(".marked.png", "") + ".crop.png"
            c.save(cp)
            print("crop:", cp)
    print(f"total {time.time() - t0:.2f}s")
    return 0 if res["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
