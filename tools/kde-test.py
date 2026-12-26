#!/usr/bin/env python3
"""Windows in VR on KDE, end to end without a headset or a Plasma session: halcyon-kde-bridge in a
private headless KWin (its own bus, settings and display; only PipeWire is shared). About a minute.

Three parts run at the same time, each in a KWin of its own: `input` (with halcyon-host
--headless-bridge: pictures, clicks, menus, dialogs, typing), `life` (the row, sizes, new windows,
giving windows back) and `access` (consent, the tray, the bridge ending or crashing).

Usage: tools/kde-test.py [--keep] [input|life|access]    (build with tools/build-host.sh first)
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
import threading
import time
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, os.environ.get("CARGO_TARGET_DIR", "target/host"), "release")
KEEP = "--keep" in sys.argv
ALL = ("input", "life", "access")
PARTS = [a for a in sys.argv[1:] if a in ALL]


def outside(part):
    tmp = tempfile.mkdtemp(prefix="halcyon-test-")
    env = {k: v for k, v in os.environ.items() if k not in ("DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY")}
    for name in ("CONFIG_HOME", "DATA_HOME", "CACHE_HOME", "STATE_HOME", "RUNTIME_DIR"):
        env["XDG_" + name] = os.path.join(tmp, name.lower())
        os.makedirs(env["XDG_" + name], mode=0o700)
    os.symlink(os.path.join(os.environ["XDG_RUNTIME_DIR"], "pipewire-0"), env["XDG_RUNTIME_DIR"] + "/pipewire-0")
    data, config = env["XDG_DATA_HOME"], env["XDG_CONFIG_HOME"]
    # As tools/install-kde.sh does it, so that KWin's own permission check is part of the test.
    env.update(HALCYON_KDE_NO_REFRESH="1", CARGO_TARGET_DIR=os.path.dirname(BIN))
    subprocess.run([ROOT + "/tools/install-kde.sh"], env=env, check=True, stdout=subprocess.DEVNULL)
    os.makedirs(config + "/halcyon", exist_ok=True)
    if part != "access":
        open(config + "/halcyon/trust-all-callers-in-headless-test-shell", "w").close()
    for name in ("Red", "Launched"):
        with open(f"{data}/applications/org.halcyon.spike.{name}.desktop", "w") as f:
            f.write(f"[Desktop Entry]\nType=Application\nName={name} app\nIcon=folder\n"
                    f'Exec={sys.executable} "{ROOT}/tools/test_window.py" {name} 808080 static %U\n')
    with open(data + "/applications/org.halcyon.probe.desktop", "w") as f:  # the desk's mouse
        f.write(f"[Desktop Entry]\nType=Application\nName=Probe\nExec={BIN}/examples/wl-probe\nX-KDE-Wayland-Interfaces="
                "zkde_screencast_unstable_v1,org_kde_kwin_fake_input,kde_output_management_v2,kde_output_device_registry_v2\n")
    with open(config + "/plasma-org.kde.plasma.desktop-appletsrc", "w") as f:
        f.write("[Containments][1][Applets][2][Configuration][General]\n"
                "launchers=applications:org.halcyon.spike.Launched.desktop,applications:missing.desktop\n")
    env.update(XDG_CURRENT_DESKTOP="KDE", GTK_A11Y="none", GDK_DEBUG="no-portals", TEST_TMP=tmp, RUST_LOG=env.get("RUST_LOG", "info"))
    try:
        return subprocess.run(["timeout", "-k", "3", "90", "dbus-run-session", "--", sys.executable, os.path.abspath(__file__),
                               part], env=env, stderr=open(tmp + "/err", "w"), stdout=open(tmp + "/out", "w")).returncode
    finally:
        print(f"== {part}\n" + open(tmp + "/out").read() + (f"logs and pictures: {tmp}" if KEEP else ""), flush=True)
        if not KEEP:
            shutil.rmtree(tmp, ignore_errors=True)


if "TEST_TMP" not in os.environ:
    subprocess.run(["cargo", "build", "-q", "--release", "-p", "halcyon-kde", "--bins", "--example", "wl-probe"], cwd=ROOT, check=True,
                   env={**os.environ, "CARGO_TARGET_DIR": os.path.dirname(BIN)})
    with ThreadPoolExecutor() as pool:
        sys.exit(max(pool.map(outside, PARTS or ALL)))

import gi  # noqa: E402

gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GdkPixbuf, Gio, GLib  # noqa: E402

TMP = os.environ["TEST_TMP"]
BRIDGE = "org.halcyon.Bridge"
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
children = []
results = []
COLOURS = {"Red": (0xC0, 0, 0), "Green": (0, 0xC0, 0), "Blue": (0, 0, 0xC0), "Pink": (0xC0, 0, 0xC0)}
apps = {}


def spawn(name, args, **kw):
    p = subprocess.Popen(args, stdout=open(f"{TMP}/{name}.log", "a"), stderr=subprocess.STDOUT, **kw)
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
        except (GLib.Error, AssertionError, KeyError, IndexError):
            pass
        time.sleep(0.03)
    print("TIMEOUT waiting for", what, flush=True)
    return None


def check(name, ok, detail=""):
    results.append(bool(ok))
    print("PASS" if ok else "FAIL", name, "|", detail, flush=True)


# ---- a script in KWin that answers questions about it

PROBE = """
const call = (m, a, f) => f ? callDBus("org.halcyon.Test", "/org/halcyon/Test", "org.halcyon.Test", m, f)
    : callDBus("org.halcyon.Test", "/org/halcyon/Test", "org.halcyon.Test", m, a);
const win = t => workspace.stackingOrder.find(w => w.caption === t && !w.deleted);
const rect = t => { const r = win(t).frameGeometry; return [r.x, r.y, r.width, r.height]; };
function poll() {
    call("Next", null, code => {
        if (code) {
            let r;
            try { r = eval(code); } catch (e) { r = "ERROR " + e; }
            call("Answer", JSON.stringify(r === undefined ? null : r));
        }
        poll();
    });
}
poll();
"""
XML = """<node><interface name="org.halcyon.Test"><method name="Next"><arg type="s" direction="out"/></method>
<method name="Answer"><arg type="s" direction="in"/></method></interface>
<interface name="org.freedesktop.Notifications"><method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/>
<arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
<arg type="a{sv}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/></method>
<method name="CloseNotification"><arg type="u" direction="in"/></method></interface>
<interface name="org.kde.StatusNotifierWatcher"><method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method></interface>
<interface name="org.freedesktop.ScreenSaver"><method name="GetActive"><arg type="b" direction="out"/></method></interface></node>"""
NODE = Gio.DBusNodeInfo.new_for_xml(XML)
ENTRY = """
import gi
gi.require_version("Gtk", "4.0")
from gi.repository import Gtk
def start(app):
    w, e = Gtk.ApplicationWindow(application=app, title="Entry", default_width=500, default_height=300), Gtk.Entry(valign=3)
    e.connect("changed", lambda e: print("TEXT", e.get_text(), flush=True))
    w.set_child(e)
    w.present()
    e.grab_focus()
app = Gtk.Application(application_id="org.halcyon.spike.Entry", flags=32)
app.connect("activate", start)
app.run([])
"""
lock = threading.Condition()
waiting, questions, answers, notes, trays = [], [], [], [], []


def served(_conn, _sender, _path, _iface, method, args, call):
    with lock:
        if method == "Next":
            if questions:
                call.return_value(GLib.Variant("(s)", (questions.pop(0),)))
            else:
                waiting.append(call)
        elif method == "Notify":
            notes.append(args.unpack())
            call.return_value(GLib.Variant("(u)", (len(notes),)))
        elif method == "GetActive":
            call.return_value(GLib.Variant("(b)", (False,)))
        else:
            {"Answer": answers, "RegisterStatusNotifierItem": trays}.get(method, []).append(args.unpack()[0])
            call.return_value(None)
        lock.notify_all()


def kwin(code, seconds=5):
    with lock:
        n = len(answers)
        if waiting:
            waiting.pop(0).return_value(GLib.Variant("(s)", (code,)))
        else:
            questions.append(code)
        assert lock.wait_for(lambda: len(answers) > n, seconds), "KWin did not answer: " + code
        r = json.loads(answers[-1])
    assert not (isinstance(r, str) and r.startswith("ERROR")), r
    return r


# KWin drops a call that waits longer than about 25 s.
def keep_probe_alive():
    while True:
        time.sleep(10)
        with lock:
            while waiting:
                waiting.pop(0).return_value(GLib.Variant("(s)", ("",)))


def bridge(method, *args, sig="", conn=None, seconds=12):
    r = (conn or bus).call_sync(BRIDGE, "/org/halcyon/Bridge", "org.halcyon.Bridge1", method, GLib.Variant(f"({sig})", args), None, 0,
                                int(seconds * 1000), None)
    return r.unpack()[0] if r.n_children() else None


def refused(method, *args, sig="", conn=None):
    try:
        bridge(method, *args, sig=sig, conn=conn)
    except GLib.Error as e:
        return e.message.split(":")[1] if "GDBus.Error" in e.message else e.message
    return ""


def layout():
    return json.loads(bridge("GetLayout"))


def items():
    return json.loads(bridge("ListItems"))


def wid(title):
    # The bridge hears of a new window a few ms after KWin has it.
    return wait(f"{title} in the list", 1, lambda: [i["id"] for i in items() if i["title"] == title])[0]


def titles():
    return [t["title"] for t in layout()["tiles"]]


def in_vr(*want):
    """Waits until exactly these windows are in the row, all of them visible."""
    return wait(f"{want} in VR", 5, lambda: titles() == list(want) and not layout()["blocked"])


def row(*want):
    """These windows in the row, the first as the main one."""
    bridge("HideAll")
    for p in layout()["pinned"]:
        bridge("HideWindow", p["id"], sig="s")
    for title in want[1:]:
        bridge("ActivateItem", wid(title), sig="s")
        bridge("LockWindow", wid(title), -1, sig="si")
    if want:
        bridge("ActivateItem", wid(want[0]), sig="s")
    return in_vr(*want)


def desk():
    return {t: kwin(f"rect('{t}')") for t in apps if kwin(f"!!win('{t}')")}


def same(a, b):
    return all(max(abs(x - y) for x, y in zip(a[t], b[t])) <= 2 for t in a)


def nudge():
    """The desk's own mouse."""
    wl("move 900 500")


def tool(args):
    p = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=open(TMP + "/wl.log", "a"), stderr=subprocess.STDOUT, text=True, env=WAYLAND)
    children.append(p)

    def send(line):
        p.stdin.write(line + "\n")
        p.stdin.flush()
        time.sleep(0.1)
    return send


def open_app(title, colour, x11=False, moving=True, seconds=8):
    env = {**WAYLAND, **X11} if x11 else WAYLAND
    apps[title] = spawn(title, [sys.executable, ROOT + "/tools/test_window.py", title, colour, *([] if moving else ["static"])], env=env)
    wait(title, seconds, lambda: kwin(f"!!win('{title}')"))


def start_kwin():
    global wl, WAYLAND, X11
    for name, iface in (("org.halcyon.Test", 0), ("org.freedesktop.Notifications", 1), ("org.kde.StatusNotifierWatcher", 2),
                        ("org.freedesktop.ScreenSaver", 3)):
        path = {0: "/org/halcyon/Test", 1: "/org/freedesktop/Notifications", 2: "/StatusNotifierWatcher", 3: "/ScreenSaver"}[iface]
        bus.register_object(path, NODE.interfaces[iface], served, None, None)
        Gio.bus_own_name_on_connection(bus, name, 0, None, None)
    threading.Thread(target=GLib.MainLoop().run, daemon=True).start()
    spawn("kwin", ["kwin_wayland", "--virtual", "--width", "1920", "--height", "1080", "--output-count", "2", "--xwayland", "--socket",
                   "halcyon-test", "--no-lockscreen", "--no-global-shortcuts", 'sh -c "env > $XDG_RUNTIME_DIR/kwin-env"'])
    run = os.environ["XDG_RUNTIME_DIR"]
    wait("KWin", 15, lambda: "XAUTHORITY=" in open(run + "/kwin-env").read() if os.path.exists(run + "/kwin-env") else False)
    env = dict(line.split("=", 1) for line in open(run + "/kwin-env").read().splitlines() if "=" in line)
    WAYLAND = {**os.environ, "WAYLAND_DISPLAY": "halcyon-test", "GDK_BACKEND": "wayland"}
    X11 = {"GDK_BACKEND": "x11", "DISPLAY": env.get("DISPLAY", ""), "XAUTHORITY": env.get("XAUTHORITY", "")}
    # Plasma tells D-Bus about its display, too; the bridge is started from there.
    activation = {k: WAYLAND[k] for k in ("WAYLAND_DISPLAY", "XDG_CURRENT_DESKTOP", "RUST_LOG")}
    bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "UpdateActivationEnvironment",
                  GLib.Variant("(a{ss})", (activation,)), None, 0, 5000, None)
    with open(TMP + "/probe.js", "w") as f:
        f.write(PROBE)
    for method, args in (("loadScript", GLib.Variant("(ss)", (TMP + "/probe.js", "halcyon-test"))), ("start", None)):
        wait("scripting", 5, lambda: bus.call_sync("org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting", method, args, None, 0, 5000, None) is not None)
    threading.Thread(target=keep_probe_alive, daemon=True).start()
    for title, c in COLOURS.items():
        open_app(title, "%02x%02x%02x" % c, x11=title == "Blue", moving=title != "Green")
    time.sleep(0.4)
    for i, t in enumerate(COLOURS):
        kwin(f"win('{t}').frameGeometry = {{x: {100 + i * 90}, y: {60 + i * 40}, width: 820, height: 560}}; 1")
    time.sleep(0.4)


# ---- with the host

def ctl(*args):
    return subprocess.run([BIN + "/halcyonctl", *args], capture_output=True, text=True).stdout.strip()


def picture(name):
    """The left eye as {colour: number of pixels}, every 2nd pixel."""
    ctl("capture", f"{TMP}/{name}")
    p = GdkPixbuf.Pixbuf.new_from_file(next(f"{TMP}/{name}/{f}" for f in sorted(os.listdir(f"{TMP}/{name}")) if "left" in f))
    data, n, stride, count = p.get_pixels(), p.get_n_channels(), p.get_rowstride(), {}
    for y in range(0, p.get_height(), 2):
        for x in range(0, p.get_width(), 2):
            r, g, b = data[y * stride + x * n:y * stride + x * n + 3]
            for title, (cr, cg, cb) in {**COLOURS, "menu": (255, 255, 0), "olive": (0x80, 0x80, 0), "dialog": (0, 0xC0, 0xC0)}.items():
                if abs(r - cr) < 14 and abs(g - cg) < 14 and abs(b - cb) < 14:
                    count[title] = count.get(title, 0) + 1
    return count


def clicks(title):
    return re.findall(r"^CLICK \w+ (-?\d+) (-?\d+)", open(f"{TMP}/{title}.log").read(), re.M)


def host_windows():
    now = layout()
    order, want = [q["id"] for q in now["tiles"]], {q["id"] for k in ("tiles", "pinned") for q in now[k]}

    def current():
        found = json.loads(ctl("context"))["windows"]
        ids = [w["id"] for w in found if not w.get("popup_of")]
        return found if set(ids) == want and (now["pinned"] or ids == order) else None

    return wait("the host's windows", 3, current) or json.loads(ctl("context"))["windows"]


def click(title, fx, fy, button="left"):
    """Clicks at a fraction of the window through the laser; the window and position it reached."""
    now, window = host_windows(), wid(title)
    x, y, w, h = next(p for p in now if p["id"] == window)["source"]
    before = {t: len(clicks(t)) for t in apps}
    ctl("aim", f"win:{[p['id'] for p in now].index(window)},{x + fx * w},{y + fy * h}")
    time.sleep(0.35)
    ctl("click", button)
    time.sleep(0.4)
    return [(t, *map(int, clicks(t)[-1])) for t in apps if len(clicks(t)) > before[t]]


def input_part():
    before = desk()
    spawn("host", [BIN + "/halcyon-host", "--headless-bridge", "--fake-aim", "--no-voice", "--no-agent", "--size", "3840x2160",
                   "--scale", "2.5"], cwd=ROOT, env={**WAYLAND, "HALCYON_REST_AFTER": "2"})
    if not wait("the dashboard", 25, lambda: layout()["ready"]):
        return check("the host opens the dashboard", False)
    m = layout()["monitor"]
    check("the host starts the bridge and opens the dashboard", [m["width"], m["height"], m["scale"]] == [1536, 864, 2.5], str(m))
    check("the desk's monitors stay", kwin("workspace.screens.filter(s => !s.name.includes('halcyon')).map(s => [s.geometry.x, s.geometry.y])")
          == [[0, 0], [1920, 0]])
    # The host shows windows a second after it has connected.
    wait("the host", 10, lambda: "dashboard monitor logical" in open(TMP + "/host.log").read())
    time.sleep(0.5)

    print("-- pictures")
    t = time.monotonic()
    bridge("ActivateItem", wid("Red"), sig="s")
    in_vr("Red")
    check("a window gets its stream", not layout()["blocked"], f"after {(time.monotonic() - t) * 1000:.0f} ms")
    row("Red", "Green", "Blue")
    time.sleep(0.7)
    p = picture("red-green")
    check("Red and Green have their own pictures", min(p.get("Red", 0), p.get("Green", 0)) > 1500, str(p))
    row("Blue", "Red", "Green")
    time.sleep(0.7)
    p = picture("blue-red")
    check("so has Blue (X11)", min(p.get("Red", 0), p.get("Blue", 0)) > 1500, str(p))
    row("Red", "Green", "Blue")
    time.sleep(0.5)

    print("-- input")
    for title in ("Red", "Green", "Blue", "Red"):
        got = click(title, 0.5, 0.5)
        check(f"a click on {title} reaches it", len(got) == 1 and got[0][0] == title, str(got))
    a, b = click("Green", 0.25, 0.3), click("Green", 0.75, 0.8)
    want = kwin("rect('Green')")
    moved = [b[0][i] - a[0][i] for i in (1, 2)] if a and b else None
    check("the point under the laser is the point clicked", moved and all(abs(m - 0.5 * s) < 5 for m, s in zip(moved, want[2:])),
          f"moved {moved}, half the window is {[s / 2 for s in want[2:]]}")

    print("-- menus")
    for title in ("Green", "Blue"):
        row("Red", title, *({"Green", "Blue"} - {title}))
        time.sleep(0.4)
        click(title, 0.05, 0.3, "right")
        time.sleep(0.4)
        n = [q["parent"] == wid(title) for q in layout()["popups"]]
        p = picture("menu-" + title)
        check(f"the menu of {title} is shown", n and all(n) and p.get("menu", 0) > 60, f"popups {n}, {p}")
        # An X11 app doesn't see clicks on Wayland windows: its menu stays open, as on KWin's desktop.
        other = "Red" if title == "Green" else "Blue"
        got = click(other, 0.6, 0.9)
        wait("the menu to close", 2, lambda: not layout()["popups"])
        check(f"clicking {other} closes it", not layout()["popups"], str(got))
        got = click("Red", 0.5, 0.6)
        check("and Red gets the next click", got and got[0][0] == "Red", str(got))

    print("-- dialogs")
    for title in ("Red", "Blue"):
        row(title)
        time.sleep(0.4)
        apps[title].send_signal(signal.SIGUSR1)
        wait("the dialog", 3, lambda: layout()["popups"])
        time.sleep(0.5)
        q, p = layout()["popups"], picture("dialog-" + title)
        check(f"the dialog of {title} has a stream of its own", q and q[0]["capture"]["node"] > 0 and p.get("dialog", 0) > 500, str(p))
        apps[title].send_signal(signal.SIGUSR1)
        wait("the dialog to close", 3, lambda: not layout()["popups"])

    print("-- pinned")
    row("Red", "Green")
    for side in ("left", "right"):
        bridge("SetPin", wid("Green"), side, sig="ss")
        time.sleep(0.8)
        got = click("Green", 0.5, 0.5)
        check(f"a window pinned {side} can be clicked", len(got) == 1 and got[0][0] == "Green", str(got))

    print("-- hidden for a while")
    received = lambda: json.loads(ctl("stats"))["stream_received"]  # noqa: E731
    row("Red", "Green")
    ctl("toggle")
    paused = wait("the pause", 6, lambda: "the window streams pause" in open(TMP + "/host.log").read())
    time.sleep(1.5)
    n = received()
    time.sleep(1.5)
    check("the streams pause", paused and received() == n and layout()["ready"], f"{received() - n} frames")
    apps["Green"].send_signal(signal.SIGUSR2)
    time.sleep(0.5)
    ctl("toggle")
    time.sleep(1.5)
    p = picture("back")
    check("a window that changed meanwhile is shown as it is now", p.get("olive", 0) > 1000 and not p.get("Green"), str(p))
    check("and the streams go on", received() > n + 30, f"{received() - n} frames")

    print("-- leaving")
    host = children[-1]
    host.terminate()
    host.wait(8)
    wait("the dashboard to close", 5, lambda: kwin("workspace.screens.length") == 2)
    after = desk()
    check("every window is back where it was", same(before, after), str({t: (before[t], after[t]) for t in before if before[t] != after[t]}))
    errors = [x for x in open(f"{TMP}/host.log").read().split("\n") if " ERROR " in x]
    check("the host logged no errors", not errors, "\n".join(errors[:5]))


def life_part():
    kwin("win('Pink').setMaximize(true, true); 1")
    kwin("win('Green').minimized = true; 1")
    time.sleep(0.4)
    before = desk()
    node = bridge("OpenDashboard", 3840, 2160, 2.5, sig="iid")
    wait("the monitor", 5, lambda: layout()["ready"])
    check("the dashboard opens", node > 0 and layout()["ready"], f"node {node}")
    time.sleep(0.8)
    after = desk()
    check("the windows on the desktop keep their sizes", same(before, after), str({t: (before[t], after[t]) for t in before if before[t] != after[t]}))

    print("-- items")
    now = items()
    check("the task manager's launchers come first", now[0]["id"] == "app:org.halcyon.spike.Launched.desktop" and now[0]["favorite"], str(now[0]))
    red = next(i for i in now if i["title"] == "Red")
    check("windows have their app's name", red["name"] == "Red app" and red["running"], str(red))
    check("one entry per window", sorted(i["title"] for i in now if i["kind"] == "window") == sorted(COLOURS), "")

    print("-- switching")
    slow = []
    for i in range(12):
        title = ("Pink", "Red")[i % 2]
        t = time.monotonic()
        bridge("ActivateItem", wid(title), sig="s")
        slow.append(round((time.monotonic() - t) * 1000) if in_vr(title) else None)
        time.sleep((0.05, 0.3, 0.6)[i % 3])
    check("12 switches of the main window", None not in slow, f"ms {slow}")
    check("the last one's place on the desktop is free again", wait("Pink", 2, lambda: kwin("win('Pink').maximizeMode") == 3))
    bridge("ActivateItem", wid("Green"), sig="s")
    check("a minimised window can be shown", in_vr("Green"))

    print("-- the row")
    row("Red", "Green", "Blue")

    def moved(what, want, *calls):
        for method, title, arg in calls:
            bridge(method, wid(title), arg, sig="ss" if method == "SetPin" else "si")
        in_vr(*want)
        now = layout()
        locked = [q["locked"] for q in now["tiles"]]
        check(what, titles() == want and locked == [False, True, True] and not now["pinned"], f"{titles()} {locked}")

    def carried(title):
        return ("SetPin", title, "detached")

    moved("the main window dropped on a side window swaps with it", ["Green", "Red", "Blue"], carried("Red"), ("LockWindow", "Red", 1))
    moved("a side window dropped on the main one swaps with it", ["Blue", "Red", "Green"], carried("Blue"), ("LockWindow", "Blue", 0))
    moved("a side window goes back to its slot", ["Blue", "Red", "Green"], carried("Red"), ("SetPin", "Red", ""))
    moved("a floating window pushes the others right", ["Blue", "Green", "Red"], carried("Green"), carried("Green"), ("LockWindow", "Green", 1))

    print("-- sizes")
    row("Red")
    bridge("ResizeWindow", wid("Red"), 1000, 600, sig="sii")
    wait("the size", 3, lambda: layout()["tiles"][0]["width"] == 1000)
    size = lambda: [layout()["desired_width_px"], layout()["desired_height_px"]]  # noqa: E731
    check("smaller: the monitor stays", size() == [3840, 2160] and layout()["tiles"][0]["width"] == 1000, str(size()))
    bridge("ResizeWindow", wid("Red"), 1900, 1000, sig="sii")
    time.sleep(0.3)
    check("larger: a larger monitor is asked for once", size() == [4920, 3120], str(size()))
    bridge("ResizeWindow", wid("Red"), 1920, 1200, sig="sii")
    time.sleep(0.3)
    check("and not again", size() == [4920, 3120], str(size()))
    bridge("SetDashboardScale", 2.0, sig="d")
    in_vr("Red")
    check("another scale", kwin("workspace.screens.find(s => s.name.includes('halcyon')).devicePixelRatio") == 2 and layout()["monitor"]["scale"] == 2
          and layout()["tile_gap"] == 16, str(layout()["monitor"]))
    bridge("SetDashboardScale", 2.5, sig="d")

    print("-- input")
    row("Red", "Green")
    red_at = [t["x"] + 200 for t in layout()["tiles"]]
    wrong = 0
    for i in range(30):
        title = ("Red", "Green")[i % 2]
        n = len(clicks(title))
        bridge("PointerMotion", red_at[i % 2], 200.0 + i, sig="dd")
        bridge("PointerButton", 1, True, sig="ub")
        bridge("PointerButton", 1, False, sig="ub")
        wrong += not wait(title, 1, lambda: len(clicks(title)) == n + 1)
    check("30 clicks on alternating windows", wrong == 0, f"{wrong} wrong")
    check("the clicked window has the focus", wait("focus", 1, lambda: layout()["focused_id"] == wid("Green")))
    wait("the mouse to be the desk's again", 2, lambda: time.sleep(0.3) or True)
    nudge()
    pos = kwin("[workspace.cursorPos.x, workspace.cursorPos.y]")
    check("the desk's mouse has its pointer", pos == [900, 500], str(pos))

    print("-- typing")
    focus = []
    bus.signal_subscribe(BRIDGE, "org.halcyon.Bridge1", "TextFocus", None, None, 0, lambda *a: focus.append(a[5].unpack()))
    entry = spawn("Entry", [sys.executable, "-c", ENTRY], env=WAYLAND)
    wait("the entry", 8, lambda: kwin("!!win('Entry')"))
    row("Entry")
    check("a text field with the focus is reported", wait("it", 3, lambda: focus and focus[-1][:2] == (True, wid("Entry"))), str(focus))
    typed = lambda: re.findall(r"^TEXT (.*)", open(TMP + "/Entry.log").read(), re.M)[-1:]  # noqa: E731
    text = 'Grüße, "VR" 日本 €🙂 {a|b}'
    bridge("TypeText", text, sig="s")
    check("any text can be typed", wait("the text", 4, lambda: typed() == [text]), str(typed()))
    for code in (30, 48):  # a, b
        bridge("KeyCode", code, True, sig="ub")
        bridge("KeyCode", code, False, sig="ub")
    check("and keys pressed", wait("the keys", 2, lambda: typed() == [text + "ab"]), str(typed()))
    lock_screen = lambda on: bus.emit_signal(None, "/ScreenSaver", "org.freedesktop.ScreenSaver", "ActiveChanged",  # noqa: E731
                                             GLib.Variant("(b)", (on,)))
    lock_screen(True)
    time.sleep(0.2)
    bridge("KeyCode", 30, True, sig="ub")
    bridge("KeyCode", 30, False, sig="ub")
    check("nothing is typed while the screen is locked", "NoFocus" in refused("TypeText", "x", sig="s") and (time.sleep(0.4) or typed() == [text + "ab"]))
    lock_screen(False)
    entry.terminate()
    check("closing the app takes it out of VR", wait("it", 3, lambda: not titles()))

    print("-- new windows")
    row("Red", "Green")
    bridge("PointerMotion", red_at[0], 200.0, sig="dd")
    bridge("PointerButton", 1, True, sig="ub")
    bridge("PointerButton", 1, False, sig="ub")
    open_app("FromVr", "808080", moving=False)
    check("a window opened from VR appears there", wait("it", 2, lambda: "FromVr" in titles()), str(titles()))
    time.sleep(0.5)
    nudge()
    time.sleep(0.3)
    open_app("FromDesk", "808080", moving=False)
    time.sleep(1)
    where = kwin("win('FromDesk').output.name")
    check("one opened at the desk stays there", "FromDesk" not in titles() and "halcyon" not in where, where)
    bridge("ActivateItem", "app:org.halcyon.spike.Launched.desktop", sig="s")
    check("a launched app is shown", wait("it", 8, lambda: titles()[0] == "Launched" and not layout()["blocked"]), str(titles()))
    bridge("CloseWindow", wid("Launched"), sig="s")
    check("and closed", wait("it to close", 4, lambda: not kwin("!!win('Launched')")))

    print("-- the desk takes windows back")
    row("Red", "Green")
    time.sleep(1)
    nudge()
    time.sleep(0.8)
    kwin("workspace.activeWindow = win('Green'); 1")
    check("activating a window at the desk returns it", in_vr("Red"), str(titles()))
    kwin("win('Red').minimized = true; 1")
    check("minimising one returns it minimised", wait("no tiles", 3, lambda: not titles()) and wait("minimised", 2, lambda: kwin("win('Red').minimized")))
    kwin("win('Red').minimized = false; 1")

    print("-- hiding and closing")
    row("Red", "Pink")
    bridge("SetPin", wid("Pink"), "left", sig="ss")
    bridge("CloseDashboard")
    wait("only the pinned one", 3, lambda: not titles())
    now = layout()
    check("closing the view keeps pinned windows", now["open"] and not now["view_open"] and [p["title"] for p in now["pinned"]] == ["Pink"], "")
    bridge("OpenDashboard", 3840, 2160, 2.5, sig="iid")
    check("opening it brings the others back", in_vr("Red", "Pink"), str(titles()))
    bridge("CloseDashboardForExit")
    wait("the monitor to go", 5, lambda: kwin("workspace.screens.length") == 2)
    time.sleep(0.6)
    kwin("win('Green').minimized = true; 1")
    after = desk()
    check("every window is back where it was", same(before, after), str({t: (before[t], after[t]) for t in before if before[t] != after[t]}))
    state = kwin("['Red','Green','Blue','Pink'].map(t => [win(t).maximizeMode, win(t).desktops.length, win(t).noBorder])")
    check("with its own settings", state[3][0] == 3 and all(s[1] == 1 for s in state) and all(s[0] == 0 for s in state[:3]), str(state))


def bridge_pid():
    return int(bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetConnectionUnixProcessID",
                             GLib.Variant("(s)", (BRIDGE,)), None, 0, 2000, None).unpack()[0])


def new_client():
    address = os.environ["DBUS_SESSION_BUS_ADDRESS"]
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    return Gio.DBusConnection.new_for_address_sync(address, flags, None, None)


def hello(conn, token, answer):
    """`Hello` with the user's `answer` to the notification; the token or the error."""
    n, out = len(notes), []

    def ask():
        try:
            out.append(bridge("Hello", token, sig="s", conn=conn))
        except GLib.Error as e:
            out.append("ERROR " + e.message)

    t = threading.Thread(target=ask)
    t.start()
    if answer:
        wait("the notification", 3, lambda: len(notes) > n)
        time.sleep(0.2)
        bus.emit_signal(None, "/org/freedesktop/Notifications", "org.freedesktop.Notifications", "ActionInvoked",
                        GLib.Variant("(us)", (len(notes), answer)))
    t.join(5)
    return out[0] if out else None


def access_part():
    before = desk()
    check("nothing works without permission", "AccessDenied" in refused("ListItems") and "AccessDenied" in refused("GetLayout"))
    check("a refusal holds", "AccessDenied" in str(hello(bus, "", "deny")) and "AccessDenied" in str(hello(bus, "", None)))
    client = new_client()
    token = hello(client, "", "allow")
    check("the user can allow a program", token and len(token) == 64, notes[-1][3])
    check("the question names the program", os.path.realpath(sys.executable) in notes[-1][4] and notes[-1][5] == ["allow", "Allow", "deny", "Deny"], "")
    saved = open(os.environ["XDG_CONFIG_HOME"] + "/halcyon/approved-callers.json").read()
    check("only the token's hash is stored", token not in saved)
    n = len(notes)
    second = new_client()
    check("a known program isn't asked again", hello(second, token, None) == token and len(notes) == n)

    print("-- one owner")
    bridge("OpenDashboard", 3840, 2160, 2.5, sig="iid", conn=client)
    check("others can't use the dashboard", "AccessDenied" in refused("HideAll", conn=second))
    look = lambda: json.loads(bridge("GetLayout", conn=client))  # noqa: E731
    window = lambda t: next(i["id"] for i in json.loads(bridge("ListItems", conn=client)) if i["title"] == t)  # noqa: E731
    wait("the monitor", 5, lambda: look()["ready"])
    check("KWin's permission check lets the installed bridge in", look()["ready"])
    check("typing needs a focused window in VR", "NoFocus" in refused("TypeText", "x", sig="s", conn=client))
    n = len(clicks("Red"))
    bridge("PointerMotion", 300.0, 300.0, sig="dd", conn=client)
    bridge("PointerButton", 1, True, sig="ub", conn=client)
    bridge("PointerButton", 1, False, sig="ub", conn=client)
    time.sleep(0.3)
    check("nothing on the desktop can be clicked", len(clicks("Red")) == n and sum(len(clicks(t)) for t in COLOURS) == n)

    print("-- the tray")
    wait("the tray icon", 3, lambda: trays)
    tray = trays[-1]
    get = lambda path, iface, name: bus.call_sync(  # noqa: E731
        tray, path, "org.freedesktop.DBus.Properties", "Get", GLib.Variant("(ss)", (iface, name)), None, 0, 2000, None).unpack()[0]
    menu = get("/StatusNotifierItem", "org.kde.StatusNotifierItem", "Menu")
    entries = bus.call_sync(tray, menu, "com.canonical.dbusmenu", "GetLayout", GLib.Variant("(iias)", (0, -1, [])), None, 0, 2000, None).unpack()[1][2]
    stop = next(e[0] for e in entries if "Stop" in e[1].get("label", ""))
    check("a tray icon shows who uses it", "python" in entries[0][1]["label"], str([e[1].get("label") for e in entries]))
    bridge("ActivateItem", window("Red"), sig="s", conn=client)
    wait("Red", 4, lambda: look()["tiles"] and not look()["blocked"])
    bus.call_sync(tray, menu, "com.canonical.dbusmenu", "Event", GLib.Variant("(isvu)", (stop, "clicked", GLib.Variant("i", 0), 0)), None, 0, 2000, None)
    wait("the monitor to go", 5, lambda: kwin("workspace.screens.length") == 2)
    check("its Stop closes the dashboard and shuts the program out", "AccessDenied" in refused("GetLayout", conn=client))
    check("the window is back", same(before, desk()), str(desk()["Red"]))

    print("-- the program ends")
    bridge("OpenDashboard", 3840, 2160, 2.5, sig="iid", conn=second)
    client = second
    wait("the monitor", 5, lambda: look()["ready"])
    bridge("ActivateItem", window("Green"), sig="s", conn=second)
    wait("Green", 4, lambda: look()["tiles"] and not look()["blocked"])
    second.close_sync()
    check("the dashboard closes with it", wait("the monitor to go", 5, lambda: kwin("workspace.screens.length") == 2) and same(before, desk()))

    print("-- the bridge crashes")
    client = new_client()
    hello(client, token, None)
    bridge("OpenDashboard", 3840, 2160, 2.5, sig="iid", conn=client)
    wait("the monitor", 5, lambda: look()["ready"])
    for t in ("Red", "Blue"):
        bridge("ActivateItem", window(t), sig="s", conn=client)
        bridge("LockWindow", window(t), -1, sig="si", conn=client)
    wait("both", 4, lambda: len(look()["tiles"]) == 2 and not look()["blocked"])
    pid = bridge_pid()
    os.kill(pid, signal.SIGKILL)
    wait("the monitor to go", 5, lambda: kwin("workspace.screens.length") == 2)
    time.sleep(1)
    after = desk()
    check("the windows return without it", same(before, after), str({t: (before[t], after[t]) for t in before if before[t] != after[t]}))
    check("and D-Bus starts a new one", hello(new_client(), token, None) == token and bridge_pid() != pid)

    print("-- the bridge is told to end")
    client = new_client()
    hello(client, token, None)
    bridge("OpenDashboard", 3840, 2160, 2.5, sig="iid", conn=client)
    wait("the monitor", 5, lambda: look()["ready"])
    bridge("ActivateItem", window("Red"), sig="s", conn=client)
    wait("Red", 4, lambda: look()["tiles"] and not look()["blocked"])
    os.kill(bridge_pid(), signal.SIGTERM)
    wait("the monitor to go", 5, lambda: kwin("workspace.screens.length") == 2)
    time.sleep(0.4)
    after = desk()
    check("the windows return first", same(before, after), str({t: (before[t], after[t]) for t in before if before[t] != after[t]}))


start_kwin()
wl = tool([BIN + "/examples/wl-probe"]) if PARTS == ["life"] else None
{"input": input_part, "life": life_part, "access": access_part}[PARTS[0]]()
log = open(TMP + "/err").read() + open(TMP + "/kwin.log").read()
bad = re.findall(r".*(?:ERROR halcyon_kde|panicked|halcyon: .*rror).*", log)
check("the bridge and its script logged no errors", not bad, "\n".join(bad[:5]))
print(f"{sum(results)} of {len(results)} checks passed")
sys.exit(0 if results and all(results) else 1)
