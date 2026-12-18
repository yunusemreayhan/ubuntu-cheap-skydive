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
