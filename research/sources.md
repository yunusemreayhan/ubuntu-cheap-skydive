# Sources (accessed 2026-12-25)

## OpenAI Skydive

- Announcement: https://openai.com/index/meet-skydive/
- Help center (Mac & Windows): https://help.openai.com/en/articles/20001745-using-skydive-on-your-mac
- Learn: https://learn.chatgpt.com/docs/features/skydive
- Reverse engineering repo + analysis:
  https://github.com/aezizhu/skydive-reverse-engineering
  (raw report: https://raw.githubusercontent.com/aezizhu/skydive-reverse-engineering/main/docs/ANALYSIS.md)
- Agientry: https://agientry.com/en/articles/skydive-full-duplex-desktop-agent
- Folkbench: https://folkbench.com/en/research/openai-skydive-realtime-cua-architecture
- ModelFlare: https://modelflare.dev/articles/openai-skydive-architecture
- gaocegege digest: https://digest.hustwj.com/articles/Codex%20%E9%87%8C%E7%9A%84%20Skydive%20%E6%98%AF%E5%A6%82%E4%BD%95%E5%AE%9E%E7%8E%B0%E6%A1%8C%E9%9D%A2%E7%AB%AF%20Computer%20Use%20%E7%9A%84
- Safety architecture (Medium): https://danielko.medium.com/skydive-safety-architecture-first-look-cb9bcf1ae816

## Streaming / capture reference stacks

- Sunshine: https://github.com/SunshineStream/Sunshine
- Moonlight: https://github.com/moonlight-stream/moonlight-qt
- neko: https://github.com/m1k1o/neko
- Selkies: https://github.com/selkies-project/selkies
- ibara (Sunshine/Moonlight forks for agents): https://github.com/mayberrydt/ibara
- Shinken landscape (survey with streaming/capture/a11y-coverage notes):
  https://github.com/Meirtz/Shinken/blob/main/docs/design/landscape.md

## Open-source desktop agents

- openSkydive (ThinkFlowLab): https://github.com/ThinkFlowLab/openSkydive
  - docs/architecture.md, docs/models.md, docs/jiuwen-agent.md, docs/benchmarks.md
- Freefall: https://github.com/walidboulanouar/freefall
- DeskDive: https://github.com/lymvista/DeskDive (docs/architecture.md, docs/benchmarks.md)
- Open Computer Use: https://github.com/ossianravn/open-computer-use
- agent-desktop: https://github.com/vercel-labs/agent-desktop
- NVIDIA NOCA architecture:
  https://docs.nvidia.com/noca/docs/how-it-works/controllers/computer-architecture
- openJiuwen computer-use: https://github.com/openJiuwen-ai/computer-use
  (also https://gitcode.com/openJiuwen/computer-use)
- openJiuwen harness paper (arXiv:2611.36988):
  https://arxiv.org/abs/2611.36988
- LUMOS (arXiv:2606.30697): https://arxiv.org/html/2606.30697
- UI-TARS Desktop: https://github.com/bytedance/UI-TARS-desktop
- UI-TARS model paper (arXiv:2501.12326): https://arxiv.org/abs/2501.12326
- trycua/cua: https://github.com/trycua/cua
- Others surveyed: veilrig https://github.com/Samad126/veilrig,
  anil-matcha/open-skydive https://github.com/anil-matcha/open-skydive,
  deongdion/OpenSkydive https://github.com/deongdion/OpenSkydive,
  Nexting-ai/open-skydive https://github.com/Nexting-ai/open-skydive,
  wr-web/openskydive https://github.com/wr-web/openskydive

## Grounding models and benchmarks

- OmniParser (arXiv:2408.00203): https://arxiv.org/abs/2408.00203
  (repo: https://github.com/microsoft/OmniParser)
- GUI-Actor (arXiv:2506.03143): https://arxiv.org/abs/2506.03143
  - model: https://huggingface.co/microsoft/GUI-Actor-2B-Qwen2-VL
  - repo: https://github.com/microsoft/GUI-Actor, project: https://microsoft.github.io/GUI-Actor/
- Showing UI (ShowUI, CVPR 2025):
  https://openaccess.thecvf.com/content/CVPR2025/papers/Lin_ShowUI_One_Vision-Language-Action_Model_for_GUI_Visual_Agent_CVPR_2025_paper.pdf
- GoClick (arXiv:2604.23941): https://arxiv.org/html/2604.23941v1
- OSWorld-G / JEDI (NeurIPS 2025):
  https://proceedings.neurips.cc/paper_files/paper/2025/file/22c868099177ee278eb7baccec649f35-Paper-Datasets_and_Benchmarks_Track.pdf
- Dexter-1 0.8B: https://huggingface.co/SteelmanLabs/Dexter-1-0.8B
  - release post: https://steelmanlabs.com/blog/dexter-1-08b
  - server/client: https://github.com/Steelman-Labs/dexter
- ScreenSpot leaderboard: https://paperswithcode.co/benchmark/screenspot
- ScreenSpot-Pro / ScreenSpot-v2 numbers quoted from GUI-Actor paper/model card

## Vendor computer-use API docs

- Anthropic computer use tool:
  https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool
- Anthropic best practices (resolution, scaling, tested negatives):
  https://claude.com/blog/best-practices-for-computer-and-browser-use-with-claude
- Gemini computer use: https://ai.google.dev/gemini-api/docs/computer-use

## Repo-internal references

- `docs/grounding_trials.md` — previous trial report and numbers
- `proto/*.py` — prototypes referenced in that report
- `README.md` — feature history up to 2026-12-19

## Plain-language explainers (found via web search)

- https://www.utilix.tech/blog/computer-use-agents-screenshots-accessibility-trees-grounding
- https://llm.guide/computer-use-agents
- https://cseweb.ucsd.edu/~yiying/cse291a-fall25/reading/cua.pdf
- https://jatinbansal.com/ai-engineering/computer-use-agents/
- https://derob98.github.io/ailmanac/docs/models/desktop-agents-accessibility-tree/
- https://hiringsai.com/blog/how-agents-see-a-screen/
- https://docs.kicad.org/10.0/en/cli/cli.html (kicad-cli sch erc / export netlist)
- https://dev-docs.kicad.org/en/file-formats/sexpr-schematic/index.html
- https://plus.excalidraw.com/docs/sdk/codebase/json-schema
