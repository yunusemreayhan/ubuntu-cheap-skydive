# 8. What implementations actually do: mobile, CAD, multi-cursor / multi-select

Read directly from source code / project docs on 2026-12-25. This file exists because the
previous summary was too abstract: here are the concrete code paths.

## 8.1 Mobile (Android) — the easiest case, not the hardest

Almost every Android agent does the **accessibility-tree-first + numbered elements**
loop, because Android exposes the full view hierarchy cheaply. Reference implementation:
**AppAgent** (`scripts/and_controller.py`, `scripts/task_executor.py`, TencentQQGYLab /
CHI 2025) — code read directly:

1. **Capture**: `adb shell screencap -p /sdcard/...png` then `adb pull`;
   `adb shell uiautomator dump /sdcard/...xml` then `adb pull`.
2. **Parse XML** (`ET.iterparse`): the `uiautomator dump` hierarchy gives, for every
   node: `text`, `resource-id`, `class`, `content-desc`, `clickable`, `focusable`,
   `scrollable`, and `bounds="[x1,y1][x2,y2]"`.
   `traverse_tree()` collects nodes where `clickable="true"` (and separately
   `focusable="true"`), takes the bbox **center**, and de-duplicates nodes whose centers
   are within `MIN_DIST` (30 px) so the same widget is not labelled twice.
3. **Label the screenshot** (`draw_bbox_multi`): draws numeric tags on the screenshot
   (clickable red, scrollable blue). The VLM sees only this annotated image.
4. **Model output is an index, never a coordinate**:
   `tap(element: int)`, `text(element: int, text_str: string)`,
   `long_press(element: int)`, `swipe(element: int, direction, dist)`.
5. **Controller resolves index -> center -> ADB**:
   `tl, br = elem_list[area - 1].bbox; x, y = (tl[0]+br[0])//2, (tl[1]+br[1])//2;
   controller.tap(x, y)` and `tap` is `adb shell input tap x y`.
   Text: `adb shell input text "..."`; long press is
   `input swipe x y x y 1000`; swipe is `input swipe x y x2 y2 400`; back is
   `input keyevent KEYCODE_BACK`.
6. **Element identity** for memory/documentation (`get_id_from_element`): sanitized
   `resource-id` if present, else `class_width_height` (+ short `content-desc`).
7. **When the tree misses something** (WebView, custom-drawn widget, game): the prompt
   offers `grid()`; the screenshot gets a grid overlay and the model picks
   `tap_grid(area, subarea)` where `subarea` is one of 9 named positions in that cell.
   Known limitation: in grid mode AppAgent's prompt has no `text()` action at all.
8. **DroidRun (Mobilerun)** does the same thing on-device with an
   **AccessibilityService**: a "Portal" app extracts interactive elements + metadata and
   receives commands over ADB; tools are `get_clickables()`, `tap_by_index(index)` which
   resolves the index to `(x, y)` via `ctx.ui.get_element_coords()` and calls
   `driver.tap()`, `type_text(text, index)`, `swipe(...)`, `press_key(...)`. Their
   Manager/Executor split (planner + one-action executor) is reported at 91.4% on
   AndroidWorld.
9. **iOS** has no public accessibility automation API for outside processes. Real tools
   run an **XCUITest runner on the device** — WebDriverAgent (Appium) — which snapshots
   `XCUIElement` into an XML/JSON tree (`type`, `label`, `value`, `identifier`, `rect`)
   and accepts tap/type/swipe over HTTP (port 8100). `idb`'s accessibility commands
   work on **Simulators** only; HID input synthesis works on devices too. Newer tools
   (e.g. iphone-control) use system accessibility/HID directly on iOS 27+, WDA on 17–26.

**Why mobile is "easier" than desktop in the papers**: every normal app is built from
standard widgets, so `uiautomator`/AccessibilityService enumerates all buttons with
bounds and text. Desktop apps can be custom-drawn (Blender, canvases), where the tree is
empty and you are back to the grid/SoM/vision fallback — the editor/game/WebView case on
Android exactly matches the Blender/Excalidraw case on desktop.

## 8.2 CAD tools — real automation is code/API, not mouse drawing

No serious CAD agent drags a cursor on a canvas to build geometry. They all talk to the
application's programming interface and read back geometry/renders.

| Tool | Interface actually used | Evidence |
|---|---|---|
| **FreeCAD** | Python API inside the app: `doc.addObject("Part::Box", ...)`, `doc.recompute()`, `Part`/`Sketcher` modules | CAD-Assistant (ICCV 2025) generates **Python code actions** executed in a Python interpreter with FreeCAD; tools: sketch-from-image parameterizer, solid recognizer (JSON + 4 renders), constraint checker, cross-section extractor; feedback = execution output + renderings; SGPBench 2D 0.791 / 3D 0.857 with GPT-4o vs 0.686 / 0.782 without tools. FreeCAD MCP servers run a Python/XML-RPC bridge (port 9875) or TCP socket bridge (9876) that executes Python in FreeCAD's main thread; embedded bridge is Linux-headless only. |
| **Blender** | `bpy` Python executed **inside** the running Blender | Blender MCP addon: TCP JSON server on localhost:9876, request `{"type":"execute","code":"..."}` -> `exec(code, namespace)` with a `result` dict; because `bpy` is not thread-safe the socket thread queues jobs and the main thread runs them via `bpy.app.timers.register()`; tool `execute_blender_code`, screenshot tool; an optional safe mode restricts imports. |
| **KiCad (schematic/PCB)** | `.kicad_sch` S-expression file + `kicad-cli` | File format docs: symbols/wires/junctions/labels as text; `kicad-cli sch erc` (ERC report, exit code 5 on violations with `--exit-code-violations`), `kicad-cli sch export netlist` (kicadsexpr/kicadxml/spice/...). |
| **AutoCAD / ZWCAD / GstarCAD / BricsCAD** | COM automation / native command layer / AutoLISP | multiCAD-mcp: "efficient COM-based architecture", 7 unified MCP tools wrapping 56 CAD commands (draw, layers, entities, blocks, files); cadbridge-mcp edits a live DWG in AutoCAD/CAD&PILLAR directly ("no COM, no DXF"); standard AutoCAD automation is AutoLISP/ActiveX/COM/.NET. |
| **Rhino / 3ds Max / SketchUp / Maya / Fusion / C4D / Houdini / QGIS** | in-app script engine reachable over a local socket | omnibridge-mcp: one JSON request per TCP connection, `op: exec`, `mode: read|modify` (modify wrapped in the host's undo step), `op: screenshot`; a per-host shim pumps queued jobs on the main thread (Blender timers, Qt QTimer, `InvokeOnUiThread`, `executeDeferred`, ...). |
| **OpenSCAD / CadQuery / build123d** | the file *is* code | just write the script and render. |

Why: CAD geometry is numeric (coordinates, constraints, dimensions). A VLM/LLM is good
at computing and emitting numbers (`length=10`, `radius=25`, `constrained sketch`), the
CAD kernel is exact. Mouse dragging on a zoomed viewport adds only error and no
information. Even for a GUI user-facing goal, the agent does:
`plan -> Python/COM/LISP code -> run in app -> read back geometry / render / ERC / netlist
-> inspect and fix -> repeat`.

GUI clicking is reserved for the small parts no API covers: menus/dialogs, placement
preview, file pickers, license prompts. In those cases the click is on a *named button or
a listed menu item* (chrome), not on a computed canvas coordinate.

## 8.3 "Multi-cursor" / multi-select — what it is and how agents do it

### In text editors (VS Code, Cursor, etc.)

- Multi-cursor is **an editor-model feature**, not multiple OS pointers: the editor keeps
  a list of selections (cursor positions). Typing/deleting applies the same edit at each
  selection; that is why one keystroke fans out to N places.
- Creating them is commands/shortcuts: `Ctrl+D` add next occurrence, `Ctrl+Shift+L` add
  all occurrences, `Alt+Click` add cursor, `Ctrl+Alt+Up/Down` add cursors above/below,
  `Ctrl+Shift+Alt+Down` column selection, Escape collapses to one.
- **How an agent uses it**: usually it does **not** simulate multiple cursors at all.
  It calls one command/API with the same effect:
  - edit the file/text directly (the preferred path), or
  - one find-and-replace-all / refactor action, or
  - GUI-only route: open command palette -> "Select All Occurrences" / "Add Cursor
    Below" -> **one** normal typing action, and the editor replicates it at every
    cursor.
- That is also why "multi-cursor" is not a grounding problem: the cursor positions are
  internal state, and the agent drives the *command*, not N coordinates.

### In canvas / CAD (multi-select, batch edits, duplicate across points)

- Selection is a **set in the document model** (Excalidraw `selectedElementIds`,
  Blender `obj.select_set(True)`, CAD selection set). Batch operations run over that
  set: `for obj in selected: ...` or a menu command acting on the selection.
- Agents create the set via API (`select_by_type`, pattern select, iterate by name) or
  via UI shortcuts (`Ctrl+A`, rubber-band drag, Shift/Alt+click a list of elements).
  Duplicating/arraying is a command (`array`, `duplicate`, Python loop), never N separate
  drags.
- In Excalidraw the whole scene (`elements[]`, `appState.selectedElementIds`) is JSON —
  select/batch-edit is a field edit or an app command.

### Several agents / cursors on one desktop

- The OS has **one real pointer**, so real projects serialize input:
  - DeskDive: single-writer daemon with a `DesktopClaim` runtime lock; one process owns
    the desktop input at a time.
  - Skydive: one session per account (`rtc_reservation` mutex); a separate **virtual
    cursor** is drawn for the agent while the physical pointer is tracked separately;
    physical input interrupts and releases held inputs.
  - cua-driver: per-session agent cursors in the background (headless accessibility
    actions) so sessions do not fight over the system pointer.
- Multi-cursor/multi-selection therefore means "one controlling agent, many targets in
  the app's model", or "isolated sessions with separate virtual cursors", not many real
  mice.

## 8.4 Summary table (what to build in cheap-skydive)

| Domain | Primary channel | Fallback | Never |
|---|---|---|---|
| Android | AccessibilityService/uiautomator XML (resource-id/text/bounds) -> numbered elements -> ADB/WM action | screenshot + numbered grid/SoM for WebView/canvas | VLM guessing (x,y) |
| iOS | XCUITest runner (WDA) tree; or HID + screenshot | OCR/CV + HID coordinates | assuming an open a11y API on device |
| Scriptable apps (Blender, FreeCAD, Rhino, KiCad, ...) | in-app code bridge (socket/XML-RPC) or file format + CLI check | GUI chrome clicks | drawing geometry by mouse |
| Web / PWA | CDP/DOM refs | screenshot + SoM | scrolling pixels to find a button |
| Canvas / games (no bridge) | OCR + CV candidates (SoM IDs) + pointer model | human-in-the-loop confirm | multi-crop chat-VLM coordinate guessing |
| Multi-cursor / multi-select | app command / API over a selection set | shortcut sequence + single edit | simulating multiple pointers |
| Multi-agent | single-writer lease, virtual cursors | serialized queue | two real cursors |

## 8.5 Sources

- AppAgent code (and_controller.py, task_executor.py, self_explorer.py) and README:
  https://github.com/TencentQQGYLab/AppAgent
- AppAgent write-up on parser tree + grid fallback:
  https://home.wonlab.top/en/blog/llm-practice/llm-autotest/llm-autotest-series-08-mobile-appagent
- DroidRun Portal / tools / architecture:
  https://docs.droidrun.ai/concepts/portal-app ,
  https://docs.droidrun.ai/sdk/droid-agent ,
  https://droidrun.ai/benchmark/method
- iOS: WebDriverAgent https://github.com/appium/WebDriverAgent ,
  idb UI automation https://fbidb.io/docs/idb/ui ,
  device automation survey/matrix:
  https://github.com/hugues-vnsgn/jev-ios-bridge/blob/main/docs/research/physical-iphone-device-layer.md
- CAD-Assistant (arXiv:2412.13810, ICCV 2025):
  https://arxiv.org/abs/2412.13810 , https://cadassistant.github.io/
- Blender MCP: https://github.com/ahujasid/blender-mcp ,
  protocol: https://www.mcp-for-blender.com/docs/concepts/how-it-works
- FreeCAD MCP bridge architecture:
  https://spkane.github.io/freecad-addon-robust-mcp-server/latest/development/architecture/
- omnibridge-mcp protocol (in-app scripts, COM runners, main-thread pump):
  https://github.com/ayoubmep/omnibridge-mcp/blob/main/docs/protocol.md
- multiCAD-mcp (COM, AutoCAD/ZWCAD/GstarCAD/BricsCAD):
  https://github.com/AnCode666/multiCAD-mcp
- cadbridge-mcp (live AutoCAD DWG): https://github.com/MuhammadAbbasi/cadbridge-mcp
- KiCad: https://dev-docs.kicad.org/en/file-formats/sexpr-schematic/index.html ,
  https://docs.kicad.org/10.0/en/cli/cli.html
- Excalidraw scene schema:
  https://plus.excalidraw.com/docs/sdk/codebase/json-schema
- Multi-cursor semantics/examples: https://anvil-editor.net/tutorials/multiple-cursors ,
  https://koieditor.com/features/multi-cursor-editing
- DeskDive architecture (single writer, DesktopClaim):
  https://github.com/lymvista/DeskDive/blob/main/docs/architecture.md
