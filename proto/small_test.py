"""Smallest-icon test on the Blender screenshot: hybrid locator -> feedback refinement.

Measures wall time and accuracy against the known icon boxes (13x9..13x11 px glyphs).
"""
import time

from PIL import Image

import feedback
import hybrid

IMG = "/home/ehnxnsm/repos/skydiveImitation/shots/blender.png"
# eye (visibility) / camera (render visibility) icons in the Outliner, tiny 13x9 / 13x11 px
TARGETS = [
    ("the eye (visibility) icon on the second row of the Outliner", (1832, 134)),
    ("the eye (visibility) icon on the third row (blue selected row) of the Outliner", (1832, 154)),
    ("the camera (render visibility) icon on the third row (blue selected row) of the Outliner", (1852, 154)),
    ("the eye (visibility) icon on the fourth row of the Outliner", (1832, 174)),
    ("the window close (X) button at the top-right corner", (1854, 12)),
]


def run(stop=100, with_feedback=True):
    img = Image.open(IMG).convert("RGB")
    rows = []
    for name, (gx, gy) in TARGETS:
        t0 = time.time()
        h = hybrid.locate_hybrid(img, name, switch_side=250, max_side_stop=stop, overlap=0.25)
        t_h = time.time() - t0
        p0 = h["point"]
        e0 = ((p0[0] - gx) ** 2 + (p0[1] - gy) ** 2) ** 0.5
        pf, t_f, fcalls = p0, 0.0, 0
        if with_feedback:
            t1 = time.time()
            f = feedback.locate_feedback(img, name, start=p0, max_iter=4, clamp=60, verbose=False)
            t_f = time.time() - t1
            pf, fcalls = f["point"], f["calls"]
        e1 = ((pf[0] - gx) ** 2 + (pf[1] - gy) ** 2) ** 0.5
        rows.append((name, p0, e0, t_h, h["calls"], pf, e1, t_f, fcalls))
        print(f"{name[:62]:62s}\n   hybrid pt={p0} err={e0:5.1f}px calls={h['calls']} {t_h:.2f}s"
              + (f"\n   +feedback pt={pf} err={e1:5.1f}px calls={fcalls} {t_f:.2f}s total {t_h + t_f:.2f}s" if with_feedback else ""))
    print(f"\nmean hybrid time {sum(r[3] for r in rows) / len(rows):.2f}s, "
          f"mean feedback time {sum(r[7] for r in rows) / len(rows):.2f}s, "
          f"mean total {sum(r[3] + r[7] for r in rows) / len(rows):.2f}s")


if __name__ == "__main__":
    run()
