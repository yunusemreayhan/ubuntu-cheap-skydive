# 7. Canvas drawing, drag/drop and schematic (circuit) drawing

This answers the follow-up question: with the ref-based architecture from `06`, how do
apps that are **canvas / custom-drawn** (Excalidraw whiteboard, Blender, KiCad Eeschema,
LibreOffice Draw, Figma, a game map) get handled — especially drawing, drag-and-drop and
schematic circuit drawing?

The a11y-ref model does not disappear; it changes what the ref points at. A canvas app
has **three separate channels**, and mixing them up is what makes "ask a VLM for x,y"
fail.

## 7.1 The three channels of a canvas app

| Channel | What it is | How the agent uses it |
|---|---|---|
| **1. Chrome** | toolbars, tool palettes, menus, dialogs, properties panels, symbol chooser, status bar (zoom %) | exactly like any app: DOM/CDP refs (web/Electron), AT-SPI refs (GTK/Qt/wx), or OCR/CV + Set-of-Mark IDs when a11y is missing. **No drawing involved.** |
| **2. Surface** | the canvas itself: draw, place, drag, wire, select, pan, zoom | a *viewport transform* (world <-> screen) + explicit geometry actions (`canvas_point`, `canvas_drag`, `canvas_stroke`, `canvas_wire`) + snapping; pointers come from a grounding/pointer model or deterministic world coords, never from "VLM guesses pixels" |
| **3. Document / scene** | the actual data: Excalidraw's JSON elements, a `.kicad_sch` file, Blender's `bpy` scene, nets/labels in the app or on disk | **read it back for verification** (and, when scripting is available, write it programmatically) |

Key insight: a canvas app's **document** is structured even when its **pixels** are not.
Use the document for truth, the chrome for commands, and the surface only for the
pointer gestures that really need pixels.

## 7.2 Canvas world model (the missing piece in the current repo)

Define once, per session:

```rust
struct CanvasView {
    frame_id: u64,             // bumped on every pan/zoom/resize; stale targets rejected
    origin_screen: (f32, f32), // screen px of world (0,0)
    scale: f32,                // screen px per world unit (zoom)
    grid_step: Option<f32>,    // world units, if the app snaps to a grid
    visible_world: (f32, f32, f32, f32),
}
fn world_to_screen(v: &CanvasView, p: (f32, f32)) -> (f32, f32);
fn screen_to_world(v: &CanvasView, p: (f32, f32)) -> (f32, f32);
```

How to get it (in order of preference):

1. **App state**: Excalidraw JSON has `appState.scrollX/scrollY/zoom`; a Blender
   region has `view2d` transform exposed to `bpy`; LibreOffice/UNO exposes the view.
2. **Chrome readback**: zoom % in the status bar (OCR or DOM), workspace dimensions in
   the DOM, a known grid.
3. **Calibrated from two reference points** on the screenshot (grid intersections or
   axis origin), verified with a third.

Consequences:
- The model reasons in **world coordinates** ("place R2 at (120, 80)", "wire from R1
  pin 2 to C1 pin 1"), the framework projects to screen and **snaps** to the grid /
  detected feature.
- Any pan, zoom or tool change bumps `frame_id` — coordinates computed on an old view
  are rejected (`STALE_VIEW`), the same idea as Skydive's `DisplayFrameFence`.
- Zooming is a first-class action: drawing at 100–200 % gives the precision that a
  1280x720 downscaled screenshot cannot. (Skydive's `inspect` pulse and Claude's `zoom`
  tool are the same idea.)

## 7.3 Surface actions (mechanics that actually matter)

| Action | How it is executed | Why this shape |
|---|---|---|
| `select_tool(name)` | chrome ref / SoM / keyboard shortcut (e.g. KiCad `W` wire, `P` place symbol) | tools are buttons; no pixel guessing |
| `canvas_point(target)` | grounding model (GUI-Actor / UI-TARS) or CV candidate list with SoM IDs; returns world coords | pointing is a *search for an element*, answers an ID/feature |
| `canvas_click(point)` | click at projected world point, after snap | |
| `canvas_drag(from, to, opts)` | mouse down, small initial move (to pass drag threshold), interpolated moves (~30–60 Hz), short pause, mouse up; modifier keys held via explicit key down/up | reproduces human drag, works for sliders/moving elements/rubber-band selection |
| `canvas_stroke(points)` | same as drag but a polyline; for freehand/pen tools | Excalidraw freehand, highlighter |
| `canvas_wire(a, b)` | orthogonal/polyline constraint: click start, click corners (or drag segment-by-segment) with the app's wire tool; endpoints snapped to detected pins | KiCad/Eeschema wires are click-click, not drag-drag, and need orthogonal corners |

Rules learned from Skydive / DeskDive / freefall:
- **Stateful held input** (mouse button, modifiers) with an unconditional release on
  pause/stop/error — never leave a button stuck in a drag.
- **Physical takeover**: any real mouse/keyboard activity cancels the gesture and
  releases.
- **Undo as recovery**: capture Ctrl+Z (or the app's undo) as the first recovery step
  after a failed/ambiguous action; snapshot before destructive ops.
- **Action receipt**: `{from_world, to_world, screen_points, frame_id, dispatched,
  button_released, post_frame_id}`.

## 7.4 Precision without coordinates from a chat VLM

For placing/wiring, precision is a *geometry + feedback* problem, not a vision-language
problem:

1. **Candidates, not guesses.**
   - OCR gives every text label box (symbol name, value, pin label, tooltip).
   - Classical CV gives pads/pins (small dark dots/circles), component bodies, grid
     intersections, wire segments (connected components / Hough).
   - `snap(point)` moves a point to the nearest candidate feature within a radius (a
     pin endpoint, a grid intersection, a junction dot). This alone eliminates most
     "off by 5–15 px" misses.
2. **Zoom before fine work.** Zoom to where a pin is ≥ 8–10 screen px, recompute the
   view transform, then act; re-check with a crop after release.
3. **Pointer model for the fuzzy part.** When there is no detectable feature (an icon on
   a toolbar, a handle on a drawn shape), use a trained pointer model — **Dexter-1
   0.8B** (frames + cursor history -> next position + gesture, ~0.8–1 s on a laptop,
   drag/click/scroll in one pass) or **GUI-Actor-2B** (coordinate-free attention head
   over patches). Both are trained for exactly this; the generic 30B chat VLM is not.
4. **Verify geometrically, not by asking "does it look right".** Read the app document
   (see 7.5) or detect lines/junctions in the new crop and compare to the intended
   geometry. Only if neither works, ask a bounded decision model a yes/no with a zoomed
   crop.

## 7.5 Verification per app class

| App | Document readback | Programmatic write (preferred for schematics) | Verification |
|---|---|---|---|
| **KiCad Eeschema** (schematic) | `.kicad_sch` S-expression: symbols (`lib_id`, `at`, rotation), wires (`pts`), junctions, labels, no-connects; third-party parsers (`kiutils`, `kicad-skip`) | generate/edit `.kicad_sch` directly, or drive the GUI for layout; KiCad IPC API / python for supported versions | `kicad-cli sch erc` (electrical rules), `kicad-cli sch export netlist` and compare to the intended netlist, export SVG/PDF or screenshot for layout check |
| **Excalidraw** (whiteboard) | scene JSON (`elements[]` with type/x/y/width/height/points), `appState` (zoom/scroll), localStorage / `.excalidraw` file | import a scene JSON (paste/file) or use the embeddable API; or drive the canvas via CDP pointer events | read scene JSON: expected elements exist, positions inside the intended box; screenshot for human view |
| **Blender** | no AT-SPI (measured in this repo); `bpy` scene accessible via Python Console (`Shift+F4`) or `blender --background --python` | **`bpy` operators / generated scene** — never pixel-drawing for geometry | `bpy` object/bounds/constraints check; render viewport screenshot for visual check |
| **LibreOffice Draw / Inkscape** | UNO API / SVG file | generate SVG/Draw via UNO or file; open and screenshot | SVG structure + screenshot |
| **Generic web canvas (Figma, Google Drawings, custom)** | maybe JS state / localStorage; otherwise pixels | clipboard formats if documented, else GUI only | screenshot crops + OCR/CV + bounded yes/no; geometry diff of detected features |
| **Games / emulators** | none | none | pointer VLA + screenshots; accept lower reliability, confirm risky steps |

## 7.6 Circuit schematic drawing end to end

Two legitimate implementation strategies; pick by what the user actually asked for:

### A. "Produce a schematic" (result-oriented, recommended default)

1. The model writes the **intent** as data: component list (ref, type, value), nets
   (pin-to-pin), layout hints (rows/columns/grid).
2. Generate a `.kicad_sch` from the intent (Python library `kicad-skip`/`kiutils` or a
   template with deterministic positions on a 1.27 mm grid).
3. Open it in Eeschema (or headless):
   `kicad-cli sch erc design.kicad_sch`, `kicad-cli sch export netlist`, then compare
   the exported netlist to the intended nets; fix/iterate on the data, not on pixels.
4. `kicad-cli sch export svg/png` or a screenshot for a visual/layout check (labels
   not overlapping, readable).
5. Deliver the file + the ERC/netlist report. Deterministic, re-runnable, diffable.

### B. "Draw it in the GUI" (interactive KiCad / any schematic app)

1. **Chrome**: open symbol chooser via ref/shortcut, type the symbol name with
   `set_value` (e.g. `Device:R`, `Device:C`, `Transistor_BJT:BC547`), Enter, then click
   the placement point on the canvas (projected world coords, snapped to grid).
2. **Wiring**: select the wire tool (`W`), click the start pin — snapped to a detected
   pin/junction from CV or from symbol pin coordinates in the document — click corners,
   click the end pin; `Esc` to finish; repeat.
3. **Labels/values**: text tool or properties dialog (`set_value`), verified by reading
   the `.kicad_sch` back.
4. **Verify**: after each component/wire group, re-read `.kicad_sch`, run ERC on a
   checkpoint file, and compare nets. On failure: `Ctrl+Z`, zoom into the pin and retry
   (the only region where pixel precision matters is the last ~10 px around a pin).
5. **Cross-check visual**: screenshot after each net; a wire that looks connected but
   is not on the pin shows up as an ERC "unconnected pin" — this is why electrical
   verification beats a VLM judge.

Why not "ask the VLM for the coordinates of the resistor pin"? Because three things are
missing from that question: world coordinates (zoom/pan), feature identity (pin 1 vs
pin 2 of the same glyph), and connectivity semantics (a wire tool snapping to a pin,
not a point in space). The pipeline above supplies all three cheaply.

## 7.7 Freehand drawing / whiteboard (Excalidraw etc.)

- Chrome: toolbar is DOM (CDP refs); properties panel is DOM; canvas is the only pixel
  area.
- Viewport from `appState` (zoom/scrollX/scrollY) in the scene JSON or the embed API.
- Shape actions: rectangle/ellipse/arrow/diamond tools then drag from world point A to
  B; text tool then `type` (DOM text editor or canvas text); freehand = `canvas_stroke`.
- Verification: read `elements[]` from the scene JSON — element types, count, bounding
  boxes, text content, arrow bindings (`startBinding`/`endBinding`) — a *structural
  diff* that needs no vision at all. Screenshot only for aesthetics/overlap.
- Layout heuristics (no overlap, aligned arrows) can be computed from the same JSON.

## 7.8 What this means for the repo (concrete additions)

1. `canvas` module: `CanvasView` (frame_id, transform, grid), `world_to_screen`,
   `screen_to_world`, `snap`, stale-view rejection.
2. Surface tools: `canvas_point(target)` (grounding model or candidate ID),
   `canvas_click`, `canvas_drag(from,to)`, `canvas_stroke(points)`,
   `canvas_wire(a,b,orthogonal)`, `zoom(region)` with world re-projection; plus
   `view_*` actions (zoom in/out/fit, scroll/pan) that bump `frame_id`.
3. A `CanvasDriver` trait per app (pluggable):
   - `read_view()`, `read_document()` (optional), `place_symbol(name, world_pt)`,
     `wire(a, b)`, `undo()`, `verify(expected) -> Receipt`.
   - Implementations: Excalidraw (scene JSON + CDP pointer), KiCad (`.kicad_sch` readback
     + `kicad-cli` ERC/netlist + GUI placement), Blender (`bpy`), generic pixel driver.
4. CV helpers for the pixel fallback: OCR text boxes, pin/pad detection (small blob
   detector), grid detection, wire-line detection (Hough), snap-to-feature; these feed
   Set-of-Mark IDs, not raw coordinates.
5. Pointer model backend (optional): GUI-Actor-2B or Dexter-1 0.8B behind
   `canvas_point` / drag; benchmark it against OCR+CV+SoM on a small schematic/whiteboard
   task set.
6. Verification: structural diff of readback documents first; ERC/netlist comparison
   for schematics; pixel checks only as the last resort.
7. Safety: undo checkpoint before drawing batches; confirmation before Clear/Delete;
   both strategies (A: generate file; B: GUI) expose the same result to the user.

## 7.9 Benchmarks for this area

- **Excalidraw**: "draw a box labelled X with an arrow to a circle labelled Y", "move
  the box", "resize", "add text" — judge by scene JSON structure (element types,
  bindings, texts, bounding boxes).
- **KiCad**: "draw a voltage divider", "add an LED with resistor to +5V", "connect two
  symbols with a labeled net" — judge by exported netlist + ERC + rendered SVG.
- **Generic canvas (Blender or a scratch canvas)**: place/rotate/drag a shape between
  two rectangles — judge by `bpy` bounds or detected geometry.
- Track: success, wrong-sibling/wrong-pin rate, ERC violations, number of undo/recovery
  cycles, wall time, model calls, and whether the view changed mid-action (stale
  rejections).

## 7.10 Summary

- Chrome -> refs / SoM IDs; surface -> world-coordinate geometry actions with snapping,
  zoom, and a pointer/grounding model for fuzzy pointing; document -> readback and
  programmatic generation for verification (and, for schematics, for the drawing itself).
- Circuit schematics should default to **generate `.kicad_sch` + ERC + netlist diff**,
  with the GUI interactive path as a second, fully verified option.
- The one place a VLM/pointer model is still needed is *identifying* a target on a
  custom surface; the one thing you should never rely on is its raw pixel coordinates.
