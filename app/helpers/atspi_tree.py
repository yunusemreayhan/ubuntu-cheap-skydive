#!/usr/bin/env python3
"""AT-SPI accessibility tree helper (Linux equivalent of Windows UIA inspection).

Usage:
  atspi_tree.py dump [app-substr]   -- tree of matching applications (default all)
  atspi_tree.py find <substr>       -- elements whose name contains substr, with centres
  atspi_tree.py click <substr>      -- click first match via AT-SPI action (fallback: print centre)

Output lines:  <role> "<name>" @x,y WxH     (extents omitted when unknown/0)
Find output:   <role> "<name>" centre=(x,y) @x,y WxH
"""
import sys

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402

KEEP_ROLES = {"frame", "document web", "application"}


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


def ext(o):
    try:
        e = o.get_extents(1)  # AT_SPI_EXTENTS_SCREEN
        # unmapped/hidden nodes report INT_MIN-ish coords with 1x1 size: drop
        if e.x > -1000 and e.y > -1000 and e.width > 0 and e.height > 0:
            return (e.x, e.y, e.width, e.height)
    except Exception:
        pass
    return None


def fmt_ext(e):
    return f" @{e[0]},{e[1]} {e[2]}x{e[3]}" if e else ""


def apps():
    d = Atspi.get_desktop(0)
    return [ch(d, i) for i in range(d.get_child_count())]


def walk(obj, fn, depth=0, max_depth=9, budget=None):
    if budget is not None and budget[0] <= 0:
        return
    if budget is not None:
        budget[0] -= 1
    fn(obj, depth)
    if depth >= max_depth:
        return
    for j in range(min(nc(obj), 90)):
        try:
            walk(ch(obj, j), fn, depth + 1, max_depth, budget)
        except Exception:
            pass


def cmd_dump(app_filter=""):
    budget = [6000]
    lines = [0]
    for a in apps():
        if app_filter and app_filter.lower() not in nm(a).lower():
            continue
        print(f'application {nm(a)!r}')

        def show(o, depth, _lines=lines):
            if _lines[0] >= 300:
                return
            if nm(o) or rl(o) in KEEP_ROLES:
                print("  " * min(depth, 8) + f'{rl(o)} {nm(o)!r}{fmt_ext(ext(o))}')
                _lines[0] += 1

        for j in range(nc(a)):
            walk(ch(a, j), show, 1, 14, budget)
        if lines[0] >= 300:
            print("... (truncated at 300 lines)")
            break


SKIP_APPS = ("gnome-shell", "mutter", "gsd-", "ibus", "xdg-desktop-portal",
             "update-notifier", "evolution-alarm-notify", "indicator-", "safeeyes",
             "warp-taskbar", "pentablet", "microsoft-identity-broker", "gjs")


def find_matches(substr):
    needle = substr.lower()
    matches = []

    def visit(o, depth):
        if needle in nm(o).lower():
            matches.append(o)

    for a in apps():
        an = nm(a).lower()
        if any(an.startswith(p) for p in SKIP_APPS):
            continue
        walk(a, visit, 0, 14, [4000])  # per-app budget: shell giants can't starve Edge
        if len(matches) >= 30:
            break
    return matches


def cmd_find(substr):
    ms = find_matches(substr)
    with_ext = [o for o in ms if ext(o)]
    for o in (with_ext or ms)[:30]:
        e = ext(o)
        centre = f" centre=({e[0] + e[2] // 2},{e[1] + e[3] // 2})" if e else ""
        print(f'{rl(o)} {nm(o)!r}{centre}{fmt_ext(e)}')
    if not ms:
        print(f'NOT FOUND: {substr!r}')


def cmd_click(substr):
    ms = find_matches(substr)
    with_ext = [o for o in ms if ext(o)]
    target = (with_ext or ms or [None])[0]
    if target is None:
        print(f'NOT FOUND: {substr!r}')
        return
    e = ext(target)
    centre = f" centre=({e[0] + e[2] // 2},{e[1] + e[3] // 2})" if e else ""
    # preferred: native AT-SPI action (click/press/activate)
    try:
        for i in range(target.get_n_actions()):
            desc = ((target.get_action_name(i) or "") + " " + (target.get_action_description(i) or "")).lower()
            if any(k in desc for k in ("click", "press", "activate", "toggle")):
                target.do_action(i)
                print(f'CLICKED via accessibility action {desc!r}: {rl(target)} {nm(target)!r}{centre}')
                return
    except Exception:
        pass
    print(f'FOUND (no AT-SPI click action): {rl(target)} {nm(target)!r}{centre} -- use click(x,y) with the centre coordinates')


if __name__ == "__main__":
    mode = sys.argv[1] if len(sys.argv) > 1 else "dump"
    arg = sys.argv[2] if len(sys.argv) > 2 else ""
    if mode == "dump":
        cmd_dump(arg)
    elif mode == "find":
        cmd_find(arg)
    elif mode == "click":
        cmd_click(arg)
    else:
        print(f"unknown mode {mode!r}; usage: dump [app] | find <text> | click <text>")
        sys.exit(2)
