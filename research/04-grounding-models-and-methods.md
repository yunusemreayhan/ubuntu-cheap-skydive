# 4. Grounding: why small VLMs give false coordinates, and what actually works

This is the core of the problem the repo hit: "go to this button and click" with a small
generic VLM emits false coordinates. The field has converged on answers.

## 4.1 The failure mode

- **One-shot coordinate emission**: ask a VLM for `(x, y)` on a 1920x1080 screenshot.
  Errors are hundreds of pixels; this repo measured ~0/10 and OpenAI's own early
  computer-use similarly. Coordinate tokens are a dense regression target that generic
  VLMs were never trained on.
- **Vision transformer patch granularity**: e.g. Qwen2-VL uses 28x28 px patches. Even a
  model that "sees" the button only knows which ~28px patch it is in, and small icons
  can vanish after the gateway/VLM downscales the image (13 px icons in a 1873 px image).
- **Sibling ambiguity**: identical icons/labels stacked 20 px apart (Blender Outliner).
  Spatial subdivision answers "where is this kind of glyph", not "which one". Every
  documented 62-px-class error in this repo is a wrong-row/wrong-sibling pick.
- **Recursive crops don't remove the problem**: it converts one hard coordinate question
  into ~8 tiny crop-classification questions; on an adversarial tiny set the repo gets
  1/5, with errors concentrated on wrong siblings. It costs ~8 VLM calls and ~3-7 s per
  target, and 3 iterations of workarounds (feedback refine, numbered grid overlay, ACE
  candidate elimination) failed or were not shippable (`docs/grounding_trials.md`).

## 4.2 What works — by layer (from most reliable / cheapest to most general)

### Layer 0 — Accessibility tree / DOM (exact, free, no model)

- The OS/browser already knows every element's role, name, value, state and bounding
  box. Coordinates come from the OS, not from a model.
- Linux: **AT-SPI2** (PyGObject `Atspi`, or zbus in Rust). Windows: UI Automation.
  macOS: AX. Browsers: **CDP Accessibility.getFullAXTree** or DOM.
- **Coverage is uneven [measured by the Shinken survey, 2026-06]:**
  Qt ~0.87 addressable; Chromium-family via CDP 1.00 of labeled controls but only 0.23
  of all nodes; Electron 0.32 over forced AT-SPI; GTK weak; terminals absent; canvas
  zero. This repo measured: GNOME Terminal full tree; Chromium page content only with
  `--force-renderer-accessibility=full`; **Blender exposes no AT-SPI tree at all**.
- Token cost: an AX/HAR tree diff is ~2 KiB vs ~77 KiB for a screenshot **[measured]**;
  `Accessibility.getFullAXTree` is 80-90% smaller than raw DOM.
- Key engineering: snapshot ids + **stable refs**, prune noise (invisible/unlabeled
  layout nodes), role filter, **diff against previous snapshot**, cap lines, and
  **re-validate the element right before acting**.
- Legal/robust actions: invoke the accessibility action (`do_action("click")`,
  UIA Invoke) with no pointer movement at all; fall back to clicking the element's
  centre. This works in the background, doesn't steal focus, and works on Wayland.

### Layer 1 — OCR + classical CV + Set-of-Mark (for a11y-blind apps)

- **OCR** handles the majority of "click the button/link/menu item named X" targets:
  Tesseract or RapidOCR (*openSkydive's Linux `watch_and_click` uses RapidOCR*);
  match the target text to OCR boxes, then verify the element is inside the expected
  window/region and clickable-sized.
- **Icon/element detection**: OmniParser's recipe is a fine-tuned detector trained on
  67k screenshots labeled from DOM bounding boxes + a captioner (BLIP-2 fine-tuned on
  7k icon-description pairs) + OCR, merging boxes with >90% overlap removed. On
  ScreenSpot with GPT-4V as the actor: 16.2 (raw screenshot) -> 73.0 (local semantics +
  ID detector). V2 runs ~0.6 s/frame on an A100 **[measured upstream]**.
- **Set-of-Mark**: overlay numbered boxes; the model answers an **ID**, never a
  coordinate. This repo's own negative result was a *numbered grid over the full
  screenshot* (asking a 30B VLM to spot a 13px icon at 1873px scale), not SoM over
  *candidate elements found by CV/OCR*. The distinction matters: SoM candidates are
  already the right scale; the model only chooses among ~10-200 labeled options, or a
  bounded decision model scores the option list (open-cu's Gemini Decision 2 approach).
- **Snap-to-candidate** (proposed but untested here): after any coarse point, snap to the
  nearest CV candidate centre inside a small radius. Fixes centre quantisation with zero
  VLM risk; cannot fix wrong-sibling picks.

### Layer 2 — Grounding-specialized models (trained on boxes, not chat)

Models trained on ScreenSpot/JEDI-style data output a click point directly, and they are
small enough to run locally:

| Model | Size | ScreenSpot | ScreenSpot-Pro | Notes |
|---|---|---|---|---|
| UI-TARS-2B (Qwen2-VL) | 2B | 82.3 | 27.7 | text-coordinate line of work |
| UI-TARS-7B-SFT | 7B | 89.5 | — | UI-TARS-72B ~38.1 on Pro |
| GUI-Actor-2B (Qwen2-VL) | 2B | 86.5 | 36.7 | **coordinate-free** attention head over patches |
| GUI-Actor-2B + verifier | 2B | 86.9 | **41.8** | verifier re-scores top-K candidates |
| GUI-Actor-7B (Qwen2-VL) | 7B | — | 40.7 (Pro) / 44.6 with Qwen2.5-VL | beats UI-TARS-72B on Pro |
| GoClick-L (0.8B) | 0.8B | 78.5 | — | encoder-decoder (Florence-2 base), fast |
| JEDI-3B / 7B (OSWorld-G paper) | 3/7B | — | — | largest grounding dataset (4M examples); GPT-4o+JEDI-7B reached 51% OSWorld vs 23% with o3 alone |
| ShowUI-2B | 2B | 75.1 | — | 256K training data |

How GUI-Actor works (why it matters): a special `<ACTOR>` token's hidden state attends
over image patches -> a spatial attention map -> candidate regions -> a small verifier
picks the best. No coordinates are generated as text, and it supervises all patches
covered by the ground-truth box rather than a single (ambiguous) point. This is exactly
the "avoid the small VLM's coordinate problem" fix, at 2B parameters.

- **Dexter-1 0.8B** is a different kind of specialist: a **vision-language-action
  mask** for pointer control. Input = instruction + current frame + frame from 200 ms
  earlier + zoomed crop around the cursor + 2 s of mouse state + 4 learned tokens;
  output = next cursor position, gesture (move/click/double/right/drag/scroll) and task
  status (in progress/done/impossible) in **one forward pass**. ~253 ms on A100,
  ~82 ms on an M5 Max **[measured]**, 0.8B params. Limitations honestly stated: prompt
  sensitivity, weak stopping, short horizon (~3 steps). Used by freefall as an optional
  "pointer lane" behind the planner.
- Both are drop-in for the repo's `locate()` role and run on a laptop GPU / MLX; both
  are trained for exactly what the generic 30B VLM is failing at.

### Layer 3 — Native computer-use models (needs API)

- **Claude computer use** (current `computer_toolset_20260801`; 17 member tools incl.
  `screenshot`, `zoom(region)`, `left_click`, `left_mouse_down/up`, drag, type, key with
  repeat, scroll, cursor_position): coordinates are **always in the pixel space of the
  full screenshot returned**, even after zoom; **the toolset does not downscale
  images** — an oversized `tool_result` is rejected, so the application must pre-downscale
  and scale coordinates back.
- **Gemini computer use**: outputs coordinates on a **0-1000 normalized grid**; client
  scales by the actual screen width/height. Supports `environment: browser | mobile |
  desktop`, actions carry an `intent` string and a `safety_decision`
  (`require_confirmation`), plus opt-in screenshot prompt-injection scanning.
- **OpenAI CUA / computer-use-preview**: batched `actions[]` per turn, `pending_safety_checks`
  -> `acknowledged_safety_checks`; pixel coordinates are resolution-sensitive (vendor
  docs prescribe exact resolutions and clamping) **[analysis]**.
- **Skydive** = the latest version of this: GPT-6.x-class model over live video, and the
  client gives it "picture pixels" and an inspect/zoom pulse (`01-skydive-openai.md`).

### Anthropic's measured guidance for pixel-based agents **[official, measured by vendor]**

These are the concrete rules that matter if any pixels are sent to a model:

1. **Pre-downscale screenshots** before sending — "the single highest impact
   optimization". Model limits: 1568 px long edge and 1.15 MP for the 4.6 family;
   2576 px long edge and 3.75 MP for Opus 4.7+. Images over the limit are **silently
   downscaled** by the API, so the model clicks on an image whose scale differs from
   the harness's expectation — the #1 cause of systematic click offset.
2. **Size to the API budget** per aspect ratio ("max API fit") or start at 1280x720
   (1080p for Opus 4.7). Avoid native 4K unscaled, avoid < 960x540, avoid downscaling a
   2x Retina capture without adjusting display dimensions.
3. **Coordinate scaling is mandatory**: `screen_x = api_x * (screen_w / display_w)`.
4. **Text instruction before the image** in the message content improves accuracy.
5. **Small targets degrade first** — use the `zoom` tool (region crop returned at full
   res) rather than clicking from the downscaled full screenshot.
6. **Tested and did NOT help**: splitting the screenshot into tiles/quadrants,
   overlaying a coordinate grid. (Interesting: the repo's recursive crops help a
   *generic* VLM because it upscales tiny targets, but for a trained computer-use
   model tiling/grids add nothing.)
7. Log transcripts and overlay predicted clicks on the source screenshot when debugging;
   a localization playground that renders predicted points at both display and native
   resolution separates resize bugs from model errors.
8. Model choice: mechanical click precision (Sonnet-class) vs reasoning (Opus-class);
   adaptive thinking effort tuning; teach-by-demonstration playback.

## 4.3 Security and prompt injection (all vendors treat this as first-class)

- UI text and screenshots are **untrusted input**: instructions on a page or in an image
  can hijack the agent. Mitigations seen: strip zero-width/bidi characters, fence
  untrusted text (`<untrusted_ui_content>`), tell the model on-screen text is data
  (open-cu); classifiers scanning tool returns (Anthropic); opt-in screenshot injection
  detection (Gemini); separate safety-review model/pass in the action loop (Skydive);
  confirmation for sends/deletes/payments/credentials (all); sandbox/allowlists
  (Anthropic/Gemini guidance, DeskDive private mode).

## 4.4 Benchmarks

| Benchmark | What it measures | Why it matters |
|---|---|---|
| **ScreenSpot / ScreenSpot-v2** | click point inside ground-truth box for a short instruction (text + icon targets, desktop/web/mobile) | de-facto grounding score; see table above |
| **ScreenSpot-Pro** | professional, high-res, dense UIs (tiny targets, CAD/IDE/dev tools) | closest to the repo's Blender tiny-icon problem; scores are much lower even for big models |
| **OSWorld-G / JEDI** (NeurIPS 2025) | 564 samples: text matching, element recognition, layout understanding, fine-grained manipulation, refusal; JEDI = 4M training examples | shows planners are fine; grounding is the bottleneck (GPT-4o 5% -> 27% OSWorld with JEDI-7B; o3+JEDI 51%) |
| **OSWorld / OSWorld-Verified** | end-to-end desktop tasks with programmatic graders | the real success metric; openJiuwen harness 93.5% |
| **ComponentBench / HardBench** | component-level / harder compound tasks | Dexter's System-1 evidence |

## 4.5 Bottom line for cheap-skydive

- A generic 30B VLM is the wrong tool for pixel grounding. Either **don't ask for
  coordinates** (a11y refs, OCR/SoM IDs, decision-model choice) or use a **model trained
  for grounding/pointing** (GUI-Actor-2B, UI-TARS-2B/7B, GoClick, Dexter-1) instead of
  recursive crops.
- When screenshots do go to a model, apply the scaling rules (pre-downscale, known
  display size, scale back, text before image) and verify after acting.
- Keep the screenshot path for reading content ("what does this page say") — none of
  the cited projects avoid vision entirely.
