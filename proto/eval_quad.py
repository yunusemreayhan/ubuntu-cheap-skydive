"""Evaluate a quad.py configuration on the frozen-screenshot target set."""
import argparse
import json
import time

from PIL import Image

import quad
from eval import IMG, TARGETS, inside


def run(**kw):
    img = Image.open(IMG).convert("RGB")
    results = []
    for name, box in TARGETS:
        t0 = time.time()
        res = quad.locate_quad(img, name, **kw)
        dt = time.time() - t0
        if res.get("ok"):
            px, py = res["point"]
            hit = inside((px, py), box)
            results.append({"name": name, "hit": hit, "pt": (px, py), "calls": res["calls"],
                            "time": dt, "latency_model": res.get("latency_model", 0)})
            print(f"{'HIT ' if hit else 'MISS'} {name:46s} pt=({px},{py}) "
                  f"calls={res['calls']} wall={dt:.2f}s model={res.get('latency_model', 0):.2f}s")
        else:
            results.append({"name": name, "hit": False, "pt": None, "calls": res.get("calls", 0),
                            "time": dt})
            print(f"MISS {name:46s} FAIL {res.get('reason')}")
    hits = sum(1 for r in results if r["hit"])
    print(f"SUMMARY {kw}: hit {hits}/{len(results)}  mean_wall={sum(r['time'] for r in results)/len(results):.2f}s "
          f"mean_calls={sum(r['calls'] for r in results)/len(results):.1f} "
          f"mean_model={sum(r.get('latency_model', 0) for r in results)/len(results):.2f}s")
    return results


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--overlap", type=float, default=0.0)
    ap.add_argument("--ctx-pad", type=float, default=0.0)
    ap.add_argument("--beam", type=int, default=1)
    ap.add_argument("--ensemble-from", type=int, default=0)
    ap.add_argument("--verify", choices=["clef"], default=None)
    ap.add_argument("--max-side", type=int, default=100)
    ap.add_argument("--upscale", type=int, default=1024)
    ap.add_argument("--grid", type=int, default=2)
    ap.add_argument("--out", default=None)
    a = ap.parse_args()
    kw = dict(grid=a.grid, upscale=a.upscale, max_side_stop=a.max_side, overlap=a.overlap,
              ctx_pad=a.ctx_pad, beam=a.beam, ensemble_from=a.ensemble_from, verify=a.verify)
    res = run(**kw)
    if a.out:
        json.dump({"kw": kw, "results": res}, open(a.out, "w"), indent=1, default=str)
