"""ACE (Anchored Candidate Elimination) prototype — advisor-suggested algorithm.

Stage 1 (coarse hybrid) is taken as given here: we reuse the coarse points
measured by small_test.py to save calls. Stage 2: classical CV candidate
detection (median-background difference + connected components) in a window
around the coarse point, keep aligned icon-column families, then VLM
elimination over WHOLE candidates (options A-D as separate images, row-context
strips with red boxes). Stop when one candidate remains; click its bbox centre.

Usage: python3 proto/ace.py
"""
import re, time

import numpy as np
from PIL import Image, ImageDraw, ImageFilter

import evren

IMG = "/home/ehnxnsm/repos/skydiveImitation/shots/blender.png"
MODEL = "qwen3-vl-30b"
# (target description, coarse hybrid point from small_test run, ground truth centre, bbox half-size)
TARGETS = [
    ("the eye (visibility) icon on the second row of the Outliner", (1827, 187), (1832, 134), (7, 5)),
    ("the eye (visibility) icon on the third row (blue selected row) of the Outliner", (1827, 156), (1832, 154), (7, 5)),
    ("the camera (render visibility) icon on the third row (blue selected row) of the Outliner", (1827, 156), (1852, 154), (7, 6)),
    ("the eye (visibility) icon on the fourth row of the Outliner", (1827, 236), (1832, 174), (7, 5)),
    ("the window close (X) button at the top-right corner", (1827, 25), (1854, 12), (10, 10)),
]


def detect_candidates(img, window):
    x0, y0, x1, y1 = window
    crop = img.crop(window).convert("L")
    gray = np.asarray(crop).astype(np.int16)
    bg = np.asarray(crop.filter(ImageFilter.MedianFilter(9))).astype(np.int16)
    mask = np.abs(gray - bg) > 28
    # dilate 3x3 via shifts
    dil = mask.copy()
    dil[1:, :] |= mask[:-1, :]; dil[:-1, :] |= mask[1:, :]
    dil[:, 1:] |= mask[:, :-1]; dil[:, :-1] |= mask[:, 1:]
    mask = dil
    # run-length connected components (8-connectivity via overlap/touch)
    parent = []
    def find(a):
        while parent[a] != a:
            parent[a] = parent[parent[a]]; a = parent[a]
        return a
    def union(a, b):
        ra, rb = find(a), find(b)
        if ra != rb: parent[rb] = ra
    runs = []  # (row, x0, x1, id)
    prev = []
    rows = mask.tolist()
    for y, row in enumerate(rows):
        cur = []
        x = 0
        n = len(row)
        while x < n:
            if row[x]:
                xs = x
                while x < n and row[x]: x += 1
                rid = len(parent); parent.append(rid)
                cur.append((xs, x - 1, rid)); runs.append((y, xs, x - 1, rid))
            else:
                x += 1
        for (ax0, ax1, arid) in cur:
            for (bx0, bx1, brid) in prev:
                if ax0 - 1 <= bx1 and bx0 - 1 <= ax1:
                    union(arid, brid)
        prev = cur
    boxes = {}
    for (y, rx0, rx1, rid) in runs:
        r = find(rid)
        b = boxes.setdefault(r, [rx1, y, rx0, y, 0])
        b[0] = min(b[0], rx0); b[1] = min(b[1], y); b[2] = max(b[2], rx1); b[3] = max(b[3], y); b[4] += rx1 - rx0 + 1
    out = []
    for (bx0, by0, bx1, by1, cnt) in boxes.values():
        w, h = bx1 - bx0 + 1, by1 - by0 + 1
        if 4 <= w <= 40 and 4 <= h <= 28 and cnt >= 8:
            out.append((bx0 + x0, by0 + y0, bx1 + x0 + 1, by1 + y0 + 1))  # (x0,y0,x1,y1) exclusive end
    return out


def filter_families(cands, coarse_x):
    # icon columns are at/right of the (x-reliable) coarse point; this drops
    # the object-name text letters to the left.
    pool = [c for c in cands if (c[0] + c[2]) / 2 >= coarse_x - 40]
    # cluster into columns by centre-x (tol 8px)
    pool.sort(key=lambda c: (c[0] + c[2]) / 2)
    cols = []
    for c in pool:
        cx = (c[0] + c[2]) / 2
        for col in cols:
            if abs(col[0] - cx) <= 8:
                col[1].append(c); break
        else:
            cols.append([cx, [c]])
    kept = []
    for _, col in cols:
        if len(col) < 3: continue
        col.sort(key=lambda c: (c[1] + c[3]) / 2)
        gaps = [((col[i+1][1] + col[i+1][3]) / 2) - ((col[i][1] + col[i][3]) / 2) for i in range(len(col)-1)]
        med_gap = sorted(gaps)[len(gaps)//2] if gaps else 999
        if 8 <= med_gap <= 48:
            kept.extend(col)
    # dedupe near-identical centres
    kept.sort(key=lambda c: ((c[1] + c[3]) / 2, (c[0] + c[2]) / 2))
    ded = []
    for c in kept:
        cx, cy = (c[0]+c[2])/2, (c[1]+c[3])/2
        if any(abs(cx-(d[0]+d[2])/2) < 5 and abs(cy-(d[1]+d[3])/2) < 5 for d in ded): continue
        ded.append(c)
    return ded


def render_group(img, group, all_cands):
    gx0 = max(0, min(c[0] for c in group) - 384)
    gx1 = min(img.width, max(c[2] for c in group) + 64)
    # full-column context: show the whole sibling stack in every option so
    # the red-box row position is directly comparable across options
    gy0 = max(0, min(c[1] for c in all_cands) - 24)
    gy1 = min(img.height, max(c[3] for c in all_cands) + 24)
    crop = img.crop((gx0, gy0, gx1, gy1)).convert("RGB")
    d = ImageDraw.Draw(crop)
    for c in group:
        d.rectangle([c[0]-gx0-2, c[1]-gy0-2, c[2]-gx0+1, c[3]-gy0+1], outline=(255, 0, 0), width=3)
    if crop.width < 1024:
        s = 1024 / crop.width
        crop = crop.resize((1024, max(1, int(crop.height * s))), Image.LANCZOS)
    return crop


def eliminate(img, target, cands, coarse_pt):
    calls, total = 0, 0.0
    C = list(cands)
    letters = "ABCDEFGHIJ"
    while len(C) > 1 and calls < 4:
        if len(C) <= 4:
            groups = [[c] for c in C]  # singleton options A-D
        else:
            ngroups = min(4, (len(C) + 3) // 4)
            groups = []
            per = (len(C) + ngroups - 1) // ngroups
            for i in range(0, len(C), per):
                groups.append(C[i:i+per])
        images = [render_group(img, g, C) for g in groups]
        opt = ", ".join(letters[:len(groups)])
        prompt = (f'Target: "{target}". The images are options {opt} in order. Red rectangles only mark candidate '
                  f'icons. Which option contains the exact requested target? Use the glyph shape and its row '
                  f'context (row/object labels, the blue selected row, position relative to neighbouring rows). '
                  f'Answer only the applicable letter(s), or N if none contains it. Do not estimate coordinates.')
        urls = [evren.img_b64(im, fmt="PNG") for im in images]
        r = evren.vlm(MODEL, prompt, urls, max_tokens=40)
        calls += 1; total += r["latency"]
        txt = r["text"].strip().upper()
        picked = [groups[letters.index(ch)] for ch in re.findall(r"[A-J]", txt) if letters.index(ch) < len(groups)]
        print(f"    elim call{calls}: {len(C)} cands -> {len(groups)} groups -> {txt!r} ({r['latency']:.1f}s)")
        if not picked:
            return None, calls, total
        C = [c for g in picked for c in g]
    if len(C) == 1:
        c = C[0]; return ((c[0]+c[2])//2, (c[1]+c[3])//2), calls, total
    # budget exhausted: nearest to coarse point
    c = min(C, key=lambda c: (((c[0]+c[2])/2 - coarse_pt[0])**2 + ((c[1]+c[3])/2 - coarse_pt[1])**2))
    return ((c[0]+c[2])//2, (c[1]+c[3])//2), calls, total


def main():
    img = Image.open(IMG).convert("RGB")
    hits = 0
    for name, coarse, gt, half in TARGETS:
        print(f"\nTARGET {name} coarse={coarse} gt={gt}")
        W = (max(0, coarse[0]-180), max(0, coarse[1]-180), min(img.width, coarse[0]+180), min(img.height, coarse[1]+180))
        t0 = time.time()
        cands = detect_candidates(img, W)
        fam = filter_families(cands, coarse[0])
        print(f"  detected={len(cands)} family={len(fam)} cols x={[sorted(set((c[0]+c[2])//2 for c in fam))][:12]} ({time.time()-t0:.1f}s)")
        if not fam:
            print("  -> no candidate family; ACE would fall back to hybrid point", coarse); continue
        pt, calls, at = eliminate(img, name, fam, coarse)
        if pt is None:
            print(f"  -> elimination failed (N/no answer) after {calls} calls"); continue
        err = ((pt[0]-gt[0])**2 + (pt[1]-gt[1])**2) ** 0.5
        ok = abs(pt[0]-gt[0]) <= half[0] and abs(pt[1]-gt[1]) <= half[1]
        hits += ok
        print(f"  ACE point={pt} err={err:.1f}px hit={ok} ace_calls={calls} api={at:.1f}s (hybrid coarse was 8 calls ~7s untimed here)")
    print(f"\nACE hits {hits}/{len(TARGETS)} (hybrid-only baseline was 1/5 strict hits)")


if __name__ == "__main__":
    main()
