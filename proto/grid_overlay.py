"""Experiment (user idea): recursive NUMBERED-GRID overlay grounding.

Draw proportional grid squares over the FULL screenshot (darker lines only,
no dimming/cropping -> context preserved), numbers in the cells. The VLM
replies only with the cell number(s) containing the target. Then redraw a
finer grid inside just those cells, repeat until cells are target-sized.

Variants:
  full  - finer grids drawn on the full image only (numbers get tiny).
  inset - full image kept, plus an enlarged inset panel (bottom-left) showing
          the selected region with its fine numbered grid (legible numbers).

Stop condition (tested): stop when the chosen cell's short side <= STOP_CELL
px (original-image coords) or region <= 28px; point = centre of chosen union.
Abort if the model returns 0/invalid or the region does not shrink.

Usage: python3 proto/grid_overlay.py [--mode full|inset] [--stop-cell 14]
"""
import argparse, os, re, time

from PIL import Image, ImageDraw, ImageFont

import evren
import hybrid

IMG = "/home/ehnxnsm/repos/skydiveImitation/shots/blender.png"
FONT = "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"
TARGETS = [  # from small_test.py: 13x9 eye / 13x11 camera icons, bbox half-sizes
    ("the eye (visibility) icon on the second row of the Outliner", (1832, 134), (7, 5)),
    ("the eye (visibility) icon on the third row (blue selected row) of the Outliner", (1832, 154), (7, 5)),
    ("the camera (render visibility) icon on the third row (blue selected row) of the Outliner", (1852, 154), (7, 6)),
]
MODEL = "qwen3-vl-30b"
INSET_W, INSET_H = 560, 380


def font(sz):
    try:
        return ImageFont.truetype(FONT, sz)
    except Exception:
        return ImageFont.load_default()


def draw_grid(im, region, cols, rows, selected=None):
    """Draw numbered grid over region (original coords) on copy of im."""
    out = im.convert("RGB").copy()
    d = ImageDraw.Draw(out, "RGBA")
    x0, y0, x1, y1 = region
    cw, ch = (x1 - x0) / cols, (y1 - y0) / rows
    fsz = max(11, min(34, int(min(cw, ch) * 0.62)))
    f = font(fsz)
    if selected is not None:
        d.rectangle([selected[0], selected[1], selected[2] - 1, selected[3] - 1], outline=(0, 0, 0, 255), width=5)
    for r in range(rows + 1):
        y = y0 + r * ch
        d.line([(x0, y), (x1, y)], fill=(0, 0, 0, 170), width=3)
    for c in range(cols + 1):
        x = x0 + c * cw
        d.line([(x, y0), (x, y1)], fill=(0, 0, 0, 170), width=3)
    for r in range(rows):
        for c in range(cols):
            n = r * cols + c + 1
            tx, ty = x0 + c * cw + 3, y0 + r * ch + 3
            tb = d.textbbox((tx, ty), str(n), font=f)
            d.rounded_rectangle([tb[0] - 3, tb[1] - 2, tb[2] + 3, tb[3] + 2], radius=4, fill=(0, 0, 0, 190))
            d.text((tx, ty), str(n), font=f, fill=(255, 255, 255, 255))
    cells = {}
    for r in range(rows):
        for c in range(cols):
            cells[r * cols + c + 1] = (x0 + c * cw, y0 + r * ch, x0 + (c + 1) * cw, y0 + (r + 1) * ch)
    return out, cells


def draw_inset(im, region, cols, rows):
    """Full image + enlarged inset panel (bottom-left) of region with grid."""
    W, H = im.size
    crop = im.crop(region)
    iw, ih = INSET_W, INSET_H
    scale = min(iw / crop.width, ih / crop.height)
    nw, nh = max(1, int(crop.width * scale)), max(1, int(crop.height * scale))
    big = crop.resize((nw, nh), Image.LANCZOS).convert("RGB")
    # draw fine grid on the enlarged crop (local coords 0..nw,0..nh)
    d = ImageDraw.Draw(big, "RGBA")
    cw, ch = nw / cols, nh / rows
    fsz = max(14, min(34, int(min(cw, ch) * 0.55)))
    f = font(fsz)
    for r in range(rows + 1):
        d.line([(0, r * ch), (nw, r * ch)], fill=(0, 0, 0, 200), width=3)
    for c in range(cols + 1):
        d.line([(c * cw, 0), (c * cw, nh)], fill=(0, 0, 0, 200), width=3)
    for r in range(rows):
        for c in range(cols):
            n = r * cols + c + 1
            tx, ty = c * cw + 4, r * ch + 4
            tb = d.textbbox((tx, ty), str(n), font=f)
            d.rounded_rectangle([tb[0] - 3, tb[1] - 2, tb[2] + 3, tb[3] + 2], radius=4, fill=(0, 0, 0, 200))
            d.text((tx, ty), str(n), font=f, fill=(255, 255, 255, 255))
    out = im.convert("RGB").copy()
    d = ImageDraw.Draw(out, "RGBA")
    d.rectangle([region[0], region[1], region[2] - 1, region[3] - 1], outline=(0, 0, 0, 255), width=5)
    px, py = 12, H - nh - 12
    d.rectangle([px - 5, py - 5, px + nw + 5, py + nh + 5], fill=(0, 0, 0, 255))
    out.paste(big, (px, py))
    cells = {}
    for r in range(rows):
        for c in range(cols):
            cells[r * cols + c + 1] = (
                region[0] + c * crop.width / cols, region[1] + r * crop.height / rows,
                region[0] + (c + 1) * crop.width / cols, region[1] + (r + 1) * crop.height / rows)
    return out, cells


def ask_numbers(image, prompt):
    url = evren.img_b64(image, fmt="PNG")
    r = evren.vlm(MODEL, prompt, [url], max_tokens=40)
    nums = [int(x) for x in re.findall(r"\d+", r["text"])]
    return nums, r["latency"], r["text"]


def locate_overlay(img, target, mode="inset", stop_cell=14, subdiv=4, cell0=160, expand=0.5, verbose=True):
    W, H = img.size
    region = (0, 0, W, H)
    calls, total_t = 0, 0.0
    point = None
    for rnd in range(6):
        rw, rh = region[2] - region[0], region[3] - region[1]
        if rnd == 0:
            cols = max(2, round(W / cell0)); rows = max(2, round(H / cell0))
        else:
            cols = rows = subdiv
        cell_w, cell_h = rw / cols, rh / rows
        if rnd > 0 and min(cell_w, cell_h) <= stop_cell:
            point = ((region[0] + region[2]) // 2, (region[1] + region[3]) // 2)
            break
        use_inset = (mode == "inset" and rnd > 0)
        if use_inset:
            ann, cells = draw_inset(img, region, cols, rows)
            prompt = (f"The full screenshot shows a numbered grid overlay; the outlined region is enlarged in the "
                      f"inset panel at bottom-left with its own numbered cells 1..{cols*rows}. Which numbered "
                      f"cell(s) in the INSET contain the centre of {target}? Reply with ONLY the cell number(s), "
                      f"comma-separated, or 0 if not visible.")
        else:
            ann, cells = draw_grid(img, region, cols, rows, selected=None if rnd == 0 else region)
            prompt = (f"This {W}x{H} screenshot has a numbered grid overlay (numbers in dark chips at cell corners). "
                      f"Which numbered cell(s) contain the centre of {target}? Reply with ONLY the cell number(s), "
                      f"comma-separated, or 0 if not visible.")
        nums, lat, raw = ask_numbers(ann, prompt)
        calls += 1; total_t += lat
        valid = [n for n in nums if n in cells]
        if verbose:
            print(f"    round{rnd} region={region} grid={cols}x{rows} cell={cell_w:.0f}x{cell_h:.0f} "
                  f"inset={use_inset} -> {raw!r} ({lat:.1f}s)")
        if not valid:
            return {"point": None, "calls": calls, "time": total_t, "error": f"no valid cell (got {raw!r})"}
        ux0 = min(cells[n][0] for n in valid); uy0 = min(cells[n][1] for n in valid)
        ux1 = max(cells[n][2] for n in valid); uy1 = max(cells[n][3] for n in valid)
        # small context margin: half a cell each side, clamped to parent region
        mx, my = cell_w * expand, cell_h * expand
        new_region = (max(region[0], int(ux0 - mx)), max(region[1], int(uy0 - my)),
                      min(region[2], int(ux1 + mx)), min(region[3], int(uy1 + my)))
        if (new_region[2] - new_region[0]) >= 0.9 * rw and (new_region[3] - new_region[1]) >= 0.9 * rh:
            return {"point": None, "calls": calls, "time": total_t, "error": "region did not shrink"}
        region = new_region
        point = ((region[0] + region[2]) // 2, (region[1] + region[3]) // 2)
        if max(region[2] - region[0], region[3] - region[1]) <= 28:
            break
    return {"point": point, "calls": calls, "time": total_t, "error": ""}


def hit(pt, gt, half):
    return pt is not None and abs(pt[0] - gt[0]) <= half[0] and abs(pt[1] - gt[1]) <= half[1]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--mode", choices=["full", "inset"], default="inset")
    ap.add_argument("--stop-cell", type=float, default=14)
    ap.add_argument("--with-hybrid", action="store_true")
    ap.add_argument("--cell0", type=float, default=160)
    ap.add_argument("--subdiv", type=int, default=4)
    ap.add_argument("--inset-w", type=int, default=560)
    ap.add_argument("--inset-h", type=int, default=380)
    ap.add_argument("--expand", type=float, default=0.5)
    args = ap.parse_args()
    global INSET_W, INSET_H
    INSET_W, INSET_H = args.inset_w, args.inset_h
    img = Image.open(IMG).convert("RGB")
    print(f"image {img.size} mode={args.mode} stop_cell={args.stop_cell}")
    results = []
    for name, gt, half in TARGETS:
        print(f"\nTARGET {name} gt={gt}")
        t0 = time.time()
        r = locate_overlay(img, name, mode=args.mode, stop_cell=args.stop_cell, subdiv=args.subdiv, cell0=args.cell0, expand=args.expand)
        wall = time.time() - t0
        pt = r["point"]
        err = ((pt[0]-gt[0])**2 + (pt[1]-gt[1])**2) ** 0.5 if pt else float("inf")
        ok = hit(pt, gt, half)
        print(f"  overlay point={pt} err={err:.1f}px hit={ok} calls={r['calls']} api={r['time']:.1f}s wall={wall:.1f}s err_msg={r['error']}")
        results.append((ok, r["calls"], wall, err))
        if pt:
            dbg = img.copy(); d = ImageDraw.Draw(dbg)
            d.ellipse([pt[0]-8, pt[1]-8, pt[0]+8, pt[1]+8], outline=(255, 0, 0), width=3)
            d.rectangle([gt[0]-half[0], gt[1]-half[1], gt[0]+half[0], gt[1]+half[1]], outline=(0, 255, 0), width=3)
            os.makedirs("shots/grid_overlay", exist_ok=True)
            dbg.save(f"shots/grid_overlay/{args.mode}_{gt[0]}_{gt[1]}.png")
    if results:
        print(f"\nOVERLAY mode={args.mode}: hits {sum(r[0] for r in results)}/{len(results)} "
              f"mean_calls={sum(r[1] for r in results)/len(results):.1f} mean_wall={sum(r[2] for r in results)/len(results):.1f}s")
    if args.with_hybrid:
        hs = []
        for name, gt, half in TARGETS:
            t0 = time.time()
            h = hybrid.locate_hybrid(img, name, switch_side=250, max_side_stop=100, overlap=0.25)
            wall = time.time() - t0
            pt = h["point"]; err = ((pt[0]-gt[0])**2 + (pt[1]-gt[1])**2) ** 0.5
            ok = hit(pt, gt, half); hs.append((ok, h["calls"], wall, err))
            print(f"HYBRID {name[:40]} pt={pt} err={err:.1f}px hit={ok} calls={h['calls']} wall={wall:.1f}s")
        print(f"\nHYBRID baseline: hits {sum(r[0] for r in hs)}/{len(hs)} "
              f"mean_calls={sum(r[1] for r in hs)/len(hs):.1f} mean_wall={sum(r[2] for r in hs)/len(hs):.1f}s")


if __name__ == "__main__":
    main()
