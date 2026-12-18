"""Hybrid grounding: binary (2-image) splits at coarse levels, 2x2 overlapping cells at fine levels.

- Binary split ("IMAGE 1=LEFT half, IMAGE 2=RIGHT half") is very reliable on the coarse screen
  (100% top-level decisions in our tests) where 4 images get confused by clutter.
- Fine levels are where border-splitting hurts, so we switch to 4 overlapping cell crops,
  which the VLM handles fine once each crop is a single button/word.
"""
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import evren  # noqa: E402
from binary import _prompt, split2  # noqa: E402
from locate import _fit, build_cells_prompt  # noqa: E402
from quad import cell_image, split_cells  # noqa: E402

MODEL = "qwen3-vl-30b"


def _parse(text, allowed):
    for ch in text.strip():
        if ch.isdigit():
            v = int(ch)
            return v if v in allowed else None
    return None


def locate_hybrid(img, target, model=MODEL, upscale=1024, switch_side=500, max_side_stop=100,
                  overlap=0.25, verbose=False, max_steps=20):
    t0 = time.time()
    W, H = img.size
    region = (0, 0, W, H)
    calls = 0
    lat = 0.0
    trace = []
    phase = "binary"
    for step in range(max_steps):
        w, h = region[2] - region[0], region[3] - region[1]
        if max(w, h) <= max_side_stop:
            break
        if phase == "binary" and max(w, h) > switch_side:
            axis = "v" if w >= h else "h"
            cells = split2(region, axis, 0.0)
            ims = [_fit(img.crop(c), upscale) for c in cells]
            prompt = _prompt(target, axis, region, (W, H))
            r = evren.vlm(model, prompt, ims, max_tokens=8, temperature=0.0)
            calls += 1
            lat += r["latency"]
            ans = _parse(r["text"], (1, 2))
            if ans is None:
                r = evren.vlm(model, prompt + "\nReply with ONLY the digit 1 or 2.", ims, max_tokens=8, temperature=0.0)
                calls += 1
                lat += r["latency"]
                ans = _parse(r["text"], (1, 2))
            trace.append({"step": step, "phase": "binary", "axis": axis, "region": region,
                          "ans": ans, "text": r["text"]})
            if verbose:
                print(f"  step{step} BIN {axis} reg={region} -> {ans} ({r['text']!r})")
            if ans is None:
                return {"ok": False, "reason": "no valid answer", "calls": calls, "time": time.time() - t0}
            region = cells[ans - 1]
            continue
        # fine phase: 2x2 overlapping cells mode
        phase = "cells"
        cells = split_cells(region, 2, overlap)
        ims = [cell_image(img, c, 0.0, upscale) for c in cells]
        cw, ch = (region[2] - region[0]) / 2, (region[3] - region[1]) / 2
        prompt = build_cells_prompt(target, 2, 4, int(cw), int(ch), "element")
        r = evren.vlm(model, prompt, ims, max_tokens=8, temperature=0.0)
        calls += 1
        lat += r["latency"]
        ans = _parse(r["text"], (1, 2, 3, 4))
        if ans is None:
            r = evren.vlm(model, prompt + "\nReply with ONLY the digit 1-4.", ims, max_tokens=8, temperature=0.0)
            calls += 1
            lat += r["latency"]
            ans = _parse(r["text"], (1, 2, 3, 4))
        trace.append({"step": step, "phase": "cells", "region": region, "ans": ans, "text": r["text"]})
        if verbose:
            print(f"  step{step} CEL reg={region} -> {ans} ({r['text']!r})")
        if ans is None:
            return {"ok": False, "reason": "no valid answer", "calls": calls, "time": time.time() - t0}
        region = cells[ans - 1]
    pt = ((region[0] + region[2]) // 2, (region[1] + region[3]) // 2)
    return {"ok": True, "point": pt, "region": region, "calls": calls, "time": time.time() - t0,
            "latency_model": lat, "trace": trace}


if __name__ == "__main__":
    import argparse

    from PIL import Image

    ap = argparse.ArgumentParser(description="Hybrid binary+overlapping-cells grounding")
    ap.add_argument("--image", required=True)
    ap.add_argument("--target", required=True)
    ap.add_argument("--switch-side", type=int, default=250)
    ap.add_argument("--max-side", type=int, default=100)
    ap.add_argument("--overlap", type=float, default=0.25)
    ap.add_argument("--upscale", type=int, default=1024)
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    im = Image.open(a.image).convert("RGB")
    res = locate_hybrid(im, a.target, upscale=a.upscale, switch_side=a.switch_side,
                        max_side_stop=a.max_side, overlap=a.overlap, verbose=a.v)
    print(res.get("point"), "calls", res.get("calls"), f"{res.get('time', 0):.2f}s")
