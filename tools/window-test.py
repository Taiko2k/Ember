#!/usr/bin/env python3
"""Windows in VR, end to end without a headset: the GNOME extension in a private headless GNOME
(its own bus, settings and display; only PipeWire is shared) and underworld-host --headless-bridge.
Looks at the picture the host draws and at the clicks the windows get. About a minute.

Two parts run at the same time, each in a GNOME of its own: `input` (pictures, clicks, menus, the
overview) and `life` (raising, sizes, closing).

Usage: tools/window-test.py [--keep] [input|life]    (build with tools/build-host.sh first)
"""
import atexit
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, os.environ.get("CARGO_TARGET_DIR", "target/host"), "release")
UUID = "underworld@underworld.local"
KEEP = "--keep" in sys.argv
PARTS = [a for a in sys.argv[1:] if a in ("input", "life")]


def outside(part):
    tmp = tempfile.mkdtemp(prefix="underworld-test-")
    env = {k: v for k, v in os.environ.items() if k not in ("DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY")}
    for name in ("CONFIG_HOME", "DATA_HOME", "CACHE_HOME", "STATE_HOME", "RUNTIME_DIR"):
        env["XDG_" + name] = os.path.join(tmp, name.lower())
        os.makedirs(env["XDG_" + name], mode=0o700)
    os.symlink(os.path.join(os.environ["XDG_RUNTIME_DIR"], "pipewire-0"), env["XDG_RUNTIME_DIR"] + "/pipewire-0")
    os.makedirs(env["XDG_DATA_HOME"] + "/gnome-shell/extensions")
    os.symlink(f"{ROOT}/gnome-extension/{UUID}", f"{env['XDG_DATA_HOME']}/gnome-shell/extensions/{UUID}")
    os.makedirs(env["XDG_CONFIG_HOME"] + "/underworld")
    open(env["XDG_CONFIG_HOME"] + "/underworld/trust-all-callers-in-headless-test-shell", "w").close()
    env.update(GSETTINGS_BACKEND="keyfile", GTK_A11Y="none", GDK_DEBUG="no-portals", TEST_TMP=tmp)
    try:
        return subprocess.run(["timeout", "-k", "3", "80", "dbus-run-session", "--", sys.executable, os.path.abspath(__file__),
                               part], env=env, stderr=open(tmp + "/err", "w"), stdout=open(tmp + "/out", "w")).returncode
    finally:
        print(f"== {part}\n" + open(tmp + "/out").read() + (f"logs and pictures: {tmp}" if KEEP else ""), flush=True)
        if not KEEP:
            shutil.rmtree(tmp, ignore_errors=True)


if "TEST_TMP" not in os.environ:
    with ThreadPoolExecutor() as pool:
        sys.exit(max(pool.map(outside, PARTS or ["input", "life"])))

import gi  # noqa: E402

gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GdkPixbuf, Gio, GLib  # noqa: E402

TMP = os.environ["TEST_TMP"]
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
children = []


def spawn(name, args, **kw):
    p = subprocess.Popen(args, stdout=open(f"{TMP}/{name}.log", "w"), stderr=subprocess.STDOUT, **kw)
    children.append(p)
    return p


@atexit.register
def stop_all():
    for p in reversed(children):
        p.terminate()
        try:
            p.wait(5)
        except subprocess.TimeoutExpired:
            p.kill()


def wait(what, seconds, ready):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        try:
            r = ready()
            if r:
                return r
        except (GLib.Error, AssertionError):
            pass
        time.sleep(0.05)
    print("TIMEOUT waiting for", what, flush=True)
    return None


def shell(js):
    ok, out = bus.call_sync("org.gnome.Shell", "/org/gnome/Shell", "org.gnome.Shell", "Eval",
                            GLib.Variant("(s)", (js,)), None, 0, 8000, None).unpack()
    assert ok, out
    return json.loads(out) if out else None


def ctl(*args):
    return subprocess.run([BIN + "/underworldctl", *args], capture_output=True, text=True).stdout.strip()


def layout():
    return shell("underworld._layout()")


def picture(name):
    """The left eye as {colour: number of pixels}, every 2nd pixel."""
    ctl("capture", f"{TMP}/{name}")
    p = GdkPixbuf.Pixbuf.new_from_file(next(f"{TMP}/{name}/{f}" for f in sorted(os.listdir(f"{TMP}/{name}")) if "left" in f))
    data, n, stride, count = p.get_pixels(), p.get_n_channels(), p.get_rowstride(), {}
    for y in range(0, p.get_height(), 2):
        for x in range(0, p.get_width(), 2):
            r, g, b = data[y * stride + x * n:y * stride + x * n + 3]
            for title, (cr, cg, cb) in {**COLOURS, "menu": (255, 255, 0), "dialog": (0, 0xC0, 0xC0)}.items():
                if abs(r - cr) < 14 and abs(g - cg) < 14 and abs(b - cb) < 14:
                    count[title] = count.get(title, 0) + 1
    return count


COLOURS = {"Red": (0xC0, 0, 0), "Green": (0, 0xC0, 0), "Blue": (0, 0, 0xC0), "Pink": (0xC0, 0, 0xC0)}
results = []


def check(name, ok, detail=""):
    results.append(bool(ok))
    print("PASS" if ok else "FAIL", name, "|", detail, flush=True)


def act(js):
    shell(f"(() => {{ {js}; return 1; }})()")


def clicks(title):
    return re.findall(r"^CLICK \w+ (-?\d+) (-?\d+)", open(f"{TMP}/{title}.log").read(), re.M)


def click(title, fx, fy, button="left"):
    """Clicks at a fraction of the window through the laser; the window and position it reached."""
    ids = [w["id"] for w in windows()]
    wid = shell(f"'win:' + win('{title}').get_id()")
    x, y, w, h = next(p for p in windows() if p["id"] == wid)["source"]
    before = {t: len(clicks(t)) for t in COLOURS}
    ctl("aim", f"win:{ids.index(wid)},{x + fx * w},{y + fy * h}")
    time.sleep(0.4)
    ctl("click", button)
    time.sleep(0.5)
    return [(t, *map(int, clicks(t)[-1])) for t in COLOURS if len(clicks(t)) > before[t]]


def row(*titles):
    """Orders the tiles; always name all of them, or the extension forgets the others."""
    act(f"underworld._tiles = {json.dumps(titles)}.map(win); underworld._retile()")
    time.sleep(0.7)


def windows():
    """The host's windows, once it knows the extension's current ones."""
    want = {q["id"] for k in ("tiles", "pinned") for q in layout()[k]}
    order = [q["id"] for q in layout()["tiles"]]

    def current():
        now = json.loads(ctl("context"))["windows"]
        ids = [w["id"] for w in now if not w.get("popup_of")]
        return now if set(ids) == want and (layout()["pinned"] or ids == order) else None

    return wait("the host's windows", 3, current) or json.loads(ctl("context"))["windows"]


def main():
    subprocess.run(["gsettings", "set", "org.gnome.shell", "enabled-extensions", f"['{UUID}']"])
    subprocess.run(["gsettings", "set", "org.gnome.shell", "welcome-dialog-last-shown-version", "99"])
    spawn("shell", ["gnome-shell", "--headless", "--unsafe-mode", "--wayland-display", "underworld-test",
                    "--virtual-monitor", "1080x1920", "--virtual-monitor", "2560x1080"])
    wait("the shell", 15, lambda: shell("Main.layoutManager._startingUp") is False)
    act("Main.overview.hide(); globalThis.underworld = Main.extensionManager.lookup('" + UUID + "').stateObj;"
        "globalThis.win = t => global.get_window_actors().map(a => a.meta_window).find(w => w.get_title() === t)")
    wayland = {**os.environ, "WAYLAND_DISPLAY": "underworld-test", "GDK_BACKEND": "wayland"}
    x11 = {**os.environ, "GDK_BACKEND": "x11", "DISPLAY": shell("imports.gi.GLib.getenv('DISPLAY')"),
           "XAUTHORITY": shell("imports.gi.GLib.getenv('XAUTHORITY')") or ""}
    apps = {}
    for title, c in COLOURS.items():
        apps[title] = spawn(title, [sys.executable, ROOT + "/tools/test_window.py", title, "%02x%02x%02x" % c,
                              "static" if title == "Green" else "moving"], env=x11 if title == "Blue" else wayland)
        wait(title, 8, lambda: shell(f"!!win('{title}')"))
    time.sleep(0.5)
    act("for (const [i, t] of ['Red', 'Green', 'Blue', 'Pink'].entries()) win(t).move_frame(false, 1200 + i * 90, 60 + i * 40)")
    time.sleep(0.5)
    rect = "(t => { const r = win(t).get_frame_rect(); return [r.x, r.y, r.width, r.height]; })"
    before = {t: shell(f"{rect}('{t}')") for t in COLOURS}

    spawn("host", [BIN + "/underworld-host", "--headless-bridge", "--fake-aim", "--no-voice", "--no-agent", "--size", "3840x2160",
                   "--scale", "2.5"], cwd=ROOT, env={**os.environ, "RUST_LOG": os.environ.get("RUST_LOG", "info")})
    if not wait("the dashboard monitor", 20, lambda: layout()["ready"]):
        return
    time.sleep(1.5)
    size = lambda: [layout()["desired_width_px"], layout()["desired_height_px"]]  # noqa: E731
    act("for (const w of [...underworld._tiles]) underworld._returnWindow(w)")

    print("-- showing windows")
    t = time.monotonic()
    act("underworld._showWindow(win('Red'), true)")
    wait("Red in VR", 4, lambda: layout()["tiles"] and not layout()["blocked"])
    check("a window gets its stream", not layout()["blocked"], f"after {(time.monotonic() - t) * 1000:.0f} ms")
    act("underworld._showWindow(win('Green'), true, 0, true); underworld._showWindow(win('Blue'), true, 0, true)")
    wait("three windows", 4, lambda: len(layout()["tiles"]) == 3 and not layout()["blocked"])
    time.sleep(0.6)
    p = picture("red-green")
    check("Red and Green have their own pictures", min(p.get("Red", 0), p.get("Green", 0)) > 1500, str(p))
    row("Blue", "Red", "Green")  # the fixed head sees the main window and part of the next
    p = picture("blue-red")
    check("so has Blue (X11)", min(p.get("Red", 0), p.get("Blue", 0)) > 1500, str(p))
    row("Red", "Green", "Blue")
    check("the monitor keeps its size", size() == [3840, 2160], str(size()))

    if PARTS == ["input"]:
        print("-- input")
        for title in ("Red", "Green", "Blue", "Red"):
            got = click(title, 0.5, 0.5)
            check(f"a click on {title} reaches it", len(got) == 1 and got[0][0] == title, str(got))
        a, b = click("Green", 0.25, 0.3), click("Green", 0.75, 0.8)
        want = shell(f"{rect}('Green')")
        moved = [b[0][i] - a[0][i] for i in (1, 2)] if a and b else None
        check("the point under the laser is the point clicked", moved and all(abs(m - 0.5 * s) < 4 for m, s in zip(moved, want[2:])),
              f"moved {moved}, half the window is {[s / 2 for s in want[2:]]}")

        print("-- menus")
        for title in ("Green", "Blue"):
            row("Red", title, *({"Green", "Blue"} - {title}))
            click(title, 0.05, 0.3, "right")
            time.sleep(0.5)
            n = [q["parent"] == shell(f"'win:' + win('{title}').get_id()") for q in layout()["popups"]]
            p = picture("menu-" + title)
            check(f"the menu of {title} is shown", n and all(n) and p.get("menu", 0) > 60, f"popups {n}, {p}")
            got = click("Red", 0.5, 0.6)
            time.sleep(0.5)
            check("clicking another window closes it", not layout()["popups"], str(got))
            click("Red", 0.5, 0.6)

        print("-- dialogs")
        for title in ("Red", "Blue"):
            if title == "Blue":  # to the main position, where the dialog is in view
                act("underworld._hideWindow(win('Blue'), true)")
                time.sleep(0.6)
                act("underworld._showWindow(win('Blue'), true)")
                wait("Blue", 4, lambda: any(q["title"] == "Blue" for q in layout()["tiles"]) and not layout()["blocked"])
                time.sleep(0.5)
            apps[title].send_signal(signal.SIGUSR1)
            wait("the dialog", 3, lambda: layout()["popups"])
            time.sleep(0.4)
            q, p = layout()["popups"], picture("dialog-" + title)
            check(f"the dialog of {title} has a stream of its own", q and q[0]["capture"]["node"] > 0 and p.get("dialog", 0) > 500, str(p))
            apps[title].send_signal(signal.SIGUSR1)
            wait("the dialog to close", 3, lambda: not layout()["popups"])

        print("-- the desk")
        act("Main.overview.show()")
        time.sleep(1.2)
        p = picture("overview")
        check("windows stay while the overview is open", not layout()["blocked"] and p.get("Blue", 0) > 1500, str(p))
        act("Main.overview.hide()")
        time.sleep(0.6)

        print("-- pinned")
        act("for (const t of ['Red', 'Green', 'Blue']) underworld._showWindow(win(t), true, 0, true)")
        time.sleep(0.6)
        for side in ("left", "right"):
            act(f"underworld._setPin('win:' + win('Green').get_id(), '{side}')")
            time.sleep(0.8)
            got = click("Green", 0.5, 0.5)
            check(f"a window pinned {side} can be clicked", len(got) == 1 and got[0][0] == "Green", str(got))
    else:
        print("-- raising and lowering")
        slow = []
        for i in range(12):
            title = ("Pink", "Red")[i % 2]
            t = time.monotonic()
            act(f"underworld._showWindow(win('{title}'), true)")
            ok = wait(title, 4, lambda: layout()["tiles"][0]["title"] == title and not layout()["blocked"])
            slow.append(round((time.monotonic() - t) * 1000) if ok else None)
            time.sleep((0.1, 0.4, 0.8)[i % 3])
        check("12 switches of the main window", None not in slow, f"ms {slow}")
        time.sleep(0.6)
        p = picture("switched")
        check("and the last one is drawn", p.get("Red", 0) > 1500 and not p.get("Pink"), str(p))

        print("-- hiding and showing the dashboard")
        for _ in range(4):
            for shown in (False, True):
                ctl("toggle")
                wait(f"view_open {shown}", 6, lambda: layout()["view_open"] == shown)
                time.sleep(0.5)
        time.sleep(1.2)
        p = picture("shown-again")
        check("the windows are there again", p.get("Red", 0) > 1500, str(p))

        print("-- sizes")
        act("underworld._sizes.set(win('Red'), {width: 1000, height: 600}); underworld._retile()")
        time.sleep(0.8)
        check("smaller: the monitor stays", size() == [3840, 2160] and layout()["tiles"][0]["width"] == 1000, str(size()))
        act("underworld._sizes.set(win('Red'), {width: 1900, height: 1000}); underworld._retile()")
        time.sleep(2.5)
        l, p = layout(), picture("large")
        check("larger than the monitor: it grows once", l["tiles"][0]["width"] == 1900 and not l["blocked"] and p.get("Red", 0) > 1500,
              f"{size()}, tile {l['tiles'][0]['width']}x{l['tiles'][0]['height']}, {p}")
        got = click("Red", 0.95, 0.95)
        check("its far corner can be clicked", got and got[0][0] == "Red", str(got))
        stats = json.loads(ctl("stats"))
        print("   stats:", {k: v for k, v in stats.items() if re.search("copies|cpu|gpu|stream|fps|received", k)})

    if PARTS == ["life"]:
        print("-- side slots and new windows")
        act("for (const w of [...underworld._tiles]) underworld._returnWindow(w)")
        time.sleep(1)
        act("underworld._showWindow(win('Red'), true); underworld._showWindow(win('Green'), true, 0, true); underworld._showWindow(win('Blue'), true, 0, true)")

        def moved(what, want, *calls):
            act(";".join(f"underworld.{method}('win:' + win('{title}').get_id(), {arg})" for method, title, arg in calls))
            time.sleep(0.6)
            now = layout()
            row = [q["title"] for q in now["tiles"]]
            locked = [q["locked"] for q in now["tiles"]]
            check(what, row == want and locked == [False, True, True] and not now["pinned"], f"{row} {locked}")

        def carried(title):
            return ("_setPin", title, "'detached'")

        moved("the main window dropped on a side window swaps with it", ["Green", "Red", "Blue"], carried("Red"), ("_lockWindow", "Red", 1))
        moved("a side window dropped on the main one swaps with it", ["Blue", "Red", "Green"], carried("Blue"), ("_lockWindow", "Blue", 0))
        moved("a side window dropped on another swaps with it", ["Blue", "Green", "Red"], carried("Red"), ("_lockWindow", "Red", 1))
        moved("a side window goes back to its slot", ["Blue", "Green", "Red"], carried("Green"), ("_setPin", "Green", "''"))
        moved("a floating window pushes the others right", ["Blue", "Red", "Green"], carried("Red"), carried("Red"), ("_lockWindow", "Red", 1))
        moved("also from the main slot", ["Green", "Blue", "Red"], carried("Green"), carried("Green"), ("_lockWindow", "Green", 0))
        p = picture("moved")
        check("and all of them are drawn", p.get("Green", 0) > 1500 and p.get("Blue", 0) > 100, str(p))
        act("underworld._showWindow(win('Pink'), true)")
        time.sleep(0.6)

        def launched(title):
            apps[title] = spawn(title, [sys.executable, ROOT + "/tools/test_window.py", title, "808080", "static"], env=wayland)
            wait(title, 8, lambda: shell(f"!!win('{title}')"))
            time.sleep(1)
            return title in [q["title"] for q in layout()["tiles"]]

        def desk_input():
            act("globalThis.desk ??= global.stage.context.get_backend().get_default_seat().create_virtual_device("
                "imports.gi.Clutter.InputDeviceType.POINTER_DEVICE);"
                "desk.notify_relative_motion(imports.gi.GLib.get_monotonic_time(), 9, 9)")

        click("Pink", 0.5, 0.5)
        check("a window opened from VR appears there", launched("FromVr"))
        time.sleep(0.5)
        desk_input()
        time.sleep(0.2)
        check("one opened at the desk stays there", not launched("FromDesk"))
        monitors = shell("[win('FromDesk').get_monitor(), underworld._dashMonitorIndex()]")
        check("on one of the desk's monitors", monitors[0] != monitors[1], str(monitors))

    print("-- closing")
    shell("Main.layoutManager.monitors.length")
    act("underworld._closeDashboard(true)")
    time.sleep(4)
    after = {t: shell(f"{rect}('{t}')") for t in COLOURS}
    check("every window is back where it was", all(max(abs(a - b) for a, b in zip(before[t], after[t])) <= 2 for t in COLOURS),
          str({t: (before[t], after[t]) for t in COLOURS if before[t] != after[t]}))
    check("no streams left", shell("underworld._streams._streams.size") == 0)
    errors = [x for x in open(f"{TMP}/host.log").read().split("\n") if " ERROR " in x]
    check("the host logged no errors", not errors, "\n".join(errors[:5]))
    errors = re.findall(r".*(?:JS ERROR|Extension underworld).*", open(f"{TMP}/shell.log").read())
    check("the extension logged no errors", not errors, "\n".join(errors[:5]))


main()
print(f"{sum(results)} of {len(results)} checks passed")
sys.exit(0 if results and all(results) else 1)
