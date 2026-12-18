"""Single-image quadrant grounding: one upscaled crop per call, textual quadrant question.

Surprise from the experiments: asking qwen3-vl-30b "split this image into 4 quadrants
(1=TL,2=TR,3=BL,4=BR), which quadrant contains the target?" on ONE image was 10/10 at the
top level, while 4 separate cell images were not. This module does that recursively.
"""
import os
import sys
import time

import evren
from locate import _fit

MODEL = "qwen3-vl-30b"


def _prompt(target, region, img_size, grid=2):
    W, H = img_size
    x0, y0, x1, y1 = region
    names = []
    for i in range(grid * grid):
        r, c = divmod(i, grid)
        if grid == 2:
            names.append(["top-left", "top-right", "bottom-left", "bottom-right"][i])
        else:
            names.append(f"row {r + 1} col {c + 1}")
    return (f"The image is a crop of a {W}x{H} desktop screenshot: the region x={x0}..{x1}, y={y0}..{y1} "
            f"({x1 - x0}x{y1 - y0} px), scaled up to fill the image. "
            f"Split this crop into a {grid}x{grid} grid of equal quadrants: "
            + ", ".join(f"{i + 1}={n}" for i, n in enumerate(names)) + ".\n"
            f"TARGET: {target}\n"
            f"Which quadrant contains the center of the target element? "
            f"Reply with ONLY the single digit 1-{grid * grid}.")


def split_region(region, grid, idx):
    x0, y0, x1, y1 = region
    w, h = x1 - x0, y1 - y0
    r, c = divmod(idx - 1, grid)
    return (round(x0 + w * c / grid), round(y0 + h * r / grid),
            round(x0 + w * (c + 1) / grid), round(y0 + h * (r + 1) / grid))


def locate_single(img, target, model=MODEL, upscale=1024, grid=2, max_side_stop=100,
                  verbose=False, max_steps=20):
    t0 = time.time()
    W, H = img.size
    region = (0, 0, W, H)
    calls = 0
    lat = 0.0
    tok = 0
    trace = []
    for step in range(max_steps):
        w, h = region[2] - region[0], region[3] - region[1]
        if max(w, h) <= max_side_stop:
            break
        im = _fit(img.crop(region), upscale)
        prompt = _prompt(target, region, (W, H), grid)
        r = evren.vlm(model, prompt, [im], max_tokens=4, temperature=0.0)
        calls += 1
        lat += r["latency"]
        tok += r.get("usage", {}).get("prompt_tokens", 0) + r.get("usage", {}).get("completion_tokens", 0)
        ans = None
        for ch in r["text"].strip():
            if ch.isdigit():
                v = int(ch)
                if 1 <= v <= grid * grid:
                    ans = v
                break
        trace.append({"step": step, "region": region, "ans": ans, "text": r["text"]})
        if verbose:
            print(f"  step{step} reg={region} -> {ans} ({r['text']!r} {r['latency']:.2f}s)")
        if ans is None:
            return {"ok": False, "reason": f"no valid answer {r['text']!r}", "calls": calls,
                    "time": time.time() - t0, "trace": trace}
        region = split_region(region, grid, ans)
    pt = ((region[0] + region[2]) // 2, (region[1] + region[3]) // 2)
    return {"ok": True, "point": pt, "region": region, "calls": calls, "time": time.time() - t0,
            "latency_model": lat, "tokens": tok, "trace": trace}
