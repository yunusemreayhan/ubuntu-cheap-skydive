"""Iterative visual feedback loop: guess a point, draw a coloured crosshair, ask the model
for a pixel offset, move the marker, repeat until the model says OK.

The model sees: the screenshot with the current marker (colour+number) drawn on it.
We keep a list of previous attempts and tell the model "red #1 was at (x,y), it is the
current one is yellow #2 at (x,y); give dx,dy in screenshot pixels to move it onto the
centre of the target, or reply OK if it is already on target".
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

COLORS = [
    ("red", (255, 40, 40)),
    ("yellow", (255, 220, 0)),
    ("green", (0, 220, 80)),
    ("cyan", (0, 220, 255)),
    ("magenta", (255, 0, 220)),
    ("orange", (255, 140, 0)),
    ("blue", (40, 90, 255)),
]
FONT = "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"


def draw_marker(img, pt, color_name, color, idx, max_w=1536):
    """Draw a crosshair on the full screenshot, downscale to max_w, return (view, scale)."""
    W, H = img.size
    im = img.copy()
    d = ImageDraw.Draw(im)
    x, y = pt
    r = 22
    d.ellipse((x - r, y - r, x + r, y + r), outline=color, width=8)
    d.line((x - r - 30, y, x + r + 30, y), fill=color, width=5)
    d.line((x, y - r - 30, x, y + r + 30), fill=color, width=5)
    if max_w and W > max_w:
        s = max_w / W
        im = im.resize((max_w, round(H * s)), Image.LANCZOS)
    else:
        s = 1.0
    return im, s


def ask_offset(model, target, crop, scale, pt, history, img_size):
    W, H = img_size
    vw, vh = crop.size
    hist_lines = []
    for h in history:
        hist_lines.append(f"- attempt #{h['i']} ({h['color']}) at screenshot ({h['x']},{h['y']}): model said dx={h['dx']}, dy={h['dy']}"
                          + (" (OK)" if h.get("ok") else ""))
    hist = "\n".join(hist_lines) if hist_lines else "(this is the first attempt)"
    prompt = (
        f"This is a {W}x{H} desktop screenshot, downscaled to {vw}x{vh}. A coloured crosshair marks a guess at "
        f"screenshot pixel ({pt[0]},{pt[1]}).\n"
        f"TARGET: {target}\n"
        "Look at where the centre of the target is relative to the crosshair. "
        f"Reply with the offset in ORIGINAL SCREENSHOT pixels ({W}x{H} space) to move the crosshair onto the "
        "CENTRE of the target, as: dx=<int> dy=<int>   (dx>0 means move right, dy>0 means move down). "
        "If the crosshair is already on the target centre (within a few pixels), reply exactly: OK\n"
        f"Previous attempts:\n{hist}\n"
        "Reply with only 'OK' or 'dx=<int> dy=<int>'."
    )
    r = evren.vlm(model, prompt, [crop], max_tokens=24, temperature=0.0)
    text = r["text"]
    if re.search(r"\bOK\b", text, re.I) and "dx" not in text:
        return {"ok": True, "dx": 0, "dy": 0, "text": text, "latency": r["latency"]}
    mx = re.search(r"dx\s*[=:]?\s*(-?\d+)", text)
    my = re.search(r"dy\s*[=:]?\s*(-?\d+)", text)
    if mx and my:
        return {"ok": False, "dx": int(mx.group(1)), "dy": int(my.group(1)), "text": text, "latency": r["latency"]}
    return {"ok": False, "dx": None, "dy": None, "text": text, "latency": r["latency"]}


def locate_feedback(img, target, model="qwen3-vl-30b", start=None, max_iter=6, crop_size=None,
                    clamp=200, verbose=True, trace_dir=None, max_w=1536):
    W, H = img.size
    pt = start or (W // 2, H // 2)
    history = []
    t0 = time.time()
    calls = 0
    for i in range(1, max_iter + 1):
        color_name, color = COLORS[(i - 1) % len(COLORS)]
        crop, scale = draw_marker(img, pt, color_name, color, i, max_w)
        if trace_dir:
            os.makedirs(trace_dir, exist_ok=True)
            crop.save(os.path.join(trace_dir, f"iter{i:02d}_{color_name}.png"))
        r = ask_offset(model, target, crop, scale, pt, history, img.size)
        calls += 1
        if verbose:
            print(f"  it{i} {color_name} pt={pt} reply={r['text']!r} dx={r['dx']} dy={r['dy']} ok={r['ok']} ({r['latency']:.2f}s)")
        if r["dx"] is None and not r["ok"]:
            # re-ask once with a reminder
            r = ask_offset(model, target, crop, scale, pt, history, img.size)
            calls += 1
            if verbose:
                print(f"    retry reply={r['text']!r}")
            if r["dx"] is None and not r["ok"]:
                return {"ok": False, "point": pt, "reason": "unparseable", "history": history,
                        "calls": calls, "time": time.time() - t0}
        history.append({"i": i, "color": color_name, "x": pt[0], "y": pt[1], "dx": r["dx"], "dy": r["dy"], "ok": r["ok"]})
        if r["ok"]:
            return {"ok": True, "point": pt, "history": history, "calls": calls, "time": time.time() - t0}
        # clamp per-step move so one bad answer can't jump across the screen
        dx = max(-clamp, min(clamp, r["dx"]))
        dy = max(-clamp, min(clamp, r["dy"]))
        pt = (max(0, min(W - 1, pt[0] + dx)), max(0, min(H - 1, pt[1] + dy)))
    return {"ok": False, "point": pt, "reason": "max iterations", "history": history,
            "calls": calls, "time": time.time() - t0}


if __name__ == "__main__":
    import eval as E

    ap = argparse.ArgumentParser()
    ap.add_argument("--image", default="/home/ehnxnsm/repos/skydiveImitation/shots/frozen_do.png")
    ap.add_argument("--target", default=None)
    ap.add_argument("--start", default=None, help="x,y")
    ap.add_argument("--max-iter", type=int, default=6)
    ap.add_argument("--clamp", type=int, default=200)
    ap.add_argument("--crop", type=int, default=220)
    ap.add_argument("--all", action="store_true")
    ap.add_argument("--trace-dir", default=None)
    a = ap.parse_args()
    img = Image.open(a.image).convert("RGB")
    if a.all:
        hits = 0
        for name, box in E.TARGETS:
            print(f"== {name}")
            res = locate_feedback(img, name, max_iter=a.max_iter, clamp=a.clamp, crop_size=a.crop)
            hit = E.inside(res["point"], box)
            hits += hit
            print(f"   {'HIT' if hit else 'MISS'} final={res['point']} calls={res['calls']} {res['time']:.1f}s {res['reason'] if not res['ok'] else ''}")
        print(f"feedback: {hits}/10")
    else:
        st = tuple(int(v) for v in a.start.split(",")) if a.start else None
        res = locate_feedback(img, a.target, start=st, max_iter=a.max_iter, clamp=a.clamp, crop_size=a.crop, trace_dir=a.trace_dir)
        print(json.dumps(res, indent=1))
