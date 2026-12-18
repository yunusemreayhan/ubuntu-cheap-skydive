# ubuntu-cheap-skydive

A cheap local-GPU-friendly desktop agent prototype for Ubuntu (Wayland / GNOME):
recursive-quadrant visual grounding with a small VLM (EV REN gateway `qwen3-vl-30b`)
instead of asking a model for raw pixel coordinates.

Work in progress — currently at the **prototype / algorithm validation** stage (Python).

## Idea

Small VLMs understand a scene but are poor at guessing `(x, y)` coordinates.
Instead of one coordinate guess, we ask a single-token question repeatedly:

1. Screenshot the screen.
2. Show the current search region with a 2x2 (or 3x3) numbered grid
   (dimmed context around it, red border on the active region).
3. Ask the model: *which numbered cell contains the center of the target?*
4. Shrink the search region to that cell and repeat until the region is tiny.
5. Click point = center of the final region. `0` = target not visible.

Steps: 1920x1080 -> 960x540 -> 480x270 -> 240x135 -> 120x67 -> 60x33 -> 30x16 (~7 calls).

## Files

- `proto/evren.py` — minimal EVREN LLM gateway client (OpenAI-compatible chat + `/v1/systemone`).
  Reads `EVREN_LLM_API_KEY` from env or `~/.config/evren/keys.env` (never stored here).
- `proto/screen.py` — screenshot via `xdg-desktop-portal` (`org.freedesktop.portal.Screenshot`),
  works on GNOME Wayland without `gnome-screenshot`/`grim`.
- `proto/locate.py` — recursive quadrant grounding loop + trace/marker output.
- `proto/exp.py` — comparison harness on a frozen screenshot.

## Tried kiro's 5 ideas one by one (`proto/quad.py`, `proto/eval_quad.py`)

| idea | result | verdict |
|---|---|---|
| baseline cells-mode (cells as 4 images, overlap 0) | 7/10, 5 calls, ~2.7s | starting point |
| 1. beam search width 2 (first-token logprobs) | 8/10, 7.2 calls | helps a bit, costs 2x calls |
| 2. overlapping cells (25%) | **9/10**, 7 calls, ~4s | works |
| 3. context padding on cells (0.5 cell + red outline) | 7/10 | no gain, worse on nav links |
| 4. shifted-grid ensemble (from 200-250px) | 7-8/10 | no gain |
| 5. clef verification gate (confidence < 0.6) | 8/10, 5.7 calls | no net gain, slow |
| 2+1 combined | 8/10 | worse than 2 alone |

Also tested: binary splits (2 images, "left half / right half") = 7/10 with overlap 0.15,
single-image quadrant question = 3/10 recursively (great 10/10 at step 0, bad after).

Ground truth note: the original `Contact Sales` bbox was wrong (it pointed at "Get Support").
Corrected bbox = x 1551..1641, so runs before this fix under-counted by 1 on that target.

### Working combination: `proto/hybrid.py` -> 10/10
Binary 2-image splits while the region's longer side > 250 px, then 2x2 overlapping
(25%) cell crops until <= 100 px. **10/10 hits, 8 calls, ~3.1 s per target** on the frozen set.
With overlap 0 it is 8/10, so the overlap in the fine phase is what earns the last two.

```bash
python3 proto/hybrid.py --image shots/frozen_do.png --target "the 'Decline all' button"
```

## Earlier results (`proto/eval.py`, frozen 1920x1080 screenshot, 10 targets)

Hit = final point lands inside the element's bounding box.

| mode | grid | upscale | stop when region <= | votes | hits | mean time |
|---|---|---|---|---|---|---|
| overlay numbers | 2 | - | 24px | 1 | 3/10 | ~2.7s |
| cells (4 images) | 2 | - | 24px | 1 | 5/10 | ~2.4s |
| cells | 2 | 1024 | 24px | 1 | 6/10 | ~3.0s |
| cells | 2 | 1024 | 100px | 1 | 7/10 | ~2.0s |
| cells | 2 | 1024 | 100px | 3 (majority) | 7/10 | ~6.5s |
| cells | 3 (9 images) | 1024 | 100px | 1 | 0/10 | ~2.4s |
| clef `/v1/systemone` choice | 2 | 1024 | 24px | 1 | ~2.5s/call, low-confidence steps predict errors |

Observations:
- One-shot "give me x,y" is hopeless (hundreds of px off). Quadrant recursion is the right idea.
- Passing each cell as its own image beats drawing numbered overlays on one image:
  the VLM reads geometry better than it reads badge numbers.
- 3x3 (9 images) collapses: the model cannot count 9 images reliably. Stick to 2x2 (4 images).
- Image tokens: ~2k tokens / megapixel (480x270 crop = 120 tokens → too coarse).
  Upscaling small crops to ~1024px long side is what makes tiny texts work.
- No need to zoom to 24px: stopping at ~100px is faster and just as accurate (center of
  a 100px cell is still on the button).
- Weak spots: tiny nav text links (Blog, Contact Sales) and identical sibling buttons
  (Decline all / Manage choices). Majority voting helps a bit (fixes sibling mixups).
- clef is a decision model (`/v1/systemone`): `{"model":"clef","state":str,"questions":{id:{type:choice|score|noul,
  instructions, criteria}},"images":[data-url,...]}` → probabilities per option, no free text.
  Good confidence signal (low confidence ≈ error) but slower (~2.4s/call vs 0.4s) here.

## Notes so far

- Baseline (one-shot "give me x,y") on a 1920x1080 screenshot is far off for `qwen3-vl-30b`
  (hundreds of pixels of error, e.g. `Sign up` answered `821,198` vs real `~1576,216`).
- Quadrant loop works but failed at step 1 in the first version because the context-dim
  composite was inverted (active region got blacked out). Fixed.
- `clef` (decision model) is reachable through `/v1/systemone` with typed questions
  (`choice`/`score`/`noul`) and supports `images`; could replace the chat model for
  1-of-4 decisions at much lower latency. Probe script needed.
- `ydotoold` runs with the user's uinput permission (`/dev/uinput` rw for user) so
  input injection is possible without sudo; not wired up yet.

## Usage

```bash
set -a; source ~/.config/evren/keys.env; set +a
python3 proto/locate.py --image shots/frozen_do.png \
  --target "the 'Sign up' button" --grid 2 --trace-dir shots/trace --gt 1576,216
```
