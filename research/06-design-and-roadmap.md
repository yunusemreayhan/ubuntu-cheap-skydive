# 6. Design and roadmap for cheap-skydive

Goal: a cheap, local-GPU-friendly desktop agent on Ubuntu GNOME that can reliably
*click the right thing, drag and drop, type, and verify* — using small/local models
plus free OS structure instead of asking a generic VLM for coordinates.

Derived from the reference implementations (`01`-`04`). This is the "what to do exactly"
document.

## 6.1 Principles (decided)

1. **Structure first, pixels last.** The agent acts on element refs from AT-SPI (apps)
   and CDP/DOM (browser). Screenshots are for reading content, canvas/custom UIs, and
   fallback.
2. **The model never emits raw pixel coordinates unless no structured path exists**, and
   then under an explicit coordinate-space contract (frame id, display, logical vs
   physical size, scale) with a generation/staleness check.
3. **A screenshot is not an element.** Visual targets become *candidate IDs* (OCR/CV +
   Set-of-Mark) or are grounded by a *grounding-trained* model (GUI-Actor-2B, UI-TARS,
   GoClick) or *pointer VLA* (Dexter-1), not by recursive crops with a chat VLM.
4. **Every action has a receipt and a post-check.** Dispatch and observed change are
   separate facts; "done" needs a verified post-observation.
5. **The human always wins**: physical input pauses and releases held inputs; Esc×2
   stops; destructive actions need confirmation.
6. **Keep it small**: the current repo has grown a research sub-agent, TTS, web fetch,
   kiro CLI, etc. Those are orthogonal to reliability and should stay out of the core
   loop.

## 6.2 Target architecture (four layers)

```
+--------------------------- Agent loop (brain) ---------------------------+
| goal -> one action per turn -> observe -> verify -> repeat / done/blocked |
| tools act on: ref | candidate-id | region | (x,y) in explicit space      |
+-----------------------------------+--------------------------------------+
                                    |
+------------------------ Perception / Observation ------------------------+
| Observation { id, ts, display, logical_size, physical_size, scale,       |
|               focus_window, elements[Element], screenshot_ref }           |
| Element { ref, role, name, value, states, bbox_px, bbox_norm,            |
|           source: atspi|cdp|ocr|cv|som, actions[], confidence }          |
|                                                                          |
| Rung 1: AT-SPI snapshot + diff      (apps, terminals, GTK/Qt/Electron)   |
| Rung 2: CDP AX/DOM snapshot + diff  (browsers, Electron/Teams)           |
| Rung 3: OCR + CV detect -> SoM list (canvas/custom UI, Blender, games)   |
| Rung 4: grounding/pointer model     (odd icon/drag targets, optional)    |
| Rung 0: screenshot/zoom crop        (reading content, last resort)       |
+-----------------------------------+--------------------------------------+
                                    |
+----------------------------- Execution / Input ---------------------------+
| InputBackend: atspi_action | cdp_input | xdotool(X11) | ydotool/uinput   |
|               | portal RemoteDesktop/libei (Wayland)                     |
| - re-validate target just before acting                                  |
| - stateful held keys/buttons, unconditional release, bounded hold        |
| - physical-input monitor -> pause + release + invalidate queued actions  |
| - pacing, drag as hold-move-release, click vs invoke by capability        |
| - ActionReceipt { id, target, dispatch: ok|fail, backend, pre_obs,       |
|                   post_obs, changed, verified_condition }                |
+-----------------------------------+--------------------------------------+
                                    |
+---------------------------- Safety / Policy ------------------------------+
| confirmation for send/delete/pay/submit/credentials; excluded apps;      |
| password fields never read; prompt-injection fencing of UI text          |
+--------------------------------------------------------------------------+
```

Plus a **Decision helper** (optional): a fast boundary-typed model for yes/no/choice
questions ("is the dialog open?", "does the target now show X?", "which candidate
matches?") and a **Verifier** that compares pre/post snapshots first and only calls a
model when structured diff is inconclusive. Open-source reference: freefall's decider,
DeskDive's Decide/Verify roles, open-cu's Gemini Decision 2 / Jev.

## 6.3 Concrete schemas

### Observation & refs

```json
{
  "obs_id": "o_17",
  "ts_ms": 1766000000000,
  "display": {"id": ":0", "logical_w": 1920, "logical_h": 1080,
              "physical_w": 1920, "physical_h": 1080, "scale": 1.0},
  "focus": {"app": "Microsoft Edge", "window_id": "0x...", "title": "..."},
  "source_rung": "atspi",
  "elements": [
    {"ref": "o_17:e42", "role": "push button", "name": "Send",
     "value": null, "states": ["enabled", "focusable"],
     "bbox_px": [1800, 1010, 40, 24], "actions": ["click"],
     "source": "atspi", "enabled": true}
  ],
  "diff_from": "o_16",
  "changes": {"added": [42, 43], "removed": [40], "changed": [12]}
}
```

Rules:
- **Ref = `<obs_id>:<element_id>`**; an action on a ref from an old observation must
  either be re-resolved by (role, name, window, approx bbox) or rejected (`STALE_REF`).
- Diffs are computed server-side (in our process), printed as compact lines; the model
  sees only changed lines plus a stable summary (window list, focused element).
- Text format per element is single-line, capped (e.g. `42 push button "Send" @1800,1010
  40x24 [enabled]`), off-screen/zero-size/unlabeled-layout nodes pruned.

### Tools exposed to the brain

| Tool | Behaviour |
|---|---|
| `observe(app?, window?)` | returns snapshot (text) + optional screenshot; rung chosen automatically: AT-SPI -> CDP -> OCR/CV SoM -> VLM describe. Sets the current `obs_id` |
| `click(ref)` | re-resolve ref, re-validate (still exists, enabled, inside window), invoke native action if available else click centre; returns receipt |
| `click_target(text)` | structured search over current snapshot (role-filtered, scored); if unique -> `click(ref)`; if ambiguous -> list candidates; only if rung 3 is active -> OCR/CV candidates -> decision model / ID |
| `drag(from_ref|point, to_ref|point)` | hold-move-release with intermediate steps; receipt |
| `type(text)` / `set_value(ref, text)` | focus ref (click if needed), select-all, type; verify value if readable |
| `press(key)` | chord support, held modifiers via explicit down/up only if needed |
| `scroll(ref?, dx, dy)` | at ref centre or cursor |
| `wait_for(condition, timeout)` | local polling: text appears/role with name exists/value equals, 50->250 ms backoff, 0 model calls |
| `zoom(region)` | crop at full resolution (vision only) with the coordinate transform applied |
| `point(target)` | optional: pointer-lane / grounding model to return a point on the current frame (used for canvas/games) |
| `open(app|url)` / `windows()` / `focus(query)` / `window(action, ref?)` | keep + extend with resize/maximize/minimize |
| `done(summary)` / `blocked(summary)` | `done` refused by framework if the last action has no successful post-observation and no explicit `force` |

Keep the old aliases accepting tool names for compatibility, but the system prompt
should only describe the new surface.

### Coordinate contract (when pixels are used)

- Every image returned to a model carries `frame_id`, logical size, physical size,
  scale, display id. The model-facing coordinates are **pixels of that returned image**.
- Client maps `screen = img_px * (display_px / img_size)` (separately x/y).
- Any action refers to the `frame_id` it was computed on; if a newer frame exists or the
  display changed -> reject (`STALE_FRAME`) rather than click.
- Pre-downscale to the model budget (Anthropic limits if Claude; for generic VLMs pick a
  fixed budget such as 1280x720 or max-fit), never send native 4K.

### Action receipt and verification

```json
{"action_id":"a_9","target":"o_17:e42","dispatched":true,"backend":"atspi_action",
 "pre_obs":"o_18","post_obs":"o_19","changed":true,
 "verified":{"condition":"message appears in chat","ok":true,"evidence":"o_19:e7 text=..."}}
```

Verification order: (1) structured diff (a11y/CDP) — cheap and exact; (2) screenshot
hash/OCR of the target region; (3) one bounded model question (`decide`). Never rely on
the brain's word.

## 6.4 Grounding strategy decision table

| Target situation | Primary | Fallback |
|---|---|---|
| Native app with AT-SPI tree (GTK, Qt, terminal, Electron with flag) | `click(ref)` / `click_text` over snapshot | OCR/CV SoM |
| Browser / PWA (Edge/Teams/Chrome) | CDP AX + DOM refs (`Runtime`, `Accessibility.getFullAXTree`, `Input.dispatchMouseEvent`; background clicks, no xdotool) | AT-SPI document; OCR SoM |
| Canvas / custom-drawn app (Blender, games) | OCR for text targets, CV detection + SoM IDs, or grounding model (GUI-Actor-2B / UI-TARS) | Dexter-1 pointer lane for drag/continuous work |
| Tiny icon, identical siblings | Snapshot/row context (a11y or OCR text), candidate elimination among *detected* boxes, user confirmation if unsure | Do not blind-click |
| Reading page/document content | CDP text / AT-SPI document text | VLM read of screenshot |
| Anything with raw (x,y) | Only via `point(target)`/`zoom` and an explicit frame contract | — |

## 6.5 What to stop doing

- Recursive quadrant/cell crops as the default `click(target)` path (keep `proto/` as
  archive; do not wire into production).
- Grid overlay over full screenshots, feedback-refine loops, multi-vote ensembles as
  primary (all documented as negative or marginal in `docs/grounding_trials.md`).
- App-specific click recipes in the system prompt.
- Hardcoded 1920x1080 assumption.
- Putting research/fetch/TTS/kiro-CLI complexity in the same loop; move behind
  separate tools/flags (they are fine features, just not part of perception/action).

## 6.6 Phased roadmap

### Phase 0 — Foundations (1-2 days)
- Freeze this design in `docs/`; add `research/` to the repo (done).
- Refactor `atspi_tree.py` output into the `Observation/Element` JSON; add snapshot IDs,
  refs, diffs, compact one-line formatting, per-app/per-window scope.
- Add coordinate/display metadata to screenshot + `wmctrl` report; remove the hardcoded
  1920x1080 from the prompt.
- Add `ActionReceipt` struct and record it in `ToolEvent`.

### Phase 1 — Structured action layer (3-5 days)
- `observe`, `click(ref)`, `set_value`, `press`, `wait_for`, diff display; ref
  re-validation before acting; unique-match handling with candidate list for
  `click_target`.
- CDP snapshot: AX tree + DOM roles/labels with refs; click via `Input.dispatchMouseEvent`
  / `element.click()`; type via `Input.insertText`. Use the existing remote-debugging
  plumbing, but **do not hardcode port 9222** (pick/report per launch; another tool in
  this environment already uses 9222).
- Wayland input backend: `ydotool`/uinput and/or XDG RemoteDesktop portal (libei) for
  click/type/drag; keep xdotool for X11. Decide the default per session type.
- Physical takeover monitor (poll pointer/keyboard activity or evdev) -> pause + release
  all held inputs + mark current observation stale.
- Benchmark A: 20 concrete tasks on real apps (browser, VS Code/Text Editor, Files,
  Settings, Calculator, terminal), measure success, steps, wall time, wrong clicks.

### Phase 2 — Visual fallback (3-5 days)
- OCR: RapidOCR or Tesseract; text candidates merged into the snapshot with
  `source:"ocr"` and boxes; `click_target` can hit an OCR candidate and verify.
- Classical CV icon/element detection (median-background diff + connected components,
  as in `proto/ace.py`; optionally a small detector model) -> **Set-of-Mark numbered
  overlay + candidate list**; bounded decision model picks an ID; never coordinates.
- Benchmark B: the Blender tiny-icon set + 5 canvas/drag targets. Success criterion:
  ≥ 3/5 tiny icons without wrong-sibling clicks and no false "done"; drag & drop works.
- Optional spike: run **GUI-Actor-2B** (HF, ~4.5 GB) or **GoClick** / **UI-TARS-2B**
  locally against the same set; compare accuracy/latency with OCR+CV+SoM. Pick one as
  the `point(target)` backend for canvas apps if it clearly wins. Evaluate **Dexter-1
  0.8B** (via its server) for continuous pointer/drag work if drag on canvas matters.

### Phase 3 — Verification & policy (2-3 days)
- Framework-enforced post-action verification (diff first, screenshot/decide second);
  `done` refused without evidence.
- Confirmation gate for risky verbs/targets (send, delete, pay, submit, password
  fields); excluded-app list; never read password fields; fence UI text as untrusted.
- Bounded decision helper (`decide(question, options)`) for done/risky/which-candidate,
  using a small fast model or local heuristics.

### Phase 4 — Robustness & polish
- Window management actions, clipboard, held keys, click pacing, dry-run/guide modes
  (show where it would act without clicking) echoing freefall/Skydive UX.
- Latency telemetry at every stage (perception, model calls per role, dispatch, verify),
  per-role token/cost accounting (repo already tracks some).
- Multi-display and HiDPI coordinate handling.
- Remove/relocate research/TTS/kiro extras from the core tool loop; keep behind settings.

## 6.7 Benchmark plan (must exist before claiming "better")

1. **Frozen grounding set** (existing 10 targets) — keep as a regression canary only;
   report but don't optimize for it.
2. **Blender tiny-icon set** (5 targets) — strict hit (inside glyph box), wrong-sibling
   counted separately, false-done counted.
3. **Real tasks (OSWorld-style, 15-20 tasks, judge by app state)**: browser form fill via
   CDP, Teams message, Files copy/rename, Settings toggle, Calculator math, scroll +
   read a feed, drag a file/slider, minimize/focus windows.
4. **Drag & drop**: slider, text selection, file drag, canvas shape move.
5. Metrics per run: success (programmatic grader), steps, wall time, model calls per
   role, tokens/credits, wrong-action rate, stale-target rejections, false-done rate.
   Record every tool row (receipts/diffs) for replay like Skydive/freefall do.

## 6.8 Risks and honest unknowns

- **AT-SPI coverage** on the user's actual apps (Edge PWA, Teams, JetBrains?) may be
  partial; CDP covers the browser, but non-browser Electron/Java/Qt apps vary. The
  visual fallback is not optional — it is rung 3.
- **Wayland input**: portal RemoteDesktop/libei requires session consent and is more
  code; `ydotool` needs the daemon running; mixing X11/Wayland input targets is a known
  trap (repo already saw Teams/Wayland and xdotool issues).
- **Local grounding model** quality on the user's GPU: GUI-Actor-2B ~5 GB RAM and ~1 s
  per call is the best documented small option; Dexter-1 needs its own server. Spike
  before committing.
- **Prompt injection** and confirmation UX are future work but must at least be
  designed in (Phase 3).
- The `proto/` negative results are real; do not re-try tiling/grid overlays with the
  current VLM expecting different numbers.

## 6.9 Immediate next steps (what to implement first)

1. `observe()` returning the JSON/compact-line snapshot with `obs_id` + refs + diff, from
   AT-SPI (apps) and CDP (browser), scoped per window.
2. `click(ref)` with re-validation + native action preference + receipt; `wait_for`;
   `set_value`.
3. Wire the brain to the ref-based tool surface; remove hardcoded recipes and screen size
   from the prompt.
4. Wayland input backend + held-state + physical takeover.
5. OCR + SoM candidate list for Blender/canvas; spike GUI-Actor-2B and compare.
6. Benchmarks A and B wired into the repo (`tests/` or `bench/`) so every later change
   is measured.
