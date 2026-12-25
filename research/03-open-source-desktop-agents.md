# 3. Open-source desktop agents — how they actually observe and act (as of 2026-12)

Every project below was read from its public README/docs in December 2026. Focus:
**observation channel, grounding method, action surface, safety, measured numbers.**

## 3.1 openSkydive (ThinkFlowLab) — Apache-2.0

Architecture: Tauri overlay (TypeScript) + Rust core + Python bridge + agent built on
openJiuwen `DeepAgent` and openJiuwen's native computer-use drivers (macOS/Windows/Linux).

- **Observation**: each app's **accessibility tree + screenshots** (single screenshots,
  not a video stream). On Linux it can read AT-SPI on Wayland in the drivers, but
  screenshots and simulated input require an **X11 session**; Wayland is effectively
  read-only.
- **Tools**: `computer_use(title, code)` — the model writes a few lines of Python
  against a `Computer -> App -> Element` SDK with variables kept across calls, decimal
  element refs, paged text reads; and `run_plan` — a multi-step plan in one app in one
  model call, each step addressed **by an element of the tree** with optional check
  (e.g. text that must appear afterwards), halted by failed check / dialog / pause /
  instruction change / element renaming unexpectedly.
- **Verifiable receipts**: dispatch and post-action observation are reported
  separately; **observations show diffs by default**, screenshots only on request.
- **Element-numbered acting**: elements by ref/number, stable for the lifetime of the
  element; before an action the element is read again; tree diffs after actions.
- **Local vision model (opt-in)**: `locate` / `watch_and_click` via **GUI-Actor-2B**
  (coordinate-free attention head; ~5 GB RAM, ~1 s/call; weights ~4.5 GB, not shipped)
  for clicking a described target ("the third star") and repeated clicks. Used in
  practice only for repeated clicking; the cloud model never called it in everyday
  tasks (offered but unused).
- **Numbers [measured]**:
  - Blue-square click benchmark through the app (Claude Haiku 5.5): classic
    screenshot-loop agent **11-16 clicks/min**; v2 + local GUI-Actor model
    **138-221 clicks/min**, 0 misses, cloud cost ~$0.00003/hit vs ~$0.0045.
  - Everyday OSWorld-style tasks (macOS, 9 tasks x 3): v1 23/27, v2 24/27; inbox task
    88 s -> 94 s (v1 -> v2) with far fewer model calls and tool calls.
  - Local LLM (Qwen3.5 9B, Ollama): works for short tasks, 5-9 GB -> 26 GB memory
    growth, form task 2/4.
- **Two agent architectures**: cascaded (ASR -> text brain -> actions) vs end-to-end
  (Gemini Live sees voice + frames). Spoken-task test: both 17/21; end-to-end reported
  "done" on 3 of 4 wrong runs (worse self-verification).
- **Modes/safety**: Act, Background, Dry run, Guide; Private mode (one app); asks before
  risky steps; Esc Esc stop; mouse/keyboard touch pauses.
- **Takeaway**: mainstream design = accessibility tree as the action space, screenshots
  for reading/visual content, local 2B grounding model only as a specialist.

## 3.2 Freefall (walidboulanouar) — MIT

- **Observation**: change-gated, timestamped screen stream (downscaled; not per-frame
  screenshots); the model gets the newest frame + **accessibility text of the app being
  acted on** (never password fields) + per-app notes. Private mode: only one app's
  windows, rest blacked out.
- **Action grammar**: line-oriented commands executed **as each line streams in**:
  `move/click/double/drag/scroll/type/press/hold/release/wait/inspect/say/done/task/note`,
  plus element commands `press #N`, `type #N "text"`, `focus #N`, `point #N` using the
  target app's accessibility elements. Coordinates are **screenshot pixels**, executor
  maps them to screen points. The element is **checked again right before acting** and
  refused if it changed.
- **Models**: planner is any model; a separate **decision model** answers bounded typed
  questions (is this speech for me? is the step done? is this risky? is the plan stale?).
  Real-time computer-use APIs can be used directly (`gemini-computer-use` actions
  converted to commands).
- **Pointer lane (optional)**: **Dexter-1 0.8B** VLA—takes a stream of frames + cursor
  history and answers pointer position + gesture (move/click/drag/scroll) in one
  forward pass; ~0.95 s/step on M1 Pro MLX, ~0.13 s on a 4090 **[measured upstream]**.
- **Safety**: dry-run by default on CLI; confirmation for send/delete/purchase/password;
  Esc twice; physical input pauses; password manager app windows blacked out; typed
  text never logged; no telemetry.
- **Latency [measured]**: first action after push-to-talk p50 ~1.2 s (model-dependent),
  local no-model instant commands ~24 ms, pixel click includes a safety decision (~0.4 s).
- **Takeaway**: strong example of streamed command lines + bounded decision model +
  a11y element refs with re-validation, and of using a tiny VLA for pointer work.

## 3.3 DeskDive (lymvista) — Rust, MIT/Apache-2.0

- Single ~10-14 MB binary; entry points UI / CLI / MCP / ACP / native HUD.
- **Resident single-writer daemon** with `DesktopClaim` (runtime lock), `Owner`,
  `PolicyGate`, `Bounded Hold` (held input limited to ~250 ms default, hard max 1 s,
  **unconditional key release**), `Soft Preemption` (superseded vs paused).
- **Five-role inference router**: `Speech`, `Brain`, `Decide`, `Motor`, `Verify` (only
  Brain is required; default motor/verify run with zero CUDA). This role split is
  exactly the "planner + fast decider + local pointer model + verifier" pattern.
- **Observation**: pixel-free `ObservationIndex` records (up to 64) + viewport tiles
  (up to 16 half-open regions); stale/expired context rejected (`stale_context`,
  `observation_expired`, `stream_stalled`). Frame payload formats RGB3/I420/JPEG/REPT
  under a 32 MiB/session budget, one in flight per recipient.
- **Semantic snapshots**: AT-SPI2 via zbus (Linux), bounded AX worker (macOS),
  out-of-process UIA helper (Windows); separation of `snapshot` vs `focused_entry`;
  excluded/unidentified windows rejected before semantic reads or crops.
- **Backends**: X11 (MIT-SHM, XTest, XI2, AT-SPI2), Wayland (ScreenShot2/portal,
  layer-shell; confirmation fail-closed when physical input origin cannot be verified),
  macOS (ScreenCaptureKit, CGEvent, AX), Windows (Win32, UIA, DWM).
- **Safety**: physical takeover (deadband); instant stop 10-16 ms ack; local `Confirm`
  overlay gate that MCP/synthetic events cannot approve; HUD excluded from frames.
- **Measured [measured]**: X11 1080p capture 5.74 ms, stop ack 10.74 ms, Wayland KWin
  `ScreenShot2` 21.24 ms, Windows daemon start ~872 ms.
- **Takeaway**: the cleanest published decomposition of a desktop agent daemon:
  single writer, capability negotiation, explicit lineage of every action
  (`ProposalOrigin -> EvidenceRefs -> DispatchDisposition -> receipt -> settlement ->
  post-action verification`), and five inference roles.

## 3.4 open-cu (Open Computer Use, ossianravn) — MIT

- Node MCP server + native helpers: **Windows: Rust/UI Automation**; **macOS: Swift
  Accessibility + ScreenCaptureKit**; Linux native helper not yet (WSL2 uses the Windows
  helper).
- **Observation**: a window is read as **compact numbered lines** in the same grammar as
  Codex Computer Use (`2 text field (focused, settable, string) Full name, ID: fullName`),
  then **only the lines that changed** after an action (`+ 52 text ...`, `~ 12 text ...`).
  Element numbers are stable while the element exists. Optional **Set-of-Mark**
  annotated screenshot (`annotate: true`) with numbered badges matching element indices.
- **Targeting modes**: element index; zero-model structured `selector` query; optional
  **Gemini Decision 2 / TypeSafe Jev** "targeting" — describe "the Save button", the
  decision model picks among the candidate elements with calibrated probabilities,
  double-order consistency, destructive-pick check, and outcome `expect` checks
  (text, or visual with screenshot opt-in); otherwise returns candidates and does
  nothing. Local `wait_for` with adaptive polling (0 model calls), and `perform_actions`
  batching with one combined diff + per-step receipts.
- **Acting**: native accessibility actions first (Invoke/Press), physical mouse/keyboard
  only when needed, always reporting how the action was delivered.
- **Safety**: overlay visible to user, hidden from screenshots; Esc guard stops actions
  for 20 s; approvals; prompt-injection hygiene (strips zero-width/bidi, fences untrusted
  text, instructs model to treat UI text as data).
- **Measured [measured]**: window reads ~50 ms; decision-model target ~230-360 ms.
- **Takeaway**: the "a11y tree as text + diff + stable ids + optional bounded decision
  model for targeting" pattern, plus SoM screenshots for unlabeled icons.

## 3.5 agent-desktop (vercel-labs) — Apache-2.0

- Pure accessibility tree, **no screenshots, no pixel matching, no model inside**: JSON
  snapshot with `ref_id` for each actionable element; refs are bound to a snapshot id
  (`@s8f3k2p9:e8`); stale/ambiguous refs are rejected with explicit errors; act, then
  snapshot again to verify.
- **Headless by default** (uses the accessibility API without moving pointer or taking
  focus); `--headed` for physical input. Platform adapters: AX (macOS), UIA (Windows),
  AT-SPI (Linux; X11 and Wayland). 61 commands (observe / act / windows / notifications
  / clipboard / wait / sessions / sandbox).
- Dense-app pattern: `snapshot --skeleton` to map, then drill into a sub-ref.
- **Takeaway**: the discipline of snapshot-scoped refs and explicit STALE_REF /
  AMBIGUOUS_TARGET outcomes; also its limit — it cannot handle canvas/custom UIs at all.

## 3.6 NVIDIA NOCA (Open Computer Agent) — controller architecture

- Separates **observation, action validation, native execution, cleanup**; a supervised
  child process owns native accessibility objects.
- Retained observations (screenshots or accessibility trees) with TTL/count/byte bounds;
  a **reconciler** resolves a request against saved state: semantic refs or visual
  targets, freshness and display generation checks, normalizes keys/coordinates, and
  rejects unsupported capabilities before dispatch.
- Resource scheduler with leases/claims, epoch counters, idempotency keyed requests,
  successor observation after each action.
- **Takeaway**: contracts for the server-side of an agent (reconciliation/preflight/
  epoch/successor observation) that prevent stale-target mistakes.

## 3.7 LUMOS (paper, arXiv:2606.30697) — semantic OS layer

- Converts native a11y metadata + browser UI structure into **semantic blueprints**:
  stable element ids (`A2`, `W3`), role/name/value, bounds, action affordances, window,
  URL, focus context.
- **Live semantic pointer grounding**: ask the OS which UI element is at/near the
  cursor (`ElementFromPoint`-style) instead of cropping the screen and asking a VLM.
- Planner emits **one JSON action per step** from a constrained schema, then re-observes
  (no multi-step scripts); memory/repair layer tracks typed text, repeated failures;
  safety layer with confirmation for destructive actions.
- **Takeaway**: element-at-point queries and one-action-per-observe discipline; also an
  honest statement that semantic blueprints depend on a11y quality and screenshots
  remain necessary for canvas/custom apps.

## 3.8 openJiuwen computer-use + harness paper (arXiv:2611.36988)

- Engine layers: interfaces / agent / engine (target identity, observations, op routing)
  / OS adapters (macOS, Windows, Linux). **Accessibility-tree first**: elements numbered
  with decimal refs; `element(path)` queries; paged text reads; menu reads.
- **Receipts**: dispatch and post-action observation reported separately; observations
  show diffs by default, screenshots requested explicitly; background-first input with
  optional `window=` scope.
- **Single-tool code execution**: the model writes Python against `Computer -> App ->
  Element`; variables persist across calls; one call can do a multi-step workflow.
- **Harness paper [paper]** (OSWorld-Verified **93.5%**, +3.3 pp over best leaderboard
  entry, +10.1 pp over Anthropic's own agent with the same model):
  1. State & context management: fixed task facts, bounded screenshots, budget/unsaved
     work/repeated-failure tracking.
  2. **Probing before acting**: read-only pass to check the task is feasible on this
     machine; end as infeasible only with evidence.
  3. **Verifying after acting**: every desktop action reports what it actually did with
     an explicit mark and a fresh capture of its window.
  Removing any one mechanism lowers accuracy or raises cost.
- **Takeaway**: verification-after-acting and stable refs are what lift OSWorld scores;
  no extra model calls needed in the main loop.

## 3.9 UI-TARS desktop and trycua/cua

- **UI-TARS Desktop** (ByteDance): Electron operator over a local computer, local
  browser, or remote VM/browser behind one interface; typed action schema carrying both
  normalized and raw pixel coordinates. Vision-only observation by default (a weakness
  versus hybrid designs). Its model family (UI-TARS-7B-SFT etc.) is trained for GUI
  grounding and reaches 89.5 on ScreenSpot; 72B ~38 on ScreenSpot-Pro.
- **trycua/cua**: Rust MCP driver (`cua-driver`) with AX/UIA/AT-SPI trees + window-scoped
  screenshots, snapshot-keyed AX handles, per-session agent cursors; pull-based
  screenshots per step; flat verb strings. Its small-tree heuristic routes
  Blender/games/Electron to pixel clicks — production evidence that hybrid per-window
  structured + pixel fallback is what real stacks do.

## 3.10 Cross-project patterns

| Pattern | Where | Status |
|---|---|---|
| A11y tree / DOM as the primary action space with stable refs | openSkydive, freefall, open-cu, agent-desktop, DeskDive, openJiuwen, LUMOS | universal |
| Diff only changed lines after each action | open-cu, openSkydive, DeskDive, Skydive AX | common |
| Screenshots as reading content and fallback | all | universal |
| Set-of-Mark numbered candidates (model picks ID) | open-cu, OmniParser, Skydive annotations | common for icons/canvas |
| Specialized small grounding / pointer model | openSkydive (GUI-Actor-2B), freefall (Dexter-1 0.8B) | growing |
| Bounded decision model for yes/no/choice/risky/verify | freefall, open-cu (Gemini Decision 2 / Jev), DeskDive (Decide/Verify roles) | growing |
| Verify after acting, receipts, re-check target before acting | openSkydive, freefall, openJiuwen, DeskDive, NOCA | best practice |
| Physical takeover + unconditional release + stop hotkey | Skydive, DeskDive, freefall, open-cu | universal in serious projects |
| Confirmation gate for irreversible actions | all | universal |
| Recursive crops of a screenshot with a generic VLM as the main grounding method | — none found | only this repo |

## 3.11 Numbers worth remembering

| Project | Metric | Value |
|---|---|---|
| openSkydive | clicks/min classic vs +local model | 11-16 vs 138-221 **[measured]** |
| openSkydive | local GUI-Actor-2B locate | ~1 s/call, ~5 GB RAM |
| open-cu | window read | ~50 ms **[measured]** |
| open-cu | decision-model target pick | ~230-360 ms **[measured]** |
| DeskDive | X11 1080p capture / stop ack | 5.74 ms / 10.74 ms **[measured]** |
| freefall | Dexter-1 step | ~0.95 s M1 Pro MLX, ~0.13 s 4090 **[measured upstream]** |
| openJiuwen harness | OSWorld-Verified | 93.5% **[paper]** |
