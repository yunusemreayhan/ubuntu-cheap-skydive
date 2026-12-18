"""Screenshot on GNOME/Wayland via xdg-desktop-portal (works headless of shell DBus)."""
import os, shutil, time, urllib.parse
import gi
gi.require_version('Gio', '2.0')
from gi.repository import Gio, GLib
from PIL import Image

PORTAL = "org.freedesktop.portal.Desktop"
OBJ = "/org/freedesktop/portal/desktop"

def screenshot(dest_dir=None):
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    result = {}
    loop = GLib.MainLoop()
    def on_resp(conn, sender, path, iface, signal, params):
        code, results = params.unpack()
        result["code"] = code
        result["uri"] = results.get("uri")
        loop.quit()
    token = f"skydive{int(time.time()*1000)}"
    bus.signal_subscribe(PORTAL, "org.freedesktop.portal.Request", "Response", None, None,
                         Gio.DBusSignalFlags.NONE, on_resp)
    opts = {"handle_token": GLib.Variant('s', token), "interactive": GLib.Variant('b', False)}
    bus.call_sync(PORTAL, OBJ, "org.freedesktop.portal.Screenshot", "Screenshot",
                  GLib.Variant('(sa{sv})', ('', opts)), GLib.VariantType('(o)'),
                  Gio.DBusCallFlags.NONE, 10000, None)
    GLib.timeout_add_seconds(30, loop.quit)
    loop.run()
    if result.get("code") != 0 or not result.get("uri"):
        raise RuntimeError(f"portal screenshot failed: {result}")
    src = urllib.parse.unquote(urllib.parse.urlparse(result["uri"]).path)
    im = Image.open(src).convert("RGB")
    if dest_dir:
        os.makedirs(dest_dir, exist_ok=True)
        dst = os.path.join(dest_dir, time.strftime("shot_%H%M%S.png"))
        shutil.copy(src, dst)
        try: os.remove(src)
        except OSError: pass
    return im

if __name__ == "__main__":
    im = screenshot(os.path.expanduser("~/repos/skydiveImitation/shots"))
    print(im.size)
