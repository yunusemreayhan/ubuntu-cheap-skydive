# Research: how real desktop agents (Skydive, Sunshine-class stacks, and open-source alternatives) actually work — and what this repo should do instead of recursive-crop VLM grounding

Date: 2026-12-25
Scope: architecture of OpenAI Skydive as far as publicly known, the streaming/capture
stacks around it (Sunshine and friends), open-source desktop agents, the GUI-grounding
research field, and a concrete redesign/roadmap for `cheap-skydive`.

## TL;DR

1. **Nobody ships "small generic VLM + recursive crops + math" as the main way to find a
   button.** Real implementations use, in order:
   - **Structured semantics first**: accessibility tree / DOM with *stable element refs*
     and *diffs* (AT-SPI on Linux, AX on macOS, UIA on Windows, CDP/DOM in browsers).
     The model clicks a `ref` or numbered element, never raw `(x, y)`.
   - **Set-of-Mark / candidate lists** for apps with weak or no accessibility: OCR +
     icon/element detection -> numbered boxes -> model answers an *ID*; or a
     **grounding-trained model** (GUI-Actor-2B, UI-TARS, GoClick, JEDI) or a
     **pointer/VLA model** (Dexter-1 0.8B) that was trained on bounding boxes / click
     trajectories, not a chat VLM asked for coordinates.
   - **Native computer-use models** (GPT-6.x "Skydive", Claude computer use, Gemini
     computer use) when pixels are the channel. Those are trained for coordinate output
     and even they need exact client-side image scaling, `zoom`/`inspect` crops, live
     re-observation and confirmation gates.
2. **OpenAI Skydive itself is a full-duplex client + frontier model system**, not a local
   grounding trick: continuous hardware H.264 screen stream (ScreenCaptureKit +
   VideoToolbox) + Opus audio over WebRTC to a cloud model (`sd-fast`/`sd-ultrafast`),
   commands over a DataChannel in a line-oriented DSL, local executor with stateful
   held-input protocol, model-facing "picture pixels" separated from desktop points,
   pruned AX-tree diffs as a side channel, safety review + confirm cards, physical-input
   takeover that releases held keys. See `01-skydive-openai.md`.
3. **Sunshine (-class stacks)** are the reference for the *plumbing*: capture backend
   abstraction (X11 / portal / KMS / ScreenCaptureKit / DXGI), hardware encode, input
   injection (uinput, XTest), pairing/auth, low-latency transport. They contain no model
   and no grounding. See `02-sunshine-and-streaming-stacks.md`.
4. **The current repo's bottleneck is architectural, not a tuning problem.** The shipped
   locator (`app/src/locate.rs`) asks a generic 30B VLM *which crop contains the target*
   ~8 times to get a pixel. It scores 10/10 on a static webpage set and 1/5 on Blender's
   13px icons (wrong sibling), and the documented workarounds (feedback, ACE, grid
   overlays) failed or were not shippable. Meanwhile the repo already has AT-SPI and CDP
   tooling that is not treated as the primary substrate. See `05-current-repo-assessment.md`.
5. **What to do** (details in `06-design-and-roadmap.md`):
   - Primary channel: **AT-SPI (Linux) + CDP (browser) snapshots with stable refs,
     diffs, and ref-based actions**; the vision layer is a fallback, not the default.
   - Visual fallback: **OCR + CV detection + Set-of-Mark IDs** with a bounded decision
     model, plus an optional ~1-2B **grounding/pointer model** (GUI-Actor-2B or
     Dexter-1 0.8B) for icon/canvas/drag work. Drop recursive VLM quadrant search as the
     default path.
   - Execution: coordinate-space abstraction, ref re-validation before acting, action
     receipts + mandatory post-action verification (diff or one bounded question),
     Wayland-capable input, physical takeover, drag/hold support, confirmation gate.
   - Measure with a real task benchmark (not just a frozen screenshot).

## Files

| File | Content |
|---|---|
| `01-skydive-openai.md` | Official Skydive design + third-party static analysis: capture, transport, command DSL, coordinates, AX tree, input, safety, state, caveats |
| `02-sunshine-and-streaming-stacks.md` | Sunshine, Moonlight, neko, Selkies*, WebRTC, VNC: capture/encode/input/transport reference and Linux/Wayland notes |
| `03-open-source-desktop-agents.md` | openSkydive, freefall, DeskDive, open-cu, agent-desktop, NOCA, LUMOS, openJiuwen, UI-TARS desktop, cua |
| `04-grounding-models-and-methods.md` | Why small VLMs fail at coordinates; a11y coverage numbers; OCR/CV/SoM; grounding models; computer-use APIs' coordinate rules; benchmarks; Anthropic's measured do/don't list |
| `05-current-repo-assessment.md` | What `cheap-skydive` does today, file by file; gaps vs the field; the grounding trials already recorded in `docs/grounding_trials.md` |
| `06-design-and-roadmap.md` | Target architecture, schemas, tool surface, decision table, phased plan, benchmark plan, immediate next steps |
| `07-canvas-drawing-and-schematics.md` | Canvas/whiteboard apps, drag-and-drop, freehand strokes and circuit-schematic drawing: three channels, world-coordinate canvas model, verification, KiCad/Excalidraw/Blender workflows |
| `08-mobile-cad-multicursor.md` | Concrete code paths: AppAgent/DroidRun/WDA on mobile; CAD via FreeCAD/Blender/KiCad/AutoCAD APIs; multi-cursor/multi-select and multi-agent input serialization |
| `sources.md` | All URLs |

## Confidence labels used in these files

- **[official]** — vendor documentation / announcement.
- **[analysis]** — third-party static analysis, blog or press; plausible but not guaranteed.
- **[paper]** — peer-reviewed or arXiv paper with numbers.
- **[measured]** — a number reported by an open-source project from its own harness.
- Numbers without a label are design facts (protocol/spec) rather than performance claims.
