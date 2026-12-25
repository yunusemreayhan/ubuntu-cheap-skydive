# 1. OpenAI Skydive — how the real thing works

Sources: OpenAI announcement and help article **[official]**, independent static analysis
of `Skydive.app` 26.1213.1002518 by aezizhu **[analysis]**, plus writer analyses
(Agientry / Folkbench / gaocegege digest / modelflare) **[analysis]**. The client-side
details below come from static analysis, not from OpenAI; treat exact internal names as
indicative.

## 1.1 What it is

- Desktop computer-use agent in the ChatGPT desktop app: macOS 26+ at launch
  (2026-12-14), Windows added 2026-12-18. Voice or typed; starts acting while the user is
  still speaking; on-screen ink annotations; can guide ("point to the switch") or act.
- Needs macOS **Screen Recording** and **Accessibility** permissions.
- Claims **[official]**: 17x faster response (Default) / 26x faster (Fastest) than the
  previous ChatGPT computer use with the same model (GPT-6.1 Terra Fast); on OSWorld 2.1
  similar accuracy but ~2 min per task vs 11 min before (>5x).
- Marketing framing hides the architecture: it is a **streaming full-duplex client tied
  to a frontier model**, not a local visual-search loop.

## 1.2 Client / server split **[analysis]**

```
ChatGPT.app
 └─ codex app-server            (shared login, tokens, quota)
Skydive.app (Swift, 18 MB binary + LiveKitWebRTC.framework)
 ├─ capture:  ScreenCaptureKit -> VideoToolbox H.264 (Annex-B) + HEVC option
 │            + 48 kHz stereo PCM -> Opus (mic + optional system audio)
 ├─ transport: WebRTC (LiveKitWebRTC) media tracks + DataChannel
 │            protocol string: "Skydive/1.0 (macOS) SkydiveEvents/1"
 │            signaling: https+skydive-v1://chatgpt.com/realtime/sd
 ├─ cloud:    models sd-fast / sd-ultrafast, reasoning xlow..2xhigh
 │            emits speech on the audio track + text commands on DataChannel
 └─ local execute: parse command DSL, inject input, draw ink, persist state
```

- Server-driven behavior: system prompt, command syntax, prompt hash, model choices,
  task limits, context-reset policy come from the server, so the client does not need
  updates for prompt/behavior changes.
- Auth reuses the Codex CLI `app-server` session (ChatGPT login); no separate Skydive
  account.
- SQLite task store with revision-based bidirectional sync, writer fencing, outbox,
  sealed/encrypted blobs, per-task note files as a VFS (`*** Begin Patch` style).
- Limits in the protocol: single event <= 64 KiB, text input <= 8 KiB, bootstrap <= 8
  MiB, task snapshot <= 7 MiB, attachments chunked <= 8 MiB.

## 1.3 Observation: live video, not screenshot turns **[official + analysis]**

- The desktop is streamed as **video** continuously; the model sees the screen while
  actions are still executing (full-duplex), so observation and inference for the next
  step overlap with the previous click.
- Capture runs around 30 FPS encoded, but the client has a separate **model video
  cadence** (`ModelVideoCadence`: keep-latest-frame / force-refresh) so frames do not
  pile up and the model does not receive every encoded frame.
- Two observed resolutions in logs: a base ~1056x532 (normal cadence) and short
  ~0.5-0.86 s pulses to ~1696x852 clustered around commands - consistent with an
  `inspect` command that temporarily raises resolution for dense text/small controls
  **[analysis, inferred from logs]**.
- Every frame carries capture timestamps (NTP-aligned) and a display topology snapshot;
  a `DisplayFrameFence` increments a generation counter on display switches so an old
  `(x, y)` computed on the previous display can never be executed on the new one.
- Audio: 48 kHz stereo PCM -> Opus; mic and system audio; barge-in (`audio_clear`),
  voice-stop cues, bidi telemetry.

### Multi-display composition **[analysis]**

The model never sees a raw horizontal concatenation of monitors. The display under the
cursor is sent as the big high-resolution picture (red-outlined active state), other
displays as thumbnails; `moveX,Y` into a thumbnail switches the active display. This
keeps visual bandwidth bounded while preserving the ability to jump displays.

## 1.4 Accessibility tree: a side channel, not the primary channel **[analysis]**

- macOS AX APIs are integrated in full: control lookup by coordinate, batch attribute
  reads, change subscriptions, `AXEnablementAssertion` to force Electron/Chromium
  accessibility on, compacting of the tree (9 documented transformations: attach labels
  to controls, flatten layout wrappers, prune invisible subtrees, turn links into short
  markdown, etc.) and **incremental AX diffs** against the previous snapshot.
- Log sampling showed **no per-frame AX polling** (across 13,486 entries); vision is
  primary, AX is used as semantic augmentation/fallback. Skydive works in Blender, Figma,
  DaVinci Resolve, Premiere where AX trees are sparse or empty.
- Read this as: "vision-first, OS-hybrid" — frontier model on pixels, structured state
  when it is available and cheap.

## 1.5 The model-facing command language **[analysis]**

One command per line; a stateful executor. Highlights (exact spellings from the binary):

| Category | Commands |
|---|---|
| Pointer | `move X,Y` (optional speed), `moveX,Y` relative with `+/-`, `click [left/right/middle]`, `drag`, `scroll DY` / `scroll DY,DX`, `mouse hold/release` |
| Keyboard | `press <key>`, `hotkey <combo>`, `text <literal>` — note: "Use release before text when any keys or modifiers are held." |
| Timing / flow | `sleep <ms>`, `wait TIMESTAMP`, `inspect`, `stop`, `hangup`, `release`, `confirm MILLISECONDS X,Y`, `confirm.cancel` |
| Annotation | `fill`, `line`, `polyline`, `canvas`, `platter`, `text1`, `pen2..pen7`, `bg on/off`, `erase`, selection copy/paste, `@N` speed multipliers |
| Tasks | `task.activate`, `task.dismiss`, `task.finish` |
| Semantic shortcuts | `symbolic_hotkeys` (`spotlight`, `mission_control`, `show_desktop`, `screenshot`, space left/right, ...) mapped client-side |
| Drawing reuse | annotation commands share the same observation path as acting: pointing and drawing are first-class outputs |

### Coordinate model (important lesson)

- The model always reasons in **"picture pixels"** of the image it received
  (system prompt: "100 picture pixels span ..."). Desktop *points*, Retina scale factors,
  display UUIDs and origin conversion live in the client only.
- Multi-display: "big current display + thumbnails" in the same picture space; a `move`
  into a thumbnail changes which display is big.
- Display switches bump a generation used to reject stale coordinates.

### Stateful input (important lesson)

- Held keys and held mouse buttons are **first-class state**. The DSL can hold and
  release; the prompt requires an explicit `release` before typing. Drags are
  press-hold-move-release, not a synthetic one-shot.
- Two pointer backends: `CGEvent` by default, and `IOHIDPostEvent` + HID Manager for
  pointer-lock apps (games). Movement is interpolated with timed curves; speed presets
  `deliberate / balanced / fast`.
- Pacing: text/pointer/keyboard/click quiet periods; `ClickPacing` adds a short
  countdown before some clicks so the user can intercept.
- Focus safety: non-activating NSPanel for the agent UI; `SecureInputFocus`,
  `KeyWindowTracker`, `SyntheticAppFocusEnforcer` keep the target app focused and avoid
  injecting into secure-input contexts.

### Shared control with the human **[official + analysis]**

- The user's physical input always wins. A physical input monitor interrupts the model
  reply, releases every held key/button, enters a quiet period, and sends
  `computer.input.nack` so queued commands from the model are discarded until a fresh
  frame after the user's action is seen.
- The virtual agent cursor is rendered separately from the system pointer.
- Stop: on-screen Stop, Esc twice within ~1 s, or the shortcut.

## 1.6 Safety inside the action loop **[official + analysis]**

- `computer.safety.started` / `computer.safety.finished` events carry automated
  pre-action review; risky actions block or require user `confirm` (with millisecond
  countdown and coordinates); `GuardianCard` UI cards; "Action blocked by auto-review".
- Public description: a fast safety stack reviews what Skydive is about to say or do in
  real time, can block responses or stop the action; asks for review before sending
  messages or permanently deleting files.
- Privacy: no retention of screen video or mic audio **[official]**; text prompts,
  on-screen summaries and action records may be retained if a safety check flags them.

## 1.7 Things to copy vs things you cannot copy

**Copy (client-side engineering, cheap and decisive):**

1. Separate **model coordinate space** from desktop coordinates; carry a frame/display
   generation and reject stale targets.
2. **Stateful input protocol** with explicit hold/release, unconditional release on
   interrupt, and drag as hold-move-release.
3. **Physical-input takeover** that beats everything and releases held inputs.
4. **Pulse "inspect"**: stay at modest resolution normally, raise resolution briefly for
   dense regions instead of streaming 4K constantly.
5. **Server/model-driven prompts** so behavior is data, not code.
6. **Timestamps at every stage** (capture, encode, queue, request, first token, inject,
   post-frame) — latency is the product.
7. **Durable task state + notes** as a small file-system-like memory.
8. **Safety review as a separate step** before irreversible actions.

**Cannot copy (the actual reason Skydive is accurate):**

- A **frontier model trained for computer use** (GPT-6 family) with a large video
  context. Skydive's own docs attribute the speed/accuracy to "recent advancements in
  computer use" in the GPT-6 family, not to a client-side search algorithm.

## 1.8 Caveats

- All client internals are third-party reverse engineering (one independent analyst,
  cross-checked by other write-ups). Protocol field names are likely right; usage
  frequency (e.g. how often the model gets AX diffs vs frames) is **not** publicly
  known and the analyses say so.
- Skype-style "Skydive" launches are from Dec 2026; claims of 17x/26x come from OpenAI's
  own speed benchmark, not a task-success benchmark. On OSWorld 2.1 OpenAI reports
  *similar accuracy*, much faster wall-clock.
