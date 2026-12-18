"""Experiment harness: compare grounding strategies on a frozen screenshot."""
import json
import sys
import time

from PIL import Image

import locate
import evren

IMG = sys.argv[1] if len(sys.argv) > 1 else "/home/ehnxnsm/repos/skydiveImitation/shots/frozen_do.png"
TARGETS = [
    ("Sign up button", 1576, 216),
    ("Log in button", 1469, 216),
    ("Play button", 457, 581),
    ("Detect speakers button", 662, 1019),
    ("Show in Files button", 1817, 108),
]

if len(sys.argv) > 2 and sys.argv[2] == "single":
    # baseline: direct coordinate ask on full screenshot
    im = Image.open(IMG).convert("RGB")
    W, H = im.size
    for name, gx, gy in TARGETS:
        p = (f"This is a {W}x{H} desktop screenshot. Give the pixel coordinates (x, y) of the CENTER of: {name}. "
             f"Answer only as: x,y")
        r = evren.vlm("qwen3-vl-30b", p, [im], max_tokens=16)
        print(f"{name:24s} reply={r['text']!r:24s} gt=({gx},{gy}) {r['latency']:.2f}s")
    sys.exit(0)
