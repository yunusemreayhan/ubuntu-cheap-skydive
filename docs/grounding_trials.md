# Visual Grounding — Trial Report

Purpose: durable record of every grounding algorithm we have tried, with
results, so future experiments (and future advisor-model questions) start from
evidence instead of re-deriving it. Update this file after every trial.

## Benchmarks and metrics

- **Frozen set** (`shots/frozen_do.png`, 1920×1080, DigitalOcean page):
  10 normal-sized targets (buttons/nav links, tens of px). Ground-truth bboxes
  in `proto/eval.py`. **Hit** = returned point inside the bbox. This is the
  "normal UI" benchmark.
- **Blender tiny set** (`shots/blender.png`, 1873×1046): 5 targets in the
  Outliner — eye (visibility) icons 13×9px on rows 2/3/4, camera icon 13×11px
  on row 3, window close (X) button. Ground truths (centres) in
  `proto/small_test.py`. **Strict hit** = point within the glyph box
  (half-size ≈6.5×4.5px eye, 6.5×5.5px camera). Identical siblings stacked
  20px apart — the adversarial case. Errors are Euclidean px to GT centre.
- Model for all vision calls unless noted: `qwen3-vl-30b` via EVREN gateway
  (`https://evren-llmapi.ssyz.org.tr/v1`), temp 0, ~0.4–2s per call.
  "Calls" counts VLM chat calls per target. Brain/planner model for the full
  agent is separate (see Appendix B).

## Summary table

| # | algorithm | frozen (10) | blender tiny (5) | calls/target | verdict |
|---|---|---|---|---|---|
| 1 | One-shot x,y | ~0/10 (err 300–1000px) | — | 1 | hopeless |
| 2 | Numbered overlay 2×2 (early) | 3/10 | — | ~7 | poor |
| 3 | Cells 2×2 separate images | 5–7/10 | — | 5–7 | baseline |
| 4 | Cells 3×3 (9 images) | 0/10 | — | ~6 | counting fails |
| 5 | Beam search width 2 | 8/10 | — | ~14 | slower, small gain |
| 6 | Overlap 25% cells | 9/10 | — | 7 | key gain |
| 7 | Context padding | 7/10 | — | 7 | no gain |
| 8 | Shifted-grid ensemble | 7–8/10 | — | ~14 | no gain |
| 9 | clef verifier gate | 8/10 | — | ~7 (+2.4s/call) | no net gain |
| 10 | **Hybrid binary+cells (SHIPPED in Rust)** | **10/10** | **1/5** (errs 5–62px) | 8 | current production |
| 11 | Hybrid + feedback crosshair refine (Python only) | — | 1/5 | 11 | near-miss polish only |
| 12 | Numbered-grid overlay, full context (user idea) | — | 0/3–0/5 all variants | 1–5 | rejected |
| 13 | ACE candidate elimination (kimi-k3.1-pro) | — | Py 3/5, Rust 0/5 | 8+2 | detection exact; elimination too variance-prone; not shipped |
| 14 | AFG anchor-first (qwen4-max) | — | untested pure | ~6–7 (proposed) | proposal only |
| 15 | ACE-detect + AFG-label + blue-anchor (synthesis) | — | 3/5 (err 0.0px hits) | 8 cached +1 | promising, needs a general anchor |

## Detailed trials

### 1. One-shot coordinates
Ask VLM "give x,y of target" on full screenshot. Errors 300–1000+px
(e.g. 'Sign up' answered 821,198 vs real ~1576,216). Small VLMs cannot
emit absolute pixel coordinates. Dead end; motivated all recursive methods.

### 2–4. Overlay and cell basics (early proto, `proto/eval.py`, `proto/eval_quad.py`)
- Numbered overlay (grid drawn on one image, "which numbered cell?"): 3/10.
- Cells mode (each cell its own image, 2×2 = 4 images): 5/10; +upscale to
  1024: 6/10; +3-vote majority: 7/10 (~6.5s).
- 3×3 cells (9 images): **0/10** — the model cannot count/refer to 9 images.
  Lesson: ≤4 images per call, decisions per call must stay trivial.

### 5–9. Kiro's five ideas, tested one by one (`proto/quad.py`, `proto/eval_quad.py`)
Baseline cells (overlap 0): 7/10, 5 calls, ~2.7s.
1. Beam width 2 (first-token logprobs): 8/10, ~7.2 calls — helps a bit, 2× cost.
2. **Overlap 25% on cells: 9/10, 7 calls, ~4s — the single biggest gain.**
3. Context padding (0.5-cell padding + red outline): 7/10 — no gain.
4. Shifted-grid ensemble: 7–8/10 — no gain.
5. clef (`/v1/systemone` decision model) verification gate, conf<0.6: 8/10,
   ~2.4s/call — confidence correlates with errors but no net gain, slow.
Combinations (overlap+beam etc.) were worse than overlap alone.
Also found/corrected a wrong GT bbox ('Contact Sales' pointed at 'Get Support').

### 10. Hybrid binary + overlapping cells — SHIPPED (`proto/hybrid.py`, `app/src/locate.rs`)
Method: binary 2-image half-splits (overlap 0.15–0.25 in Python; Rust binary
phase currently overlap 0.0 — see open issue below) while region >250px,
then 2×2 cells as separate images with 25% overlap until region ≤100px;
click = centre of final region. Crops upscaled to ~1024px long side.
- Frozen set: **10/10**, ~8 calls, ~3.1s (Python); Rust port also verified 10/10.
- Blender tiny set (Python `small_test.py` rerun): **1/5 strict hits**,
  errors: eye-row2 53.2px, eye-row3 5.4px ✓, camera-row3 25.1px (landed on
  eye sibling), eye-row4 62.2px, close-X 30.0px. 8 calls, mean 7.15s.
  Errors are almost all *wrong identical sibling* (neighbouring row/glyph),
  not random scatter. Rust hybrid points differed on eye-row2
  ((1827,497) err 363px vs Python (1827,187)) — suspected cause: Rust binary
  splits use overlap 0.0 vs Python 0.25. **Open issue, untriaged.**

### 11. Feedback crosshair refine (`proto/feedback.py`, Python only, NOT in Rust)
Draw coloured crosshair at current point, ask `dx=<int> dy=<int>` or `OK`,
redraw next colour, iterate (≤4, clamp 60px).
- Full-screen downscaled marker: works. 220px crop version: fails (says OK).
- Historical small_test: hybrid ~4.1s (err 5–50px) + feedback ~2.3s → total
  ~6.4s, err 5–15px.
- Rerun (with #10): still **1/5 strict**; errs 53.2 / 5.4 / 15.1 / 62.2 / 23.4px;
  mean total 10.46s. Feedback polishes near-misses but *confirms a wrong
  identical icon as correct* (locally indistinguishable), so it cannot fix
  wrong-row/sibling lock-ons.

### 12. Numbered-grid overlay with full context (user proposal, 2026-12-19)
`proto/grid_overlay.py`. Draw proportional numbered squares on the full
screenshot (lines slightly darker, no dimming/cropping), VLM replies only
cell number(s); redraw finer inside chosen cells; stop at cell ≤14px or
region ≤28px; abort on `0`/no-shrink.
- v1 full-image 12×7 (~156px cells): **0/3** — round-0 answer `0` (13px icon
  invisible at full-screen scale after gateway downscale), 1 call each.
- v2 macro 5×3 + enlarged inset, 3×3 subdiv, 0.5-cell expand: **0/3** —
  landmark row guesses; eye-row2 drifted off-by-one-row then `0` at round 3;
  eye-row3 round-0 `0`; camera best err 19.2px (wrong row). Mean 3.3 calls/3.2s.
- v3 macro + inset, 2×2 subdiv, 1.0-cell expand: **0/3** — round-0 `0` twice;
  camera correct quadrant then aborted by no-shrink guard (expand=1cell on
  2×2 re-covers the region).
Verdict: rejected. Asking the model to spot/count cells in a full-context
image fails exactly where hybrid's progressive upscaling succeeds. Per-call
latency was fine (~0.6–1.2s); accuracy was the problem.

### 13. ACE — Anchored Candidate Elimination (kimi-k3.1-pro proposal)
Consulted via one opencode subagent call (see Appendix A). Method: hybrid
coarse → classical CV (median-background diff >28, dilate, connected
components, box filter 4–40×4–28px) in ±180px window → aligned column
families → VLM eliminates whole candidates (A–D option images, row-context
strips, union on multiple letters, stop at 1) → click candidate bbox centre.
- Detection (Python, `proto/ace.py`): **exact** — 33 boxes detected, family
  = 14 = 7 Outliner rows × {eye, camera} columns, centres exact.
- Elimination v1 (bug: ≤4 cands lumped into one group, looped): 1/5.
- v2 (singleton options, ±30px strips): 2/5 (eye-row3 err0, close-X err1.4;
  all misses err exactly 20px — converged to blue-row eye).
- v3 (full-column tall strips): **3/5, all err 0.0px** (eye-row3, camera-row3,
  eye-row4); eye-row2 err20 (blue row below target); close-X abstained (N).
  ACE stage: 2 calls/target (~1.5s) on top of cached 8-call coarse.
- Rust port (`app/src/locate.rs`, since removed): blur-bg version 1/5 (eye-row3
  hit via hybrid fallback, ACE abstained elsewhere); median-bg version **0/5**
  — elimination overrode a correct hybrid hit (eye-row3: 5.4px → 26.9px) and
  picked blue-row candidates for other targets. Elimination choices are
  high-variance across renderings; 12 candidates detected vs Python 14
  (dilation/median implementation differences).
Verdict: detection stage is valuable and deterministic; VLM elimination is
not reliable enough to override hybrid. Not shipped (hook removed; shipped
locator byte-identical to pre-ACE hybrid, smoke-tested on frozen set).

### 14. AFG — Anchor-First Grounding (qwen4-max proposal)
Consulted via one opencode subagent call (see Appendix A). Method: never ask
the VLM to discriminate identical pixels. (1) Coarse-search for unique anchor
*text* (row/object label) with hybrid-style splits (~3 calls); (2) lock the
row: strip crop → "list row labels" → ordinal → geometric `y_row`, verify
with a unique-text yes/no band check (~2 calls); (3) column lock inside the
single row at 10× upscale, eye-vs-camera are distinct glyphs there (1–2 calls).
Stop: row band ≤1.2× pitch AND label verified AND column band ≤13px.
~6–7 calls typical. No-anchor targets fall back to hybrid (preserves 10/10).
Status: **proposal only, not tested pure.** Requires the query to contain a
unique anchor (our test target strings are ordinal-based, e.g. "second row").

### 15. Synthesis: ACE detection + AFG label-lock + blue-anchor alignment (`proto/ace_afg.py`)
Detection/clustering from #13 (exact candidate centres, row clusters);
identity from **one** VLM call on a clean tall strip (full stack, names
visible): list labels, BLUE_ROW, TARGET_ROW, GLYPH. Alignment: detected
rows ≠ label rows (spurious CV clusters at y=13/45/63/72 shift ordinals —
v1 ordinal mapping scored **0/5**, errs 40–92px), so v2 anchors on the
physically detectable blue-selected row (blue-pixel count per row band):
`target_cluster = blue_cluster + (TARGET_ROW − BLUE_ROW)`, glyph = leftmost
(eye) / rightmost (camera) candidate in the row.
- v2 result: **3/5 strict hits, all err 0.0px** (eye-row2, eye-row3, eye-row4).
  Camera missed by 20px: the model enumerated BLUE_ROW=4 this run vs 3 in
  v1's run (enumeration variance ±1 row breaks offset arithmetic when
  TARGET_ROW isn't miscounted identically). Close-X: TARGET_ROW=0 correctly
  abstained → coarse fallback err 30px.
- Cost: 1 VLM identity call/target (+ cached 8-call coarse; with advisor's
  early-stop coarse ≈4–5 calls, total ≈6).
Verdict: joint-best on tiny icons (tied 3/5 with ACE-Python-v3, different
targets hit), cheapest identity step, but still variance-bound (one
enumeration miscount = one-row miss) and needs a detectable anchor landmark
(blue selection row). Not shipped; best candidate for a guarded Rust stage
if we can make alignment robust (see open ideas).

## Cross-cutting findings

1. **Visibility before discrimination.** Every failure mode traces to asking
   the model to judge a target it cannot yet see (13px icon in a 1873px image
   after gateway downscale, or in an unenlarged inset). Progressive crop
   upscaling (hybrid) is the one mechanism that reliably fixes this.
2. **≤4 images, trivial questions.** 9-image calls score 0; numbered-cell
   replies and 3×3+ choices degrade fast. Binary and 2×2 choices are the
   reliable atoms.
3. **Overlap is the cheapest accuracy we have** (+25% cells: 8→9/10 frozen;
   also protects boundary-straddling targets). But overlap ≥1 cell defeats
   region-shrink accounting (grid_overlay v3).
4. **Identical siblings are the hard core.** Spatial subdivision answers
   "where", not "which one". All 62px-class errors are wrong-row/sibling
   picks among identical glyphs. Feedback refine cannot help (wrong icon
   looks right locally). Identity must come from *something else*: row text
   (AFG), candidate elimination with context (ACE), or non-vision state
   (accessibility tree — see open ideas).
5. **Classical CV detection is exact and free.** Median-diff + CC found every
   glyph centre to the pixel with zero VLM calls. Detection was never the
   problem; *choosing* among detected candidates with the VLM is.
6. **VLM enumeration/counting is ±1 unstable** across runs, renderings and
   phrasings (BLUE_ROW 3 vs 4 on identical input). Any algorithm whose
   correctness depends on exact ordinal counting inherits that variance.
7. **Elimination/verification by the same VLM is bias-prone**: salient
   (blue-selected) rows attract picks; crosshair "OK" false-confirms.
   Unique-text yes/no checks are the reliable exception.
8. **Call latency is dominated by brain/planner HTTP calls in the full
   agent** (see Appendix B), not by grounding calls; grounding improvements
   must be judged on calls×~0.5–2s, and <8 calls/target is the practical cap.

## Open issues / untried ideas

- **Rust hybrid divergence on eye-row2**: Rust binary splits use overlap 0.0
  (`split2(...,0.0)`), Python hybrid uses the configured overlap in binary
  phase too. Rust lands at (1827,497) err363px vs Python (1827,187) err53px
  on that target. Untriaged; changing it needs a frozen-set regression run.
- **Snap-to-candidate (guarded)**: after hybrid, snap the point to the
  nearest CV-detected glyph centre *within* the final ≤100px region. Fixes
  centre-quantisation (5–25px errors) with zero VLM risk; cannot fix
  wrong-sibling picks. Not yet tried in isolation.
- **ACE-detection + one label question, generalised anchor**: replace the
  blue-row anchor with any CV-detectable landmark (selected row, focused
  element outline, scrollbar position) or align enumerations by matching
  detected row count to label count and refusing to guess on mismatch.
- **Pure AFG** (no CV): row-lock purely from label-strip geometry; untested.
- **Accessibility-tree state (`ui_state`)**: AT-SPI tree gives exact
  roles/names/focused element with no vision at all — could make most of the
  above moot for apps that expose a11y (noted during brain-tool design;
  big win if it works under Wayland for target apps).
  **Update 2026-12-19: implemented** as agent tools `ui_state`/`click_text`
  (`app/helpers/atspi_tree.py`, GI Atspi bindings; no extra deps). Verified
  live: gnome-terminal exposes full widget tree; Chromium page content
  (heading/button/link/entry + extents) is exposed when launched with
  `--force-renderer-accessibility=full` (now on agent Edge/Teams launches;
  default-profile launches also get `--remote-debugging-port=9222`, and
  existing logged-in Edge windows are preferred/reused). Blender exposes
  **no AT-SPI tree at all** (custom-rendered UI) — VLM grounding remains the
  only option there. `speak(text)` (EVREN voxcpm2 TTS) added for login-wall
  pauses with desktop-notification fallback.
- **Ensemble ACE+AFG vote**: if both identity methods agree on a candidate,
  accept; else hybrid. Costs +2 calls only on sibling-dense targets.

## Appendix A — advisor consultations (2026-12-19)

One-shot questions via opencode subagents on subscription models; both
prompts contained the full trial history above (numbers as of asking) and
asked for one concrete algorithm + stopping condition. No tool use by advisors.

- **kimi-k3.1-pro** (model `opencode-go/kimi-k3.1-pro`): proposed ACE (#13).
  Tested in Python (3/5) and Rust (0/5); not shipped.
- **qwen4-max** (`opencode-go/qwen4-max`): proposed AFG (#14). Tested only in
  synthesis with ACE detection (#15); pure AFG untested.

## Appendix B — brain model benchmark (for future prompt context)

Tool-calling scenarios (our schemas) + planner + long-context latency on
EVREN gateway. Winner adopted as agent default brain: `qwen3.8-flash-next`
(deepseek-v4.1-flash remains selectable in Settings).

| model | scenarios | planner | long-ctx (~7k tok) | credits/call |
|---|---|---|---|---|
| qwen3.8-flash-next | 3/3, 1.0–2.1s | 7.3s | 9.7s | ~0.0008 |
| deepseek-v4.1-flash | 3/3, 5.2–14.5s | 37.8s | 30.6s | ~0.0008 |
| gemma-4-31b | 3/3, 3.8–4.8s | 19.9s (output burned on reasoning) | — | 0.0002–4 |
| glm-5.3 | 1/3 (503 capacity ×2) | — | — | 0.0058 |
| qwen3-vl-30b (non-thinking, eyes) | 2/3, fails mid-task judgment | — | — | 0.0006 |

`reasoning_effort=low` had no measurable effect. Gateway catalogue source:
`~/repos/evren_catch_up` (model-list sync) / live `GET /v1/models`.

## Files

- Shipped locator: `app/src/locate.rs` (hybrid only; ACE hook removed).
- Prototypes: `proto/hybrid.py`, `proto/feedback.py`, `proto/grid_overlay.py`,
  `proto/ace.py`, `proto/ace_afg.py`; harnesses `proto/eval.py`, `proto/small_test.py`.
- Debug images: `shots/grid_overlay/`, `shots/ace_afg/` (gitignored).
