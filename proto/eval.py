"""Evaluation harness for the recursive-quadrant grounding prototype.

Hit = returned point is inside the element's bounding box (bbox = x0,y0,x1,y1 on frozen_do.png).

Usage: python3 eval.py [--grid 2] [--upscale 1024] [--wording element|center] [--model qwen3-vl-30b]
Run from proto/ with EVREN_LLM_API_KEY set.
"""
import argparse
import json
import time

from PIL import Image

import locate

IMG = "/home/ehnxnsm/repos/skydiveImitation/shots/frozen_do.png"
# (name, bbox x0,y0,x1,y1) on frozen_do.png (1920x1080, DigitalOcean Managed Agents page)
TARGETS = [
    ("the 'Sign up' button", (1526, 197, 1627, 236)),
    ("the 'Log in' button", (1421, 197, 1516, 236)),
    ("the 'Pricing' nav link", (1190, 206, 1249, 227)),
    ("the 'Contact Sales' link", (1288, 153, 1403, 172)),
    ("the 'Blog' nav link", (1293, 153, 1325, 172)),
    ("the 'Agree & proceed' button", (1461, 941, 1669, 977)),
    ("the 'Decline all' button", (1461, 982, 1669, 1017)),
    ("the 'Manage choices' button", (1461, 1022, 1669, 1063)),
    ("the 'Run an agent in Harness Runtime' button", (660, 699, 957, 740)),
    ("the 'Connect tools with Action Gateway' button", (977, 699, 1297, 740)),
]


def inside(pt, box):
    x, y = pt
    return box[0] <= x <= box[2] and box[1] <= y <= box[3]


def run(grid=2, upscale=None, wording="element", model="qwen3-vl-30b", max_side=24, verbose=False, mode="cells", badge="corner", votes=1):
    img = Image.open(IMG).convert("RGB")
    results = []
    for name, box in TARGETS:
        gx, gy = (box[0] + box[2]) // 2, (box[1] + box[3]) // 2
        t0 = time.time()
        res = locate.locate(img, name, grid=grid, model=model, max_side_stop=max_side,
                            mode=mode, upscale=upscale, wording=wording, verbose=verbose, badge=badge, votes=votes)
        if res["ok"]:
            px, py = res["point"]
            err = ((px - gx) ** 2 + (py - gy) ** 2) ** 0.5
            hit = inside((px, py), box)
            results.append({"name": name, "hit": hit, "err": err, "pt": (px, py), "box": box,
                            "calls": res["calls"], "time": time.time() - t0,
                            "answers": [t["answer"] for t in res["trace"]]})
            print(f"{'HIT ' if hit else 'MISS'} {name:46s} pt=({px},{py}) gt=({gx},{gy}) "
                  f"err={err:6.1f}px calls={res['calls']} {time.time() - t0:.2f}s ans={results[-1]['answers']}")
        else:
            results.append({"name": name, "hit": False, "err": 9999.0, "pt": None, "box": box,
                            "calls": res["calls"], "time": time.time() - t0,
                            "answers": [t["answer"] for t in res["trace"]]})
            print(f"MISS {name:46s} FAIL {res['reason']} calls={res['calls']} "
                  f"ans={[t['answer'] for t in res['trace']]}")
    hits = sum(1 for r in results if r["hit"])
    print(f"\nSUMMARY grid={grid} upscale={upscale} wording={wording} model={model} mode={mode} badge={badge} votes={votes}: "
          f"hit {hits}/{len(results)}  mean_time={sum(r['time'] for r in results)/len(results):.2f}s")
    return results


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--grid", type=int, default=2)
    ap.add_argument("--upscale", type=int, default=None)
    ap.add_argument("--wording", choices=["element", "center"], default="element")
    ap.add_argument("--model", default="qwen3-vl-30b")
    ap.add_argument("--max-side", type=int, default=24)
    ap.add_argument("--out", default=None, help="write JSON results to this file")
    ap.add_argument("--mode", choices=["cells", "overlay"], default="cells")
    ap.add_argument("--badge", choices=["corner", "center"], default="corner")
    ap.add_argument("--votes", type=int, default=1)
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    res = run(grid=a.grid, upscale=a.upscale, wording=a.wording, model=a.model, max_side=a.max_side, verbose=a.v, mode=a.mode, badge=a.badge, votes=a.votes)
    if a.out:
        json.dump(res, open(a.out, "w"), indent=1)
