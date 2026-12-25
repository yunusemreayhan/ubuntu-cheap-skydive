# 0. Plain-English explainer (Q&A)

Not a research paper — just the same findings in simple words, with web links for each
answer. Full details and numbers are in `01`-`07`.

## Q: Why did "ask the small vision model for the button's (x, y)" fail?

A: A language/vision model is good at *talking about* a picture, not at *measuring*
pixels. It looks at a downscaled photo of your screen and tries to guess a coordinate;
small buttons and identical icons come out a few to a few dozen pixels off, and it
cannot tell "the second eye icon" from "the third eye icon".

Sources:
- Anthropic's own guidance: raw/unscaled screenshots are "the single most common cause
  of poor click accuracy"; small targets fail first — https://claude.com/blog/best-practices-for-computer-and-browser-use-with-claude
- Explainer (pixel grounding vs accessibility tree) — https://www.utilix.tech/blog/computer-use-agents-screenshots-accessibility-trees-grounding
- Visual explainer with a click-error simulation — https://llm.guide/computer-use-agents
- Short course reading (pros/cons of screenshots vs accessibility tree) — https://cseweb.ucsd.edu/~yiying/cse291a-fall25/reading/cua.pdf

## Q: Then how do real agents find the button reliably?

A: They mostly **don't look at a picture to find it**. Every operating system already
keeps a list of every button/field/menu for screen readers (called the *accessibility
tree*; web pages have the *DOM*). Each entry has a name, a role and an exact box. The
agent reads that list and says "click the button called Send", and the OS clicks the
right thing. It is like picking item #7 from a printed menu instead of pointing at a
photo of the menu.

- agent-desktop: "no screenshots, no pixel matching" — https://github.com/vercel-labs/agent-desktop
- open-cu: window shown as numbered text lines, only diffs after actions — https://github.com/ossianravn/open-computer-use
- openSkydive: reads each app's accessibility tree + screenshots — https://github.com/ThinkFlowLab/openSkydive/blob/main/docs/architecture.md
- OpenAI Skydive: reverse-engineered client (video to a frontier model, AX tree as a side channel) — https://github.com/aezizhu/skydive-reverse-engineering

## Q: What if the app has no such list (a canvas, a game, Blender)?

A: Two fallbacks used by everyone:

1. **Numbered boxes (Set-of-Mark).** Use OCR (text) and a simple icon detector to put
   numbered boxes around every candidate, then ask the model "click number 7" — it
   picks a number, never a coordinate. -> https://github.com/microsoft/OmniParser ,
   https://arxiv.org/abs/2408.00203
2. **A model trained for pointing.** Small dedicated models (GUI-Actor-2B, UI-TARS,
   GoClick, Dexter-1 0.8B) were trained on millions of "picture -> where is it"
   examples, so they point much better than a generic chat model. ->
   https://arxiv.org/abs/2506.03143 , https://huggingface.co/SteelmanLabs/Dexter-1-0.8B

## Q: And a circuit drawing (KiCad) or a whiteboard (Excalidraw)?

A: These apps keep the drawing as **data on disk**, not just pixels:

- KiCad writes `.kicad_sch` text files (components, wires, labels) and has a checker
  for electrical mistakes: `kicad-cli sch erc` and `kicad-cli sch export netlist`.
  -> https://dev-docs.kicad.org/en/file-formats/sexpr-schematic/index.html ,
  https://docs.kicad.org/10.0/en/cli/cli.html
- Excalidraw writes a JSON scene (`elements[]` with type/x/y/width/height, plus
  `appState.zoom/scrollX/scrollY`).
  -> https://plus.excalidraw.com/docs/sdk/codebase/json-schema

So the reliable way to "draw a schematic" is: write the file (or the app's own
scripting), open it, and let KiCad's ERC/netlist tell you if it is electrically correct
— instead of moving a mouse over a blurry screenshot. If you must mouse-draw in the
GUI, zoom in, snap to the grid/pins the detector found, drag, and then read the file
back to check what actually got drawn.

## Q: Why does zooming/snapping appear everywhere?

A: Because a few pixels of error only matters when the target is tiny. Zooming makes a
pin 10–20 screen pixels wide; snapping jumps to the exact pin/grid point the computer
detected. That is the same reason Skydive briefly raises its video resolution for
"inspect" and Claude has a `zoom` tool. -> https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool

## Q: Are there official docs for the coordinate rules?

A: Yes:
- Claude computer use: coordinates are in the pixels of the *returned screenshot*; the
  app must pre-resize and scale them back —
  https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool
- Gemini computer use: coordinates are 0–1000, the client scales them to the screen —
  https://ai.google.dev/gemini-api/docs/computer-use
- Anthropic best practices (resize/scale, text-before-image, tiles and coordinate grids
  did *not* help) —
  https://claude.com/blog/best-practices-for-computer-and-browser-use-with-claude

## Q: Did this come from a Google / ChatGPT Q&A?

A: No. These notes come from reading the projects' own READMEs/docs, vendor
documentation, peer-reviewed/arXiv papers and one independent reverse-engineering
write-up, all fetched directly (see `sources.md`). The plain-English links above were
found with web search afterwards, to give easier reading.
