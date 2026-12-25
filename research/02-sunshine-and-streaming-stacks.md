# 2. Sunshine and the streaming stacks around desktop agents

"Sunshine" (LizardByte / SunshineStream) is not an AI agent: it is the mature open-source
reference for **capture + encode + input + low-latency transport**. Skydive's client
side echoes the same building blocks (ScreenCaptureKit + VideoToolbox + WebRTC), so it
is worth studying for the *plumbing* layer of any desktop agent.

## 2.1 Sunshine in one paragraph

- Self-hosted game-stream host for Moonlight clients (GPL-3.0). Server does everything
  on the host: capture the desktop, hardware-encode video/audio, stream over the local
  network, and inject keyboard/mouse/gamepad input. Client only decodes and displays.
- Pairing via PIN/certificates; web UI for configuration.

### Capture backends (abstracted behind one interface)

| Platform | Backends |
|---|---|
| Linux / FreeBSD | X11 (XShm), KMS/DRM, NvFBC (X11 only), wlroots Wayland, **XDG Desktop Portal** (PipeWire/portal), KWin Screencast |
| macOS | ScreenCaptureKit (macOS 14.2+ / 15+) |
| Windows | DXGI Desktop Duplication, Windows.Graphics.Capture (portable; not from a service) |

### Hardware encode backends

NVENC, AMD AMF, Intel QuickSync, VAAPI (AMD/Intel/NVIDIA), VideoToolbox (macOS),
Vulkan Video, Media Foundation (Qualcomm), and a software fallback. The point: the
application layer never cares which encoder wins; capability is detected at runtime.

### Input injection

- Linux: `uinput` (evdev virtual devices) — works on Wayland and in games/pointer-lock
  apps where synthetic X events do not; gamepad emulation via uinput/ViGEm-Bus.
- Windows: SendInput / ViGEm-Bus for gamepads.
- macOS: CGEvent and virtual HID devices for gamepads (needs a signed driver).

### Lessons for a desktop agent

1. **Separate capture, encode, transport, injection** into backends with runtime
   capability negotiation. Every platform has several incompatible ways to do each, and
   the "right" one depends on session type (X11 vs Wayland portal vs KMS), compositor
   and whether the target is a game/pointer-lock surface.
2. **Wayland is not X11.** On GNOME/KDE Wayland only a portal/PipeWire stream (user
   consent once) or a compositor-specific API (KWin ScreenShot2, wlroots screencopy)
   sees the full desktop; X11 capture sees only XWayland windows. Input on Wayland
   needs uinput/portal-RemoteDesktop/libei, not XTest.
3. **Input injection must work where XTest fails**: games, pointer lock, Wayland-native
   apps, Electron/Chromium surfaces running native Wayland. The current repo already hit
   this (xdotool cannot reach Wayland-native GNOME Terminal or Teams).
4. **Fan-out / encode once** matters when multiple consumers (agent + human viewer)
   watch the same desktop. Skydive streams *to a cloud model*, so its transport is
   WebRTC; a local agent with a local model does not need the network hop at all and
   can use shared memory or a local ring buffer.

## 2.2 Other reference stacks

| Project | What it does | Why it matters here |
|---|---|---|
| **Moonlight** | Sunshine's client; low-latency decode + input | Shows what a "thin viewer" needs; the protocol is not browser deliverable |
| **m1k1o/neko** | Dockerized virtual browser/desktop, GStreamer -> WebRTC media track + binary DataChannel for input | Canonical WebRTC desktop pipeline: capture once, encode once, many viewers; input on a DataChannel, not HTTP |
| **Selkies-GStreamer** | `ximagesrc -> NVENC -> webrtcbin`, input/clipboard over WebRTC DataChannel | Linux X11 reference of the same pipeline |
| **KasmVNC / noVNC / Apache Guacamole** | VNC/RFB over WebSocket or remote-app protocols | Universal fallback viewers; full-frame updates, no HW encode, no congestion control — a fallback, not a hot path |
| **E2B Desktop** | Xvfb + Xfce + x11vnc + noVNC in a Firecracker microVM | Shows how much glue a "Linux desktop in a sandbox" needs, and how slow per-action subprocess calls are (one `xdotool`/`scrot` process per action) |
| **ibara** (2026) | Uses a **Sunshine fork** (`ibara-stream`) and a Moonlight fork (`ibara-view`) with single-use tickets + keyboard handover, driven by an MCP desktop driver | How Sunshine is actually reused in an agent product: single-use session tickets, input handover |
| **LiveKit / libwebrtc** (used by Skydive) | WebRTC SFU/peer transport: media tracks + SCTP DataChannel | If you need remote-model streaming, the same transport choice as Skydive; for local models use IPC/shm instead |

## 2.3 What a Linux desktop agent actually needs from this layer (summary)

- **Capture**: prefer X11 SHM on X11; on Wayland use `xdg-desktop-portal` (Screenshot or
  ScreenCast/PipeWire) or compositor-specific DBus (KWin `ScreenShot2`), or
  `wlr-screencopy` on wlroots. The portal screenshot call is interactive-ish and slow
  (one round trip per frame); for frequent frames use the ScreenCast stream or
  KDE/wlroots APIs. The current repo's `app/helpers/shot.py` calls
  `org.freedesktop.portal.Screenshot` **per screenshot** with a 30 s timeout — fine for
  turn-based agent steps, useless for streams.
- **Encode/downscale**: full 4K screenshots exceed model image limits and get silently
  downscaled (Anthropic's #1 click-accuracy warning). Pre-downscale to the model's
  budget and keep the scale factor for coordinate mapping.
- **Input**: on X11/XWayland `xdotool` (XTEST) works but does not reach Wayland-native
  surfaces; on Wayland use `ydotool` (uinput) or the `RemoteDesktop` portal (libei/EIS,
  the sanctioned API with an explicit consent session). Note the repo hit `ydotool`
  mouse events not being seen by the X server (typing worked) — a reminder that X and
  Wayland input stacks do not mix.
- **System state**: `wmctrl -lxG` only sees X windows; AT-SPI and the compositor see
  Wayland windows. Auto-observe in the repo already has to special-case
  "Edge exists via AT-SPI but invisible to wmctrl".
- **Latency measurement**: timestamp capture -> encode -> request -> first token ->
  inject -> post-frame, like Skydive; treat it as part of the architecture, not debug
  code.
