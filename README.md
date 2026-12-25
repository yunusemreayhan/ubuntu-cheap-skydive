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

## Tried kiro's 5 ideas one by one (`proto/quad.py`, `proto/eval_quad.py`)

| idea | result | verdict |
|---|---|---|
| baseline cells-mode (cells as 4 images, overlap 0) | 7/10, 5 calls, ~2.7s | starting point |
| 1. beam search width 2 (first-token logprobs) | 8/10, 7.2 calls | helps a bit, costs 2x calls |
| 2. overlapping cells (25%) | **9/10**, 7 calls, ~4s | works |
| 3. context padding on cells (0.5 cell + red outline) | 7/10 | no gain, worse on nav links |
| 4. shifted-grid ensemble (from 200-250px) | 7-8/10 | no gain |
| 5. clef verification gate (confidence < 0.6) | 8/10, 5.7 calls | no net gain, slow |
| 2+1 combined | 8/10 | worse than 2 alone |

Also tested: binary splits (2 images, "left half / right half") = 7/10 with overlap 0.15,
single-image quadrant question = 3/10 recursively (great 10/10 at step 0, bad after).

Ground truth note: the original `Contact Sales` bbox was wrong (it pointed at "Get Support").
Corrected bbox = x 1551..1641, so runs before this fix under-counted by 1 on that target.

### Working combination: `proto/hybrid.py` -> 10/10
Binary 2-image splits while the region's longer side > 250 px, then 2x2 overlapping
(25%) cell crops until <= 100 px. **10/10 hits, 8 calls, ~3.1 s per target** on the frozen set.
With overlap 0 it is 8/10, so the overlap in the fine phase is what earns the last two.

```bash
python3 proto/hybrid.py --image shots/frozen_do.png --target "the 'Decline all' button"
```

## Earlier results (`proto/eval.py`, frozen 1920x1080 screenshot, 10 targets)

Hit = final point lands inside the element's bounding box.

| mode | grid | upscale | stop when region <= | votes | hits | mean time |
|---|---|---|---|---|---|---|
| overlay numbers | 2 | - | 24px | 1 | 3/10 | ~2.7s |
| cells (4 images) | 2 | - | 24px | 1 | 5/10 | ~2.4s |
| cells | 2 | 1024 | 24px | 1 | 6/10 | ~3.0s |
| cells | 2 | 1024 | 100px | 1 | 7/10 | ~2.0s |
| cells | 2 | 1024 | 100px | 3 (majority) | 7/10 | ~6.5s |
| cells | 3 (9 images) | 1024 | 100px | 1 | 0/10 | ~2.4s |
| clef `/v1/systemone` choice | 2 | 1024 | 24px | 1 | ~2.5s/call, low-confidence steps predict errors |

Observations:
- One-shot "give me x,y" is hopeless (hundreds of px off). Quadrant recursion is the right idea.
- Passing each cell as its own image beats drawing numbered overlays on one image:
  the VLM reads geometry better than it reads badge numbers.
- 3x3 (9 images) collapses: the model cannot count 9 images reliably. Stick to 2x2 (4 images).
- Image tokens: ~2k tokens / megapixel (480x270 crop = 120 tokens → too coarse).
  Upscaling small crops to ~1024px long side is what makes tiny texts work.
- No need to zoom to 24px: stopping at ~100px is faster and just as accurate (center of
  a 100px cell is still on the button).
- Weak spots: tiny nav text links (Blog, Contact Sales) and identical sibling buttons
  (Decline all / Manage choices). Majority voting helps a bit (fixes sibling mixups).
- clef is a decision model (`/v1/systemone`): `{"model":"clef","state":str,"questions":{id:{type:choice|score|noul,
  instructions, criteria}},"images":[data-url,...]}` → probabilities per option, no free text.
  Good confidence signal (low confidence ≈ error) but slower (~2.4s/call vs 0.4s) here.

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

## Rust app (`app/`)

`cheap-skydive` — an egui desktop window that runs the hybrid locator over a JSON task file.

```bash
cd app
cargo build --release          # binary: target/release/cheap-skydive
# on this GNOME/Wayland laptop the window only appeared when forced to X11:
env -u WAYLAND_DISPLAY DISPLAY=:0 ./target/debug/cheap-skydive
```

- Left: steps list with status icons (`[ ]` pending, `>>>` running, `[x]` done, `[!]` failed),
  live trace lines under the running step, click a step to inspect its log/point.
- Centre: settings (model, binary-until px, stop-at px, overlap, upscale, key check),
  the latest screenshot with a red crosshair on the located click point.
- Bottom: combined log.
- Top bar: task picker (from `app/tasks/*.json`), **Run**, **Stop**.
- Input: `ydotool` (needs `ydotoold` running; socket `/tmp/.ydotool_socket`).
- Screenshot: `app/helpers/shot.py` via xdg-desktop-portal.
- Hidden CLI for testing the locator on an image file:
  `cheap-skydive locate-image shots/frozen_do.png "the 'Decline all' button"`
  (verified 10/10 on the frozen set with the Rust port).
- Sample task `app/tasks/teams_say_hi.json`: Super → type "teams" → open Teams → Chat →
  search "deniz engin" → pick user → type "hi" → Enter.

Task step schema: `{"name": "...", "steps": [{"action": "key|type|wait|click|click_at|move|scroll",
"value": "...", "target": "visual description", "desc": "...", "seconds": 1.0, "button": 1, "x": 0, "y": 0}]}`

## Feedback refine loop (`proto/feedback.py`)

User idea: draw a coloured crosshair on the screenshot, ask the model for a pixel offset
`dx=<int> dy=<int>` (or `OK`), move the marker, redraw in the next colour, repeat.
Images are sent as OpenAI-style `image_url` data URLs in `/v1/chat/completions`.
Full screenshot downscaled to 1536px wide with the marker drawn (a 220px crop around the
marker fails: the model cannot see the target and answers OK immediately).

`proto/small_test.py` (Blender screenshot, 13x9 px Outliner eye/camera icons):
hybrid locator ~4.1 s, feedback refine ~2.3 s (3 calls), total ~6.4 s for the smallest
buttons; hybrid alone lands 5-50 px away, feedback pulls within ~5-15 px.

## Numbered-grid overlay experiment (2026-12-19, negative result)

User-proposed variant: draw proportional numbered squares over the full
screenshot (darker lines only, no context loss), VLM replies only with the
cell number(s) containing the target, redraw finer grids inside the chosen
cells until the cells are target-sized. Tested on the Blender small-icon
targets (13x9 eye / 13x11 camera, `proto/grid_overlay.py`), 3 variants:

| variant | result |
|---|---|
| full-image grid, 12x7 cells (~156px) | model answers `0` (icon invisible at full-screen scale) 3/3 |
| macro 5x3 + inset zoom, 3x3 subdiv | 0/3 hits; landmark row guesses drift off-by-one row (best err 19px) |
| macro 5x3 + inset, 2x2 subdiv, full-cell overlap | 0/3; round-0 `0` twice, then no-shrink abort |

Hybrid baseline on the same targets: 1/3 hits, errs 5.4/25/53px, 8 calls, 4.4s
(and historically hybrid+feedback refine lands within ~5-15px in ~6.4s).
Stopping condition tested: cell short side <=14px (still misses 9px-tall icons:
centre-of-cell error up to ~19px observed); abort on `0`/no-shrink. Verdict:
not adopted — crop-based binary/2x2 decisions win because each round the
target is *upscaled to visibility* before the model must judge it, whereas a
context-preserved overlay asks the model to spot a 13px icon in a 1873px image.

## ACE candidate-elimination experiment (2026-12-19, not shipped)

One advisor query (kimi-k3.1-pro via opencode subagent) proposed ACE: hybrid
coarse-locates, classical CV (median-background diff + connected components)
enumerates whole sibling glyphs in an expanded window, VLM eliminates whole
candidates (A-D options with row-context strips; stop at one candidate).
Python prototype (`proto/ace.py`, tall full-column strips): detection exact
(eye/camera columns), 3/5 strict hits with 0.0px error vs hybrid 1/5 — but
the elimination picks are high-variance: Rust port scored 0/5 and even
overrode a correct hybrid hit with a wrong candidate (31px move). Verdict:
detection stage is valuable, VLM candidate elimination is not yet reliable
enough to override hybrid; ACE hook removed from the shipped locator.
Full trial log (all algorithms, results, advisor consultations):
[`docs/grounding_trials.md`](docs/grounding_trials.md).
Architecture research and redesign plan — how OpenAI Skydive, Sunshine-class streaming
stacks and open-source desktop agents actually do observation, grounding and action,
plus the concrete roadmap for this repo: [`research/README.md`](research/README.md).

## Rust input backend fix

`ydotool` mouse motion/click is not picked up by the X server here (typing works);
so `app/src/input.rs` uses `xdotool` with `DISPLAY=:0` for mouse+keys. The app minimizes
its own window while a task runs (screenshots capture the whole screen) and restores it at the end.
Task step `"exec"` launches a command in the background (used to start the Teams PWA).
Sample task: `app/tasks/teams_say_hi.json` -> message Yunus Ayhan.

## Generic goal-driven agent (`app/src/agent.rs`)

Free-form prompt instead of fixed task steps. A tool-calling "brain" (`deepseek-v4.1-flash`)
drives the desktop through primitive tools; a small VLM "eyes" (`qwen3-vl-30b`) does the seeing.

- Brain tools: `screenshot` (eyes describe the screen in text), `locate` (eyes do the hybrid
  2x2 binary/cells search -> pixel), `click`, `type_text`, `key`, `open_app` (teams/firefox/terminal),
  `wait`, `scroll`, `done`.
- GUI: `Agent` / `Tasks` tabs. Transcript shows brain reasoning (blue), tool calls (cyan),
  tool results, and every eyes step (grey) live — good for debugging failures.
  Settings: Brain/Eye model names, locate knobs, key status, latest screenshot + crosshair.
- Headless for testing: `cheap-skydive agent "say hi to Yunus Ayhan on Teams"`.
- Screen wake: a fully black portal screenshot (idle screen) triggers `loginctl unlock-session` +
  mouse wiggle and a retry.
- Teams is launched with `--ozone-platform=x11` because X11 input (xdotool) does not reach a
  Wayland-native Edge window.
- Verified 2026-12-19: goal "say hi to Yunus Ayhan on Teams" -> opened Teams, Chat, typed "hi",
  Return, confirmed the sent bubble (agent_14.png), called `done`, ~30 brain tokens k / 1.2k.

## Agentic GUI (conversation list + transcript + tool panel)

`app/src/main.rs` rewritten around conversations:
- Left: conversation list (one per goal; saved under `app/sessions/<timestamp>_<goal>.json` on finish, reloaded at start).
- Centre: the root agent transcript (goal, PLAN, brain reasoning, tool calls/results, eyes steps, DONE).
- Bottom (resizable, `tool panel` checkbox): expandable list of every tool call — `#id step · ✓/✗ name(args) · agent · duration · N eyes steps`.
  Expanding a row shows: Used by (brain model → eyes model), args, duration, every eyes line, the screenshot sent to
  the VLM, and the result.
- Top: goal box, Run/Stop, status, token counters, model + locate knobs.
- Each tool call is stored as `ToolEvent { id, step, name, args, agent, eyes[], screenshot, result, duration, ok }`.

## HN test (verified 2026-12-19)

Goal "Open Microsoft Edge, go to https://news.ycombinator.com and summarize the top 5 posts".
The controller planned; the agent launched Edge (dedicated profile `~/.config/cheap-skydive-edge`,
X11, auto-activated), opened the URL, waited, and `read` extracted the list via the eyes model;
`done` returned the 5 posts matching the real front page (Anna's Archive Torrent Swarm Triage,
Muse Glimmer 1.5, Cyberpunk 2077 on M5 Max, Gemini Helium, Ask HN: open models).

## Smart tools: automatic initial observation + OS window awareness

- At the start of every agent run the framework takes an AT-SPI `ui_state` dump + OS window list
  automatically ("auto_observe" tool event #1) and feeds it into the first user message; a
  screenshot eyes-description is taken only as fallback when the tree is insufficient (e.g. Blender
  exposes no AT-SPI tree, or a browser profile launched without the accessibility flag).
- Every `screenshot` result now includes `wmctrl -lxG` data: OS line, every X window's
  class / title / geometry / desktop / [ACTIVE] marker.
- New tools: `list_windows()` and `focus_window(query)` (matches title or class substring, activates it).
- `open_app` is idempotent: if a window of the app already exists it is focused (result says
  "ALREADY OPEN — focused the existing window ..."), else launches and polls up to 20 s for the
  window to exist, then focuses it.
- `open_url`: matches the agent Edge window by profile marker `cheap-skydive-edge` (NOT the
  generic "Microsoft-edge" class, which also matches the Teams PWA), reuses it in a new tab or
  navigates it (validates the active window really is Edge before typing Ctrl+L).
- Verified 2026-12-19: with Edge already on HN, the agent saw it from the automatic observation,
  skipped launching, read the top 5; `focus_window('Hacker News')` focuses the window;
  Teams goal sent "Hi Yunus!" again and verified the sent bubble.

## Chat-style GUI + generic high-level tools + settings + dictation (2026-12-19)

Tools are now generic, high-level actions (the brain no longer sees coordinates or eyes sub-steps):
`see(what?)`, `click(target|x,y)` (locate+click internally), `type(text)`, `press(key)`,
`open(app|url)`, `scroll(ticks, target?)`, `wait(seconds)`, `windows()`, `focus(query)`, `done(summary)`,
plus `ui_state(app?)` / `click_text(text)` (AT-SPI accessibility tree incl. browser page content
with exact element coordinates; agent Edge launches enable `--force-renderer-accessibility=full`,
default-profile launches also `--remote-debugging-port=9222`; existing logged-in Edge windows are
preferred and reused, with VLM `see()`/`click(target)` as fallback when a profile exposes no page
content) and `speak(text)` (EVREN voxcpm2 TTS used to ask the user to log in at login walls).
Old names are still accepted as aliases.

`app/src/main.rs` is now a chat (SMS-like) window:
- Left: Chats list (one thread per conversation; sending a prompt in an existing
  thread continues it as a new turn with the previous turns as context for the
  planner/brain, "+ New" starts a fresh topic; saved in the XDG sessions dir).
- Centre: user prompt bubble on the right; "⚙ Background actions — N tools · M thoughts" collapsible
  showing plan/thoughts/tool calls (each tool expands to everything the eyes model did, the screenshot
  sent to the VLM, and the result); the final answer bubble from `done(summary=...)` on the left.
  While running the activity block is auto-opened with a spinner + current status line.
- Bottom: message input (Enter = send, Shift+Enter = new line) + **Dictate** button.
  While a run is going the window stays visible so you can watch the background
  actions live; it refocuses itself when the run finishes. (records 16 kHz wav with arecord, transcribes via
  `POST /v1/audio/transcriptions` with the dictation model, puts text into the input) + Send.
- Settings window: gateway base URL, reload models from `GET /v1/models`, pickers for the
  Conversation (tool-capable) model, Vision (VLM) model, Dictation (ASR) model, plus locate knobs.
  Saved to `app/settings.json`.
- Tauri v2 conversion was not done yet (still eframe/egui).

## Fixes 2026-12-19 (user trial: typing/Enter in terminal, Stop, multiline input)

- Root cause of "typing into terminal did not work, Enter did not work": open('terminal') launched
  `gnome-terminal`, which is a native **Wayland** window on this session; xdotool (XTEST) keyboard/mouse
  cannot reach Wayland surfaces (same reason Teams was forced to X11). open('terminal') now launches
  `xterm` (X11) — verified: typed `echo hello-from-terminal` + Return, read output back.
- Stop: now stops ALL running conversations (not only the currently selected one) and the agent loop
  checks the stop flag before each tool call too. A tool call already in flight (eyes HTTP request,
  up to ~10-30 s) still finishes before stopping.
- Prompt input is now a wrapping multiline text box (2 rows min, grows with text); Enter = newline,
  Ctrl+Enter = send.

## Installing on Linux

Cheap Skydive follows the usual freedesktop / XDG conventions: the binary
lands in `PREFIX/bin`, the desktop entry, metainfo and icons in the matching
`share/` locations, and all runtime data in the XDG directories below.

### Option A: .deb package (Ubuntu/Debian)

```bash
make deb                                     # builds dist/cheap-skydive_<version>_<arch>.deb
sudo apt install ./dist/cheap-skydive_*.deb  # installs to /usr (pulls runtime deps)
sudo apt remove cheap-skydive                # uninstall (your history in ~/.local/share stays)
```

### Option B: `make install` (any distro)

```bash
make install PREFIX=$HOME/.local   # user install, no sudo (make sure ~/.local/bin is in PATH)
# or
sudo make install PREFIX=/usr      # system-wide

make uninstall PREFIX=$HOME/.local # remove the installed files again
```

### Runtime dependencies

The .deb declares them; for a manual/`make install` setup install:

```bash
sudo apt install xdotool wmctrl x11-utils xterm python3-gi gir1.9-glib-2.0 python3-pil alsa-utils
```

(`xdotool`/`wmctrl` drive X11 windows, `xterm` is the X11 terminal the agent
types into, `python3-gi`+Pillow back the Wayland screenshot helper,
`alsa-utils` provides `arecord` for dictation. `ydotool` is recommended.
Microsoft Edge/Teams are used from `/opt/microsoft/msedge` when present.)

### Data locations (XDG)

| what     | where                                                                |
|----------|----------------------------------------------------------------------|
| settings | `$XDG_CONFIG_HOME/cheap-skydive/settings.json` (~/.config/...)       |
| history  | `$XDG_DATA_HOME/cheap-skydive/sessions/*.json` (~/.local/share/...)  |
| shots    | `$XDG_CACHE_HOME/cheap-skydive/shots/` (~/.cache/...), helpers too  |

Override with `CHEAP_SKYDIVE_CONFIG_DIR` / `CHEAP_SKYDIVE_DATA_DIR` /
`CHEAP_SKYDIVE_CACHE_DIR`. Old repo-relative locations (`app/sessions/`,
`app/settings.json`, `app/shots/`) are still read, so previous dev runs keep
showing up in the history. The screenshot helper (`app/helpers/shot.py`) is
embedded in the binary and materialised into the cache dir, so an installed
`/usr/bin/cheap-skydive` works from any working directory.

### Icon / desktop integration

The emblem (parachute + cursor, `packaging/icons/hicolor/scalable/apps/*.svg`)
is installed in all hicolor sizes plus the scalable SVG; the desktop entry and
AppStream metainfo use the reverse-DNS id
`com.github.yunusemreayhan.cheap-skydive`. Regenerate the PNGs with
`python3 packaging/render-icons.py` (needs `cairosvg`).

## Non-interactive CLI mode

```bash
cheap-skydive run "open Teams and say hi to Yunus Ayhan"   # human-readable progress + answer
cheap-skydive run --json "list the open windows"           # JSON on stdout, progress on stderr
cheap-skydive run --quiet "summarize the top HN posts"     # print only the final answer
echo "open the terminal and run df -h" | cheap-skydive run -   # goal from stdin
cheap-skydive run --brain <model> --eye <model> --max-steps 30 "<goal>"
cheap-skydive sessions list [--json]        # recorded runs (GUI + CLI, same history)
cheap-skydive sessions show 20261219_104558 # replay one record
cheap-skydive sessions delete 20261219_104558
cheap-skydive locate-image <image> "<target description>"
```

Exit codes for `run`: `0` goal done, `1` blocked/failed, `2` usage error,
`3` agent error. Every CLI run is saved into the same session store as GUI
runs (badged `[CLI]` in the GUI, with a `source` field in the JSON) and shows
up in the left history panel — including while the GUI is already open (it
re-polls the session dir every few seconds).

## GUI history grouping

The left panel is the full history (GUI chats and CLI runs). Under
**Group by** you can tick any combination of **Month**, **Week**, **Weekday**
and **Day**; the list then nests collapsible sections in that fixed order
(Month › Week › Weekday › Day) — e.g. Month+Week+Day gives
*December 2026 › 2026 · Week 51 › Sat 19 Dec 2026 › chats*, Weekday alone
groups every Monday together, and no ticks means a flat list. The choice is
saved with the settings. A level that would hold a single group (e.g. Weekday
"Saturday" containing only "Sat 19 Dec") is skipped when a header is already
shown above it, so there are no duplicate indents — but the deepest enabled
level always shows its header, so toggling a grouping on/off is always
visible even when all chats fall on a single day.
Deleting: the trash-can button on a row arms for 4 s
(second click, now shown as a red **?**, confirms) — or right-click a row and choose
*Delete this conversation*. **Delete all** sits at the top of the panel
(two-step confirm) and keeps any currently running chats.
