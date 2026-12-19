#!/usr/bin/env python3
"""Read browser page DOM text via CDP (remote debugging), AT-SPI fallback.

Usage: page_read.py [url-substr] [direction: down|up|none] [scrolls]
  - CDP: http://127.0.0.1:9222/json/list -> page target -> Runtime.evaluate.
    With scrolls>0, finds the largest scrollable container and repeatedly
    scrolls it (down = feed/pagination, up = older chat messages) collecting
    innerText lines (deduplicated) as batches load.
  - Fallback: AT-SPI document-web subtrees (accessibility tree text).
Minimal pure-stdlib WebSocket client (CDP speaks unmasked server frames).
"""
import base64
import json
import os
import socket
import struct
import sys
import urllib.request

PORT = 9222


class WS:
    def __init__(self, url):
        rest = url[5:]  # strip ws://
        hostport, path = rest.split("/", 1)
        host, port = hostport.split(":")
        self.s = socket.create_connection((host, int(port)), timeout=30)
        key = base64.b64encode(os.urandom(16)).decode()
        req = (
            f"GET /{path} HTTP/1.1\r\nHost: {hostport}\r\nUpgrade: websocket\r\n"
            f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )
        self.s.sendall(req.encode())
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self.s.recv(4096)
            if not chunk:
                raise RuntimeError("ws handshake closed")
            buf += chunk
        self.buf = buf.split(b"\r\n\r\n", 1)[1]

    def send(self, obj):
        data = json.dumps(obj).encode()
        mask = os.urandom(4)
        header = bytearray([0x81])
        ln = len(data)
        if ln < 126:
            header.append(0x80 | ln)
        elif ln < 65536:
            header.append(0x80 | 126)
            header += struct.pack(">H", ln)
        else:
            header.append(0x80 | 127)
            header += struct.pack(">Q", ln)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
        self.s.sendall(bytes(header) + mask + masked)

    def _exact(self, n):
        while len(self.buf) < n:
            chunk = self.s.recv(65536)
            if not chunk:
                raise RuntimeError("ws closed")
            self.buf += chunk
        out, self.buf = self.buf[:n], self.buf[n:]
        return out

    def recv(self):
        payload = b""
        while True:
            h = self._exact(2)
            fin, op, masked = h[0] & 0x80, h[0] & 0x0F, h[1] & 0x80
            ln = h[1] & 0x7F
            if ln == 126:
                ln = struct.unpack(">H", self._exact(2))[0]
            elif ln == 127:
                ln = struct.unpack(">Q", self._exact(8))[0]
            mask = self._exact(4) if masked else None
            data = self._exact(ln) if ln else b""
            if mask:
                data = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
            if op == 9:
                continue
            if op in (1, 2, 0):
                payload += data
                if fin:
                    return payload
            elif op == 8:
                raise RuntimeError("ws closed by server")

    def call(self, mid, method, params):
        self.send({"id": mid, "method": method, "params": params})
        while True:
            msg = json.loads(self.recv().decode())
            if msg.get("id") == mid:
                return msg


SCROLL_JS = r"""
(async () => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const UP = __UP__;
  const seen = new Set(); const out = [];
  const add = (t) => {
    if (!t) return;
    for (const line of t.split('\n')) {
      const s = line.trim();
      if (s && !seen.has(s)) { seen.add(s); out.push(s); }
    }
  };
  function findScroller() {
    let best = null, bestArea = 0;
    for (const el of document.querySelectorAll('*')) {
      if (el.scrollHeight > el.clientHeight + 40 && el.clientHeight > 80) {
        const r = el.getBoundingClientRect();
        const area = r.width * r.height;
        if (area > bestArea && (el.innerText || '').length > 50) { best = el; bestArea = area; }
      }
    }
    return best;
  }
  const sc = findScroller();
  add(document.body ? document.body.innerText : '');
  if (sc) {
    let stable = 0, prevLen = -1;
    for (let i = 0; i < __SCROLLS__; i++) {
      if (UP) sc.scrollTop = 0; else sc.scrollTop = sc.scrollHeight;
      await sleep(650);
      add(document.body.innerText);
      const len = document.body.innerText.length;
      if (len === prevLen) { if (++stable >= 2) break; } else { stable = 0; }
      prevLen = len;
    }
  }
  return out.join('\n');
})()
"""


def cdp_read(url_contains, direction, scrolls):
    with urllib.request.urlopen(f"http://127.0.0.1:{PORT}/json/list", timeout=10) as r:
        targets = json.load(r)
    pages = [t for t in targets if t.get("type") == "page" and "webSocketDebuggerUrl" in t]
    if url_contains:
        filtered = [t for t in pages if url_contains.lower() in (t.get("url") or "").lower()]
        if filtered:
            pages = filtered
    if not pages:
        raise RuntimeError("no CDP page target (remote debugging port not open on any Edge window)")
    ws = WS(pages[-1]["webSocketDebuggerUrl"])
    if direction in ("up", "down") and scrolls > 0:
        expr = SCROLL_JS.replace("__UP__", "true" if direction == "up" else "false").replace("__SCROLLS__", str(scrolls))
    else:
        expr = "document.body ? document.body.innerText : ''"
    resp = ws.call(1, "Runtime.evaluate", {"expression": expr, "returnByValue": True, "awaitPromise": True})
    result = resp.get("result", {})
    if "exceptionDetails" in result:
        raise RuntimeError(str(result["exceptionDetails"])[:300])
    return (result.get("result", {}) or {}).get("value") or ""


def atspi_read():
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    def nm(o):
        try:
            return o.get_name() or ""
        except Exception:
            return ""

    def rl(o):
        try:
            return o.get_role_name() or "?"
        except Exception:
            return "?"

    def nc(o):
        try:
            return o.get_child_count()
        except Exception:
            return 0

    def ch(o, i):
        return o.get_child_at_index(i)

    skip = ("gnome-shell", "mutter", "gsd-", "ibus")

    def collect(o, depth, out, budget):
        if depth > 14 or budget[0] <= 0:
            return
        budget[0] -= 1
        t = nm(o).strip()
        if t and rl(o) in ("static", "heading", "link", "push button", "entry", "text", "paragraph"):
            out.append(t)
        for j in range(min(nc(o), 90)):
            try:
                collect(ch(o, j), depth + 1, out, budget)
            except Exception:
                pass

    def find_docs(o, depth, out):
        if depth > 14:
            return
        if rl(o) == "document web":
            out.append(o)
            return
        for j in range(min(nc(o), 90)):
            try:
                find_docs(ch(o, j), depth + 1, out)
            except Exception:
                pass

    d = Atspi.get_desktop(0)
    all_text = []
    for i in range(d.get_child_count()):
        a = ch(d, i)
        if any(nm(a).lower().startswith(p) for p in skip):
            continue
        docs = []
        find_docs(a, 0, docs)
        for doc in docs:
            lines = []
            collect(doc, 0, lines, [8000])
            # dedupe consecutive duplicates (AX trees nest static text in parents)
            seen = set()
            for ln in lines:
                if ln not in seen:
                    seen.add(ln)
                    all_text.append(ln)
    return "\n".join(all_text)


def main():
    url_contains = sys.argv[1] if len(sys.argv) > 1 else ""
    direction = sys.argv[2] if len(sys.argv) > 2 else "down"
    try:
        scrolls = max(0, min(30, int(sys.argv[3]))) if len(sys.argv) > 3 else 8
    except ValueError:
        scrolls = 8
    try:
        text = cdp_read(url_contains, direction, scrolls)
        if text.strip():
            print(f"CDP-DOM ({direction}, scrolls={scrolls}):")
            print(text)
            return
    except Exception as e:
        print(f"(CDP unavailable: {e}; trying AT-SPI document tree)", file=sys.stderr)
    try:
        text = atspi_read()
    except Exception as e:
        print(f"NO_PAGE_CONTENT: CDP unavailable and AT-SPI read failed ({e}); use see() vision fallback")
        return
    if text.strip():
        print("AT-SPI-DOCUMENT:")
        print(text)
    else:
        print("NO_PAGE_CONTENT: no CDP endpoint and no AT-SPI document content exposed "
              "(browser launched without accessibility/remote-debugging flags); use see() vision fallback")


if __name__ == "__main__":
    main()
