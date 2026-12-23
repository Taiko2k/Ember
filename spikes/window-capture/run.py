#!/usr/bin/env python3
"""Per-window capture, tried out in a private headless GNOME (its own bus, settings and
display; it only shares the user's PipeWire). Nothing on the real desktop is touched.

Usage: run.py behaviour | cost      Build first: CARGO_TARGET_DIR=target/pw cargo build -p window-capture
"""
import atexit
import glob
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
TOOL = os.environ.get("TOOL") or os.path.join(HERE, "../../target/pw/debug/window-capture")
DESK = (2560, 1080)
MON = (3840, 2160)
SCALE = 2.5


def outside(mode):
    """Starts this script again on a private bus and cleans up after it."""
    tmp = tempfile.mkdtemp(prefix="underworld-spike-")
    real = os.environ["XDG_RUNTIME_DIR"]
    env = {k: v for k, v in os.environ.items() if k not in ("DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY")}
    for name in ("CONFIG_HOME", "DATA_HOME", "CACHE_HOME", "STATE_HOME", "RUNTIME_DIR"):
        env["XDG_" + name] = os.path.join(tmp, name.lower())
        os.makedirs(env["XDG_" + name], mode=0o700)
    os.symlink(os.path.join(real, "pipewire-0"), os.path.join(env["XDG_RUNTIME_DIR"], "pipewire-0"))
    env.update(GSETTINGS_BACKEND="keyfile", GTK_A11Y="none", GDK_DEBUG="no-portals", SPIKE_TMP=tmp)
    try:
        return subprocess.run(["timeout", "-k", "3", "85", "dbus-run-session", "--", sys.executable,
                               os.path.abspath(__file__), mode], env=env, stderr=open(os.path.join(tmp, "err"), "w")).returncode
    finally:
        if os.environ.get("KEEP"):
            print("kept", tmp)
        else:
            shutil.rmtree(tmp, ignore_errors=True)


if "SPIKE_TMP" not in os.environ:
    sys.exit(outside(sys.argv[1] if len(sys.argv) > 1 else "behaviour"))

import gi  # noqa: E402

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

TMP = os.environ["SPIKE_TMP"]
SC = "org.gnome.Mutter.ScreenCast"
DC = "org.gnome.Mutter.DisplayConfig"
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
ctx = GLib.MainContext.default()
children = []


def spin(seconds, until=None):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        while ctx.iteration(False):
            pass
        if until and until():
            return True
        time.sleep(0.002)
    return False


def call(dest, path, iface, method, sig=None, *args):
    params = GLib.Variant(sig, args) if sig else None
    return bus.call_sync(dest, path, iface, method, params, None, 0, 8000, None).unpack()


def shell(js):
    """Runs JavaScript in the private shell (--unsafe-mode); its JSON result."""
    ok, out = call("org.gnome.Shell", "/org/gnome/Shell", "org.gnome.Shell", "Eval", "(s)", js)
    assert ok, out
    return json.loads(out) if out else None


def spawn(args, **kw):
    p = subprocess.Popen(args, **kw)
    children.append(p)
    return p


@atexit.register
def stop_all():
    for p in reversed(children):
        p.terminate()
    for p in children:
        try:
            p.wait(3)
        except subprocess.TimeoutExpired:
            p.kill()


def start_shell():
    subprocess.run(["gsettings", "set", "org.gnome.shell", "welcome-dialog-last-shown-version", "99"])
    p = spawn(["gnome-shell", "--headless", "--unsafe-mode", "--wayland-display", "underworld-spike",
               "--virtual-monitor", "%dx%d" % DESK], stdout=open(TMP + "/shell.log", "w"), stderr=subprocess.STDOUT)
    for _ in range(100):
        spin(0.1)
        try:
            if shell("Main.layoutManager._startingUp") is False:
                break
        except GLib.Error:
            pass
    shell("Main.overview.hide()")
    shell("""(()=>{globalThis.win = t => global.get_window_actors().map(a => a.meta_window).find(w => w.get_title() === t);
        const seat = global.stage.context.get_backend().get_default_seat();
        globalThis.ptr = seat.create_virtual_device(0); return 1})()""")
    return p


class Tool:
    def __init__(self):
        self.lines = []
        self.out = open(TMP + "/tool.log", "w+")
        self.p = spawn([TOOL], stdin=subprocess.PIPE, stdout=self.out, text=True)
        self.pos = 0

    def send(self, text):
        self.p.stdin.write(text + "\n")
        self.p.stdin.flush()

    def wait(self, want, seconds=3):
        """The next event `want` accepts, or None."""
        found = []

        def poll():
            with open(TMP + "/tool.log") as f:
                f.seek(self.pos)
                for line in f:
                    if not line.endswith("\n"):
                        break
                    self.pos += len(line.encode())
                    e = json.loads(line)
                    if e["event"] in ("error", "stream-error"):
                        print("   tool:", e)
                    if want(e):
                        found.append(e)
                        return True
            return False

        spin(seconds, poll)
        return found[0] if found else None

    def stats(self, seconds):
        self.send("stats")
        self.wait(lambda e: e["event"] == "stats")
        spin(seconds)
        self.send("stats")
        e = self.wait(lambda e: e["event"] == "stats")
        return {s["label"]: s for s in e["streams"]}

    def shot(self, label, ask=True):
        """The next frame; `ask=False`: one that window_stream already asked for."""
        path = f"{TMP}/{label}.raw"
        if ask:
            self.send(f"shot {label} {path}")
        if not self.wait(lambda e: e["event"] == "shot" and e["label"] == label, 1.5):
            return None
        with open(path, "rb") as f:
            return Picture(f.readline(), f.read())


class Picture:
    def __init__(self, head, data):
        self.w, self.h, self.x, self.y, self.full_w, self.full_h = map(int, head.split())
        self.data = data

    def at(self, x, y):
        i = (min(int(y), self.h - 1) * self.w + min(int(x), self.w - 1)) * 4
        b, g, r = self.data[i:i + 3]
        return "%02x%02x%02x" % (r, g, b)

    def box(self, colour, step=4):
        """Bounding box of a colour, in stream pixels."""
        pts = [(x, y) for y in range(0, self.h, step) for x in range(0, self.w, step) if self.at(x, y) == colour]
        if not pts:
            return None
        xs, ys = zip(*pts)
        return min(xs), min(ys), max(xs) + step, max(ys) + step

    def share(self, colour, step=8):
        n = [self.at(x, y) == colour for y in range(0, self.h, step) for x in range(0, self.w, step)]
        return sum(n) / len(n)


class Cast:
    """One ScreenCast session holding streams of any kind."""

    def __init__(self):
        self.path = call(SC, "/org/gnome/Mutter/ScreenCast", SC, "CreateSession", "(a{sv})", {})[0]
        self.nodes = {}
        self.started = False

    def add(self, method, **options):
        sig = {"window_id": ("window-id", "t"), "cursor_mode": ("cursor-mode", "u")}
        opts = {sig[k][0]: GLib.Variant(sig[k][1], v) for k, v in options.items()}
        path = call(SC, self.path, SC + ".Session", method, "(a{sv})", opts)[0]
        bus.signal_subscribe(SC, SC + ".Stream", "PipeWireStreamAdded", path, None, 0,
                             lambda *a: self.nodes.__setitem__(path, a[5].unpack()[0]))
        return path

    def start(self):
        call(SC, self.path, SC + ".Session", "Start")

    def node(self, path):
        spin(3, lambda: path in self.nodes)
        return self.nodes[path]


def monitor(tool, size=MON):
    """A virtual monitor at SCALE, right of the desk. Returns its logical rectangle."""
    cast = Cast()
    path = cast.add("RecordVirtual", cursor_mode=0)
    cast.start()
    tool.send(f"add monitor {cast.node(path)} {size[0]}x{size[1]}")
    assert tool.wait(lambda e: e["event"] == "first-frame", 5), "no monitor"
    spin(0.5)
    serial, mons, logical, _ = call(DC, "/org/gnome/Mutter/DisplayConfig", DC, "GetCurrentState")
    mode = {m[0][0]: next(x[0] for x in m[1] if x[6].get("is-current")) for m in mons}
    ours = next(m[0][0] for m in mons if (m[1][0][1], m[1][0][2]) == size)
    layout = [(DESK[0], 0, SCALE, 0, False, [(ours, mode[ours], {})]) if spec == ours
              else (0, 0, 1.0, 0, True, [(spec, mode[spec], {})]) for spec in (lm[5][0][0] for lm in logical)]
    call(DC, "/org/gnome/Mutter/DisplayConfig", DC, "ApplyMonitorsConfig", "(uua(iiduba(ssa{sv}))a{sv})", serial, 1, layout, {})
    spin(1)
    shell(f"globalThis.dash = Main.layoutManager.monitors.find(m => m.x === {DESK[0]}).index")
    return cast, (DESK[0], 0, int(size[0] / SCALE), int(size[1] / SCALE))


COLOURS = ["c00000", "00c000", "0000c0", "c000c0", "00c0c0", "804000"]


def window(name, colour, x11=False):
    env = {**os.environ, "WAYLAND_DISPLAY": "underworld-spike", "GDK_BACKEND": "wayland"}
    if x11:
        env.update(GDK_BACKEND="x11", DISPLAY=shell("imports.gi.GLib.getenv('DISPLAY')"),
                   XAUTHORITY=shell("imports.gi.GLib.getenv('XAUTHORITY')") or "")
        env.pop("WAYLAND_DISPLAY")
    out = open(f"{TMP}/{name}.out", "w")
    spawn([sys.executable, HERE + "/test_window.py", name, colour], env=env, stdout=out)
    assert spin(8, lambda: shell(f"!!win('{name}')")), f"{name} did not open"


def place(name, x, y, w, h):
    shell(f"(()=>{{const w = win('{name}'); w.move_to_monitor(dash); w.move_resize_frame(false, {x}, {y}, {w}, {h}); w.raise(); return 1}})()")


def window_stream(tool, name, label=None, window_id=None):
    """Starts a stream of one window; ms from the request to its first frame. With a label the
    first frame is kept (`tool.shot(label, ask=False)`): a menu that stands still sends no other."""
    t = time.monotonic()
    cast = Cast()
    path = cast.add("RecordWindow", window_id=window_id or shell(f"win('{name}').get_id()"), cursor_mode=0)
    cast.start()
    tool.send(f"add {label or name} {cast.node(path)}")
    if label:
        tool.send(f"shot {label} {TMP}/{label}.raw")
    ok = tool.wait(lambda e: e["event"] == "first-frame" and e["label"] == (label or name), 3)
    return cast, round((time.monotonic() - t) * 1000) if ok else None


results = []


def check(name, ok, detail=""):
    results.append(ok)
    print("PASS" if ok else "FAIL", name, "|", detail, flush=True)


def frame_and_buffer(name):
    return shell(f"(()=>{{const w = win('{name}'), f = w.get_frame_rect(), b = w.get_buffer_rect(); "
                 "return {frame: [f.x, f.y, f.width, f.height], buffer: [b.x, b.y, b.width, b.height]}})()")


def pointer(x, y, button=None):
    shell(f"ptr.notify_absolute_motion(0, {x}, {y})")
    spin(0.12)
    if button:
        for state in (1, 0):
            shell(f"ptr.notify_button(0, {button}, {state})")
            spin(0.05)


def behaviour():
    tool = Tool()
    # The first use of a new virtual pointer can lose a coordinate.
    pointer(100, 100)
    window("Red", COLOURS[0]); window("Green", COLOURS[1]); window("Xeleven", COLOURS[2], x11=True)
    cast, (mx, my, mw, mh) = monitor(tool)
    names = {"Red": COLOURS[0], "Green": COLOURS[1], "Xeleven": COLOURS[2]}
    slot = (mx + 13, my + 13, mw - 26, mh - 26)
    casts = {}
    for n in names:
        place(n, *slot)
    spin(1)
    for n in names:
        casts[n], ms = window_stream(tool, n)
        check(f"{n}: stream starts", ms is not None, f"first frame after {ms} ms")
    spin(0.5)

    def look(why, only=names):
        for n in only:
            p, g = tool.shot(n), frame_and_buffer(n)
            if not p:
                check(f"{n}: {why}", False, "no frame")
                continue
            box = p.box(names[n])
            # Where the window's frame should be inside the crop, from GNOME's own numbers.
            # The stream has the client's own resolution: 2.5 px per unit here, 3 for X11.
            scale = p.w / g["buffer"][2]
            fx, fy, fw, fh = ((g["frame"][i] - (g["buffer"][i] if i < 2 else 0)) * scale for i in range(4))
            ok = box and all(abs(a - b) <= 12 for a, b in ((box[0], fx), (box[2], fx + fw), (box[3], fy + fh)))
            check(f"{n}: {why}", bool(ok), f"{scale:.2f} px/unit, crop {p.w}x{p.h}+{p.x}+{p.y} of {p.full_w}x{p.full_h}, colour at {box}, "
                  f"frame should span {fx:.0f}..{fx + fw:.0f}, bottom {fy + fh:.0f}")

    look("all three stacked in one place")
    shell("Main.overview.show()"); spin(1.2)
    look("overview open")
    shell("Main.overview.hide()"); spin(0.8)
    place("Red", mx + 100, my + 60, 700, 500); spin(0.8)
    s = tool.stats(0.5)["Red"]
    look(f"resized without a new format ({s['formats']} new)", ["Red"])
    place("Red", *slot); spin(0.8)

    print("-- input")
    for n in names:
        shell(f"win('{n}').raise()"); pointer(mx + mw // 2, my + mh // 2, 1); spin(0.2)
        got = open(f"{TMP}/{n}.out").read().split("\n")[-2:-1]
        check(f"{n}: click reaches it once raised", bool(got) and got[0].startswith(f"CLICK {n}"), str(got))

    print("-- menus")
    for n in ("Green", "Xeleven"):
        shell(f"win('{n}').raise()"); pointer(mx + 600, my + 300, 3); spin(0.7)
        p = tool.shot(n)
        inside = p and p.share("ffff00") or 0
        popups = shell("global.get_window_actors().map(a => a.meta_window).filter(w => !w.get_title() || w.get_window_type() !== 0)"
                       ".map(w => ({id: w.get_id(), type: w.get_window_type(), parent: w.get_transient_for()?.get_title() ?? null, "
                       "frame: (r => [r.x, r.y, r.width, r.height])(w.get_frame_rect())}))")
        print(f"   {n}: menu covers {inside:.1%} of the window's own stream; separate windows: {popups}")
        for q in popups:
            if q["frame"][2] < 50:
                continue
            try:
                c, ms = window_stream(tool, n, f"menu-{n}", q["id"])
            except GLib.Error as e:
                check(f"{n}: menu as its own stream", False, e.message)
                continue
            p = tool.shot(f"menu-{n}", ask=False) if ms else None
            check(f"{n}: menu as its own stream", bool(p) and p.share("ffff00") > 0.5,
                  f"first frame after {ms} ms, yellow {p.share('ffff00') if p else 0:.0%} of {p.w if p else 0}x{p.h if p else 0}")
            tool.send(f"del menu-{n}")
        m = tool.shot("monitor")
        print(f"   {n}: menu in the monitor's stream: {'yes' if m and m.share('ffff00') > 0.002 else 'no'}")
        shell("ptr.notify_keyval?.(0, 0xff1b, 1)"); pointer(mx + 40, my + mh - 40, 1); spin(0.5)

    print("-- the monitor's own stream paused")
    tool.send("pause monitor"); spin(1)
    check("the monitor stays", shell("Main.layoutManager.monitors.length") == 2)
    look("still captured", ["Red", "Green", "Xeleven"])
    tool.send("resume monitor"); spin(0.6)
    check("the monitor's stream resumes", tool.stats(0.6)["monitor"]["fps"] > 20)
    shell("win('Green').minimize()"); spin(0.6)
    print("   minimised: frames/s", tool.stats(0.6)["Green"]["fps"])
    print(f"{sum(results)} of {len(results)} checks passed")


def gpu_use(pid):
    """(GPU ns, bytes of video memory) of a process, from the driver's per-client counters."""
    seen, ns, mem = set(), 0, 0
    for path in glob.glob(f"/proc/{pid}/fdinfo/*"):
        try:
            info = dict(line.split(":", 1) for line in open(path).read().splitlines() if ":" in line)
        except OSError:
            continue
        client = info.get("drm-client-id")
        if not client or client in seen:
            continue
        seen.add(client)
        ns += sum(int(v.split()[0]) for k, v in info.items() if k.startswith("drm-engine-") and v.strip().endswith("ns"))
        mem += int((info.get("drm-memory-vram") or info.get("drm-total-vram") or "0").split()[0]) * 1024
    return ns, mem


def cpu(pid):
    f = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
    return (int(f[11]) + int(f[12])) / os.sysconf("SC_CLK_TCK")


def cost():
    pid = children[0].pid
    count = int(os.environ.get("COUNT", "2"))
    crops = os.environ.get("DESIGN") == "crops"
    tool = Tool()
    pointer(100, 100)
    for i in range(count):
        window(f"W{i}", COLOURS[i])
    columns, rows = min(count, 2), (count + 1) // 2
    size = (7680, 2160 * rows) if crops else MON
    cast, (mx, my, mw, mh) = monitor(tool, size)
    for i in range(count):
        cx, cy = (i % columns, i // columns) if crops else (0, 0)
        place(f"W{i}", mx + 13 + cx * 1523, my + 13 + cy * 851, 1510, 838)
    casts = []
    if not crops:
        for i in range(count):
            casts.append(window_stream(tool, f"W{i}"))
        if not os.environ.get("MONITOR"):
            tool.send("pause monitor")
    spin(2)
    ns, _ = gpu_use(pid); c = cpu(pid); t = time.monotonic()
    s = tool.stats(6)
    dt = time.monotonic() - t
    ns2, mem = gpu_use(pid); c2 = cpu(pid)
    buffers = sum(v["buffer"][0] * v["buffer"][1] * 4 * v["buffers"] for v in s.values()) / 1e6
    fps = [v["fps"] for k, v in s.items() if v["fps"] > 0]
    one = next((v for k, v in s.items() if k != "monitor"), s["monitor"])
    print(f"{'one monitor' if crops else 'per window '} windows={count} fps={fps} GPU {(ns2 - ns) / dt / 1e7:.1f}% "
          f"shell CPU {(c2 - c) / dt * 100:.0f}% stream buffers {buffers:.0f} MB "
          f"({one['buffers']} x {one['buffer'][0]}x{one['buffer'][1]} each) shell VRAM {mem / 1e6:.0f} MB")


start_shell()
{"behaviour": behaviour, "cost": cost}[sys.argv[1]]()
