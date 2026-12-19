#!/usr/bin/env python3
"""Take a screenshot via xdg-desktop-portal on GNOME Wayland and save it as PNG.

Usage: shot.py <out.png>
Prints "WIDTH HEIGHT" on success.
"""
import os
import shutil
import sys
import time
import urllib.parse

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

PORTAL = "org.freedesktop.portal.Desktop"
OBJ = "/org/freedesktop/portal/desktop"


def main():
    out = sys.argv[1]
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    result = {}
    loop = GLib.MainLoop()

    def on_resp(conn, sender, path, iface, signal, params):
        code, results = params.unpack()
        result["code"] = code
        result["uri"] = results.get("uri")
        loop.quit()

    token = f"skydive{int(time.time() * 1000)}"
    bus.signal_subscribe(PORTAL, "org.freedesktop.portal.Request", "Response", None, None,
                         Gio.DBusSignalFlags.NONE, on_resp)
    opts = {"handle_token": GLib.Variant("s", token), "interactive": GLib.Variant("b", False)}
    bus.call_sync(PORTAL, OBJ, "org.freedesktop.portal.Screenshot", "Screenshot",
                  GLib.Variant("(sa{sv})", ("", opts)), GLib.VariantType("(o)"),
                  Gio.DBusCallFlags.NONE, 10000, None)
    GLib.timeout_add_seconds(30, loop.quit)
    loop.run()
    if result.get("code") != 0 or not result.get("uri"):
        print(f"screenshot failed: {result}", file=sys.stderr)
        sys.exit(1)
    src = urllib.parse.unquote(urllib.parse.urlparse(result["uri"]).path)
    shutil.copyfile(src, out)
    try:
        os.remove(src)
    except OSError:
        pass

    from PIL import Image

    with Image.open(out) as im:
        print(im.size[0], im.size[1])


if __name__ == "__main__":
    main()
