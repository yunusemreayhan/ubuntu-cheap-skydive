"""Synthesis test: ACE detection (exact candidate geometry) + AFG label lock.

Detection/clustering is deterministic CV (proto/ace.py). Identity is decided
by ONE VLM call on a clean tall strip of the whole detected stack: list row
labels top-to-bottom, identify the target row + glyph (eye|camera). The point
is then pure geometry: the detected candidate in that row/glyph column.

Usage: python3 proto/ace_afg.py
"""
import os, re, time

from PIL import Image, ImageDraw

import ace
import evren

IMG = ace.IMG
MODEL = "qwen3-vl-30b"


def cluster_rows(cands):
    rows = []
    for c in sorted(cands, key=lambda c: ((c[1] + c[3]) / 2, (c[0] + c[2]) / 2)):
        cy = (c[1] + c[3]) / 2
        if rows and abs(cy - rows[-1][0]) <= 8:
            rows[-1][1].append(c)
        else:
            rows.append([cy, [c]])
    out = []
    for _, cs in rows:
        out.append(sorted(cs, key=lambda c: (c[0] + c[2]) / 2))
    return out


def main():
    img = Image.open(IMG).convert("RGB")
    os.makedirs("shots/ace_afg", exist_ok=True)
    hits = 0
    for name, coarse, gt, half in ace.TARGETS:
        print(f"\nTARGET {name} coarse={coarse} gt={gt}")
        W = (max(0, coarse[0]-180), max(0, coarse[1]-180), min(img.width, coarse[0]+180), min(img.height, coarse[1]+180))
        cands = ace.filter_families(ace.detect_candidates(img, W), coarse[0])
        rows = cluster_rows(cands)
        print(f"  detected family={len(cands)} rows={len(rows)} row_cys={[round((r[0][1]+r[0][3])/2) for r in rows]}")
        if not rows:
            print("  -> no rows detected"); continue
        gx0 = max(0, min(c[0] for c in cands) - 384)
        gx1 = min(img.width, max(c[2] for c in cands) + 64)
        gy0 = max(0, min(c[1] for c in cands) - 24)
        gy1 = min(img.height, max(c[3] for c in cands) + 24)
        strip = img.crop((gx0, gy0, gx1, gy1)).convert("RGB")
        if strip.width < 1024:
            s = 1024 / strip.width
            strip = strip.resize((1024, max(1, int(strip.height * s))), Image.LANCZOS)
        prompt = (
            "This crop shows a vertical stack of Blender Outliner object rows (object name on the left, "
            "small toggle icons eye/camera on the right edge).\n"
            "(1) List the object row labels you can read, top to bottom, numbered starting at 1 for the "
            "topmost object row visible in this crop.\n"
            "(2) Which row number is highlighted blue (selected)?\n"
            f"(3) Target: \"{name}\". Counting only object rows from the top of this crop, which row number "
            "is the target on, and is the target the eye (visibility) icon or the camera (render visibility) icon? "
            "If the target is not in these Outliner rows, set TARGET_ROW=0.\n"
            "Reply exactly like: LABELS=[name1, name2, ...]; BLUE_ROW=k; TARGET_ROW=k; GLYPH=eye|camera"
        )
        t0 = time.time()
        r = evren.vlm(MODEL, prompt, [evren.img_b64(strip, fmt="PNG")], max_tokens=220)
        lat = time.time() - t0
        txt = r["text"]
        m_row = re.search(r"TARGET_ROW\s*=\s*(\d+)", txt)
        m_glyph = re.search(r"GLYPH\s*=\s*(eye|camera)", txt, re.I)
        print(f"  VLM ({lat:.1f}s): {txt[:300]!r}")
        pt = None
        m_blue = re.search(r"BLUE_ROW\s*=\s*(\d+)", txt)
        if m_row and m_glyph and m_blue:
            k = int(m_row.group(1)); kb = int(m_blue.group(1))
            # anchor: find the blue-selected cluster by blue-pixel count in its band
            import numpy as np
            arr = np.asarray(img)
            blue_idx, blue_best = None, 0
            for ri, row in enumerate(rows):
                cy = int((row[0][1] + row[0][3]) / 2)
                band = arr[max(0, cy-9):cy+10, gx0:gx1].reshape(-1, 3).astype(int)
                cnt = int(((band[:, 2] > 110) & (band[:, 2] > band[:, 0] + 25) & (band[:, 2] > band[:, 1] + 5)).sum())
                if cnt > blue_best: blue_best, blue_idx = cnt, ri
            print(f"  blue anchor: detected row idx={blue_idx} (bluepx={blue_best}) model BLUE_ROW={kb} TARGET_ROW={k}")
            if blue_idx is not None and blue_best > 150:
                ti = blue_idx + (k - kb)
                if 0 <= ti < len(rows):
                    row = rows[ti]
                    cand = row[0] if m_glyph.group(1).lower() == "eye" else row[-1]
                    pt = ((cand[0] + cand[2]) // 2, (cand[1] + cand[3]) // 2)
                    print(f"  -> detected row idx {ti} glyph {m_glyph.group(1)} cand={cand} pt={pt}")
        # debug annotated strip (clean sent image would be identical w/o marks)
        dbg = img.crop((gx0, gy0, gx1, gy1)).convert("RGB")
        d = ImageDraw.Draw(dbg)
        for i, row in enumerate(rows):
            for c in row:
                d.rectangle([c[0]-gx0-1, c[1]-gy0-1, c[2]-gx0, c[3]-gy0], outline=(255, 255, 0), width=2)
            d.text((4, row[0][1]-gy0-14), str(i+1), fill=(0, 255, 0))
        if pt:
            d.ellipse([pt[0]-gx0-8, pt[1]-gy0-8, pt[0]-gx0+8, pt[1]-gy0+8], outline=(255, 0, 0), width=3)
        d.rectangle([gt[0]-gx0-half[0], gt[1]-gy0-half[1], gt[0]-gx0+half[0], gt[1]-gy0+half[1]], outline=(0, 255, 0), width=3)
        dbg.save(f"shots/ace_afg/{gt[0]}_{gt[1]}.png")
        if pt is None:
            print("  -> no parseable row/glyph; would fall back to coarse point", coarse)
            pt = coarse
        err = ((pt[0]-gt[0])**2 + (pt[1]-gt[1])**2) ** 0.5
        ok = abs(pt[0]-gt[0]) <= half[0] and abs(pt[1]-gt[1]) <= half[1]
        hits += ok
        print(f"  point={pt} err={err:.1f}px hit={ok} calls=1(+8 coarse hybrid, cached)")
    print(f"\nACE-detection + AFG-label-lock: {hits}/{len(ace.TARGETS)} strict hits")


if __name__ == "__main__":
    main()
