#!/usr/bin/env python3
"""Regenerate the PNG icon set (and the in-app 256px emblem) from the SVG source.

Requires cairosvg:  pip install --user cairosvg
Usage: python3 packaging/render-icons.py
"""
import os

import cairosvg

ID = "com.github.yunusemreayhan.cheap-skydive"
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SVG = os.path.join(ROOT, f"packaging/icons/hicolor/scalable/apps/{ID}.svg")

for size in (16, 24, 32, 48, 64, 128, 256, 512):
    out_dir = os.path.join(ROOT, f"packaging/icons/hicolor/{size}x{size}/apps")
    os.makedirs(out_dir, exist_ok=True)
    cairosvg.svg2png(url=SVG, write_to=os.path.join(out_dir, f"{ID}.png"),
                     output_width=size, output_height=size)

assets = os.path.join(ROOT, "app/assets")
os.makedirs(assets, exist_ok=True)
cairosvg.svg2png(url=SVG, write_to=os.path.join(assets, "cheap-skydive-256.png"),
                 output_width=256, output_height=256)
# Rubbish-bin icon used for conversation delete buttons.
cairosvg.svg2png(url=os.path.join(assets, "trash.svg"),
                 write_to=os.path.join(assets, "trash-96.png"),
                 output_width=96, output_height=96)

print(f"icons rendered from {os.path.relpath(SVG, ROOT)}")
