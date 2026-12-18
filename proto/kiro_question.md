# Question: how do we get the recursive-quadrant GUI grounding loop from 7/10 hits to 10/10?

## Goal
A cheap desktop agent on Ubuntu (Wayland/GNOME). Given a text target like "the 'Decline all' button",
find its pixel position to click. We use a small-ish cloud VLM through an OpenAI-compatible gateway
(`qwen3-vl-30b`, 262k ctx, vision, ~0.4–0.5 s per tiny-output call at temperature 0). The gateway also
exposes `clef` on `POST /v1/systemone`: a typed decision model (choice/score/noul, returns per-option
probabilities, no free text). `clef` supports `images` (data URLs), ~2.4 s per call here, and its
confidence has been a useful error signal. We can also call other models on the same gateway
(`qwen3.8-flash-next`, `gemma-4-31b`, `deepseek-v4.1-flash`).

Why not ask the model for raw `x,y`? One-shot "give me x,y" on a 1920x1080 screenshot is off by
300–1000+ px every time. So we turned coordinate regression into repeated 1-of-4 classification:

## Current algorithm (the one that got 7/10)
1. Take a 1920x1080 screenshot.
2. Search region starts as the whole screen.
3. Split the current region into a 2x2 grid; crop each cell as its OWN image (no drawn overlay)
   and send 4 images in one request with a prompt like:
   "You get 4 images. Each one is a crop of ONE cell of a 2x2 grid cut out of a desktop screenshot
   (WxH px per cell on screen, zero-based row/column). IMAGE 1=row 1 col 1, IMAGE 2=row 1 col 2,
   IMAGE 3=row 2 col 1, IMAGE 4=row 2 col 2. TARGET: <target>. Which IMAGE number shows the target
   element? Only one image can be right. If the element is split across two images, pick the image
   that contains most of it. Reply with ONLY the single number (e.g. 2)."
   Any crop whose longer side is < 1024 px is upscaled (LANCZOS) to 1024 px before sending, because
   the VLM tokenizes images at roughly 2k tokens per megapixel and small crops get very few tokens.
4. Shrink region to the chosen cell; repeat until the region's longer side is <= 100 px.
5. Answer = center of the final 100 px region.

Cost: 5 model calls (1920x1080 → 960x540 → 480x270 → 240x135 → 120x68 → 60x34 ≈ 5 calls; we stop
at 100 px), ~2.0 s per target at temperature 0.

## What we already tried (10 fixed targets on a frozen 1920x1080 screenshot, hit = final point inside
the element's real bounding box)
| variant | hits | mean time |
|---|---|---|
| overlay: one image, cyan grid lines + yellow numbered badges, 2x2 | 3–5/10 | ~2.5 s |
| overlay with badges at cell centers | 5/10 | ~2.5 s |
| cells mode (4 separate images), no upscale, stop at 24 px | 5/10 | ~2.4 s |
| cells mode, upscale crops to 1024 px, stop at 24 px | 6/10 | ~3.0 s |
| cells mode, 1024 px, stop at 100 px | 7/10 | ~2.0 s |
| same, 3-sample majority vote per step (temp 0.3) | 7/10 | ~6.5 s |
| 3x3 (9 images per call), 1024 px, stop at 100 px | 0/10 | ~2.4 s |
| `clef` systemone choice question, 4 images, 2x2, stop at 24 px | ~50% step accuracy; low confidence predicts errors | ~2.4 s/call |

Stepping through the 7/10 run, the per-step trajectory (`.` = chosen cell still contains the true
point, `X` = first step that leaves the true point's cell; after that everything is lost):
- Sign up button: `......X` (correct 6 steps, loses it in a 30x17 px cell)
- Log in button: `.....X` (loses it in a 60x34 px cell)
- Pricing nav link: `......X` (loses it in a 30x17 px cell)
- Contact Sales link: `.X` (wrong in a 960x540 cell: chose the right half when it was in the left)
- Blog nav link: `.X` (wrong in a 960x540 cell: chose bottom-right instead of left half)
- Agree & proceed button: `...X` (wrong in a 240x135 cell, picked the neighbouring row)
- Decline all button: `...X` (wrong in a 240x135 cell: picked Manage choices instead)
- Manage choices button: `...X` (wrong in a 240x135 cell)
- Run an agent in Harness Runtime button: `...X` (wrong in a 240x135 cell)
- Connect tools with Action Gateway button: `X` (wrong at the very first 2x2 split)

Nature of the misses:
(a) tiny text links (Blog, Contact Sales) at the top of the page, where the correct cell is decided
    at coarse levels (960x540) where the text is a few pixels tall;
(b) identical stacked sibling buttons in a cookie banner ("Agree & proceed", "Decline all",
    "Manage choices"), where the coarse step puts us on the wrong row, and once the crop no longer
    contains the true button every further step is confidently wrong;
(c) late-stage (30–60 px cell) errors where the button is partially in the neighbouring cell or
    the crop is just edge pixels.

## Constraints / things we know
- We want to keep it cheap: a handful of small VLM calls per click, no big local model, no GPU.
- We cannot rely on accessibility trees / DOM for the general case (games, canvas, remote desktop,
  screenshots), though a desktop-UX-first path may use AT-SPI when available.
- The model at temperature 0 is deterministic; majority voting at temp 0.3 fixed sibling mixups on
  some targets but broke others (net 7/10).
- Confidence from `clef` is calibrated-ish: its high-confidence answers were right, its ~0.1–0.3
  confidence steps coincided with the first wrong step. So a "verify / re-ask when unsure" gate is
  plausible, but re-asking costs time and needs a fallback that actually picks the right cell.
- Every cell crop is sent upscaled to 1024 px long side; sending the full-resolution crop vs a
  context-padded crop (dimmed surroundings, red active border) were both tested (overlay mode was
  worse, but cells mode never tried context padding).
- We have 4 images per call max in practice (the model can't count 9 images reliably).

## The single question
Using ONLY the evidence above (no code needed, answer in prose, max ~400 words): what are the
highest-leverage, concrete changes to this loop that would plausibly take the frozen-screenshot
hit rate from 7/10 to 10/10 while staying under ~4 s and ~10 small model calls per target?
Rank them by expected gain / implementation effort. For each, say why it specifically fixes misses
(a), (b), or (c). If you believe 10/10 is not reachable with this model and budget, say what the
realistic ceiling is and what the cheapest way to reach 10/10 would be.
