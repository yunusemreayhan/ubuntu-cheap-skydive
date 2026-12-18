"""Binary-split grounding: 2 images per call (halves along one axis), alternating axis.

Idea from the experiments: the VLM reads a 2-image "which half?" question almost perfectly,
while 4-image (2x2) splits fail on small nav links and sibling buttons.
"""
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import evren  # noqa: E402
from locate import _fit  # noqa: E402

MODEL = "qwen3-vl-30b"


def _prompt(target, axis, region, img_size):
    W, H = img_size
    x0, y0, x1, y1 = region
    if axis == "v":   # cut vertically -> left / right halves
        return (f"You get 2 images: IMAGE 1 = LEFT half, IMAGE 2 = RIGHT half of the search area "
                f"({x1 - x0}x{y1 - y0} px of a {W}x{H} desktop screenshot).\n"
                f"TARGET: {target}\n"
                f"Which IMAGE number contains the target element? Only one image can be right. "
                f"Reply with ONLY the single digit (1 or 2).")
    return (f"You get 2 images: IMAGE 1 = TOP half, IMAGE 2 = BOTTOM half of the search area "
            f"({x1 - x0}x{y1 - y0} px of a {W}x{H} desktop screenshot).\n"
            f"TARGET: {target}\n"
            f"Which IMAGE number contains the target element? Only one image can be right. "
            f"Reply with ONLY the single digit (1 or 2).")


def split2(region, axis, overlap=0.0):
    x0, y0, x1, y1 = region
    if axis == "v":
        w = x1 - x0
        xm = round(x0 + w / 2)
        ov = round(overlap * w / 2)
        return [(x0, y0, min(x1, xm + ov), y1), (max(x0, xm - ov), y0, x1, y1)]
    h = y1 - y0
    ym = round(y0 + h / 2)
    ov = round(overlap * h / 2)
    return [(x0, y0, x1, min(y1, ym + ov)), (x0, max(y0, ym - ov), x1, y1)]


def locate_binary(img, target, model=MODEL, upscale=1024, max_side_stop=100, overlap=0.0,
                  verbose=False, max_steps=20, first_axis=None):
    t0 = time.time()
    W, H = img.size
    region = (0, 0, W, H)
    calls = 0
    tok = 0
    lat = 0.0
    trace = []
    last_axis = None
    for step in range(max_steps):
        w, h = region[2] - region[0], region[3] - region[1]
        if max(w, h) <= max_side_stop:
            break
        # split the larger dimension (ties alternate to avoid always the same axis)
        if w > h:
            axis = "v"
        elif h > w:
            axis = "h"
        else:
            axis = first_axis or ("h" if last_axis == "v" else "v")
        cells = split2(region, axis, overlap)
        ims = [_fit(img.crop(c), upscale) for c in cells]
        prompt = _prompt(target, axis, region, (W, H))
        r = evren.vlm(model, prompt, ims, max_tokens=8, temperature=0.0)
        calls += 1
        lat += r["latency"]
        tok += r.get("usage", {}).get("prompt_tokens", 0) + r.get("usage", {}).get("completion_tokens", 0)
        ans = None
        for ch in r["text"].strip():
            if ch.isdigit():
                v = int(ch)
                if v in (1, 2):
                    ans = v
                break
        trace.append({"step": step, "axis": axis, "region": region, "ans": ans, "text": r["text"]})
        if verbose:
            print(f"  step{step} {axis} reg={region} -> {ans} ({r['text']!r} {r['latency']:.2f}s)")
        if ans is None:
            # retry once with a stricter reminder
            r = evren.vlm(model, prompt + "\nReply with ONLY the digit 1 or 2.", ims, max_tokens=8, temperature=0.0)
            calls += 1
            lat += r["latency"]
            for ch in r["text"].strip():
                if ch.isdigit() and int(ch) in (1, 2):
                    ans = int(ch)
                    break
            if ans is None:
                return {"ok": False, "reason": f"no valid answer: {r['text']!r}", "point": None,
                        "calls": calls, "time": time.time() - t0, "trace": trace}
            trace[-1]["ans"] = ans
        region = cells[ans - 1]
        last_axis = axis
    pt = ((region[0] + region[2]) // 2, (region[1] + region[3]) // 2)
    return {"ok": True, "point": pt, "region": region, "calls": calls, "time": time.time() - t0,
            "latency_model": lat, "tokens": tok, "trace": trace}
