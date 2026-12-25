# 5. What `cheap-skydive` does today (code review at 2026-12-25)

Snapshot of the repo, mapped against the reference architectures above.

## 5.1 Inventory

| File | Lines | What it is |
|---|---|---|
| `app/src/main.rs` | 2551 | egui chat-style GUI, sessions list, settings, CLI mode, model pickers, key handling |
| `app/src/agent.rs` | 2302 | brain loop, tool schemas, planner, research sub-agent (web search/fetch), TTS, kiro CLI brain, tool execution, session persistence |
| `app/src/locate.rs` | 381 | eyes model recursive grounding (binary 2-image split -> 2x2 overlapping cells) |
| `app/src/input.rs` | 198 | xdotool input (click/move/key/type/scroll), `wmctrl` window listing/focus |
| `app/src/shot.rs` | 114 | screenshot through the Python portal helper (`app/helpers/shot.py`), window report |
| `app/src/executor.rs` | 223 | fixed-step task JSON runner (older path) |
| `app/src/tasks.rs`, `paths.rs` | 85 + 157 | task files, XDG paths |
| `app/helpers/atspi_tree.py` | 171 | AT-SPI dump / find / click (GI `Atspi`) |
| `app/helpers/page_read.py` | 265 | CDP page text via remote-debugging port, AT-SPI document fallback |
| `app/helpers/shot.py` | 60 | `org.freedesktop.portal.Screenshot` call per screenshot, 30 s timeout |
| `proto/*.py` | ~2000 | grounding experiments: hybrid, feedback refine, grid overlay, ACE, ACE+AFG, quadrants, evaluation harness |
| `docs/grounding_trials.md` | 265 | durable trial report (10 targets frozen set; Blender tiny set 1/5; ACE/AFG not shipped) |

## 5.2 Observation pipeline (as built)

1. `auto_observe` at run start: `atspi_tree.py dump` (budget 6000 nodes, max 300 printed
   lines, depth 14) + `wmctrl -lxG` report. If the tree has no `document web` and fewer
   than 15 "interesting" lines, falls back to a VLM screenshot description.
2. Brain tools: `see` (screenshot describe/read), `click(target | x,y)`,
   `type`, `press`, `open`, `scroll(ticks, target?)`, `wait`, `windows()`, `focus(query)`,
   `ui_state(app?)`, `click_text(text)`, `speak`, `read_page`, `fetch_url`, `research`,
   `run_python`, `done`, `blocked`. Legacy tools (`screenshot`, `locate`, `click_target`,
   `scroll_target`, `open_url`, ...) are still accepted as aliases.
3. `click(target=...)` = screenshot -> `locate::locate` (recursive VLM crop search,
   ~8 calls, upscaled crops to 1024 px) -> `xdotool mousemove + click`.
4. `click_text(text)` = substring match in AT-SPI tree -> `do_action("click")` if an
   action exists, else centre click. `read_page` uses CDP `Runtime.evaluate` /
   `innerText` and scroll-stitching or AT-SPI document text.
5. `open(app)` has hardcoded recipes (Teams PWA with `--ozone-platform=x11
   --force-renderer-accessibility=full`, Edge with `--remote-debugging-port=9222`, xterm
   because GNOME Terminal is Wayland-native and unreachable by xdotool).

## 5.3 Grounding (shipped) vs the field

| | cheap-skydive | Reference implementations |
|---|---|---|
| Primary channel | Generic VLM recursive crops for every `click(target)` | AT-SPI/UI/AX/CDP refs; screenshots fallback |
| Element identity | none (no refs, no snapshot ids) | snapshot-scoped refs (`@snap:e8`, `#N`, decimal refs), stable, re-validated before acting |
| Tree output | prose text dump (<=300 lines), brain must parse and compute centres | compact numbered lines, diffs after each action, fixed schema, token-capped |
| Visual grounding | generic 30B VLM, 8 crops/target | OCR + CV + Set-of-Mark IDs, decision model choice, or grounding/pointer-specialist model (GUI-Actor-2B, UI-TARS, GoClick, Dexter-1) |
| Coordinate model | implicit: screenshot pixels == screen pixels, single display, 1920x1080 assumed in the prompt | explicit coordinate spaces + scale + display generation, multi-display composition (Skydive), scaling formulas (Anthropic/Gemini) |
| Click target verification | none | re-check element before acting; post-action diff |
| Post-action verification | prompt instruction only ("verify"), no framework check | mandatory receipts: dispatch vs post-observation, explicit mark + fresh capture (openJiuwen), diff display (open-cu/openSkydive) |

## 5.4 Action surface gaps

Compared to basic needs and to open-cu/DeskDive/openSkydive:

- **No drag** (`mouse down/move/up`) anywhere in the agent tools or `input.rs`; the
  old task schema has no drag either. Drag-and-drop is impossible today.
- **No held keys/buttons** (no key down/up, no modifier-hold click, no release-on-stop).
- **No set_value / clear field** action; typing relies on whatever has focus.
- **No wait_for / condition wait** (sleeps only; the brain is told to `wait` and re-check).
- **No clipboard** read/write.
- **No window management** (move/resize/minimize/maximize/close) and no background
  (non-focus-stealing) actions; everything goes through xdotool on X11.
- **Wayland**: screenshots need the portal helper (works), but input is X11-only
  (xdotool). Wayland-native windows (GNOME Terminal, native Edge/Teams) cannot be
  driven; the workaround is to force apps to `--ozone-platform=x11` or launch xterm.
  No uinput/ydotool path, no portal RemoteDesktop / libei path.
- **No physical takeover detection**; Stop is a flag checked between tool calls (an
  in-flight locate call can take seconds and still click).
- **No safety/confirmation gate** for destructive actions; only prompt text.
- **No per-window scoping** — AT-SPI dump walks all apps; `click_text` takes the first
  substring match across all apps (ambiguous by construction).
- **Focus**: no focus-precondition check before typing; `focus_window` only via wmctrl
  (invisible for Wayland).

## 5.5 Observation/grounding code specifics and issues

- `locate.rs`: binary half-splits while region >250 px with **overlap 0.0** (Python
  hybrid used the configured overlap) — the documented frozen-set divergence
  (eye-row2 err 363 px vs 53 px). `cells` phase overlap 0.25. Stop at max side <=100 px.
  Upscale small crops to 1024 px. One VLM call per split, temperature 0, 8 max tokens.
- `atspi_tree.py`: budget 6000 nodes, 300 lines, depth 14, child cap 90, app skip list;
  extents from `AT_SPI_EXTENTS_SCREEN`; `click` picks the first match with extents and
  fires `do_action` but does not re-check that the element still exists/changed, and
  cannot disambiguate duplicates.
- `page_read.py`: CDP via `http://127.0.0.1:9222` only (the repo's Edge launches pin
  that port; another agent's Edge also uses 9222 — collision risk noted in the signed-in
  web notes). Text-only; no DOM/role/ref extraction, no element clicking through CDP.
- `shot.py`: one portal Screenshot call per capture (30 s timeout, save+copy temp file);
  black screen when the session is locked -> `loginctl unlock-session` hack in agent.rs.
- Auto-observe heuristic (`interesting >= 15 || has_doc`): good intent, but the threshold
  is arbitrary and the fallback is a VLM description (a 30B summary), not structured
  SoM/OCR.
- The `system_prompt` is a large block of app-specific recipes (Teams click paths, HN
  etc.) and says "The screen is 1920x1080." — brittle, not per-display.
- Brain/eyes model accounting is good (tokens, credits, durations, tool events, saved
  sessions, GUI debugging view) — worth keeping.

## 5.6 Existing evidence from `docs/grounding_trials.md` (why not tune crops further)

- Frozen DigitalOcean 1920x1080 set (10 targets): hybrid 10/10, ~8 calls, ~3.1 s.
- Blender tiny set (5 targets, 13x9/13x11 px icons): hybrid 1/5 strict, errors are
  almost all wrong identical sibling (5-62 px); feedback refine 1/5, confirms wrong
  sibling; numbered-grid overlay 0/3-0/5; ACE (CV detection + VLM elimination) Python
  3/5 exact but Rust 0/5, overrides correct hybrid picks; ACE+AFG synthesis 3/5 with
  0 px error but depends on ±1-stable ordinal counting and a detectable blue anchor.
- Cross-cutting conclusion written by the previous sessions: *spatial subdivision
  answers "where", not "which one"; identity must come from something else (row text,
  a11y state, candidate elimination with context); CV detection is exact and free*.
- So the repo already discovered the field's answer empirically — but only as
  experiments around the crop loop; it did not change the primary channel.

## 5.7 What is good and should be kept

- Working, tested end-to-end GNOME/Wayland screenshot helper and AT-SPI/CDP helpers.
- Session store + GUI transcript with per-tool eyes trace, token/credit accounting,
  settings (model pickers), headless CLI, task JSON runner.
- Auto-observe concept (structured first, screenshot description as fallback) — correct
  instinct, needs a real structured layer.
- Rich experiment record (`docs/grounding_trials.md`, `proto/`) — the negative results
  are valuable and should not be re-litigated.
- Browser launch flags for accessibility (`--force-renderer-accessibility=full`,
  `--remote-debugging-port`), X11 forcing for Chromium PWA as a fallback.
