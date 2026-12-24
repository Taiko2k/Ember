#!/usr/bin/env python3
"""Files dragged between windows and VR, without a headset, in a private headless GNOME and a private
headless KWin, at the same time. Two minutes.

`gnome` and `kde` test the drag window (crates/halcyon-dnd) with the bridge, `gnome-vr` and `kde-vr` the
objects in halcyon-host, with its fake controller, `gnome-gizmo` and `kde-gizmo` the gizmos.

Usage: tools/drag-test.py [--keep] [gnome|kde|gnome-vr|kde-vr|gnome-gizmo|kde-gizmo]...    (build with tools/build-host.sh first)

Inputs, buttons and results of gizmos are only tested with a host that has a gizmo for tests:
    CARGO_TARGET_DIR=target/gizmo tools/build-host.sh --features test-gizmo
    CARGO_TARGET_DIR=target/gizmo tools/drag-test.py gnome-gizmo kde-gizmo
"""
import atexit
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor

sys.dont_write_bytecode = True
import test_leftovers  # noqa: E402

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, os.environ.get("CARGO_TARGET_DIR", "target/host"), "release")
UUID = "halcyon@halcyon.local"
KEEP = "--keep" in sys.argv
ALL = ("gnome", "kde", "gnome-vr", "kde-vr", "gnome-gizmo", "kde-gizmo")
PARTS = [a for a in sys.argv[1:] if a in ALL]


def outside(part):
    tmp = tempfile.mkdtemp(prefix="halcyon-test-")
    env = {k: v for k, v in os.environ.items() if k not in ("DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY")}
    for name in ("CONFIG_HOME", "DATA_HOME", "CACHE_HOME", "STATE_HOME", "RUNTIME_DIR"):
        env["XDG_" + name] = os.path.join(tmp, name.lower())
        os.makedirs(env["XDG_" + name], mode=0o700)
    os.symlink(os.path.join(os.environ["XDG_RUNTIME_DIR"], "pipewire-0"), env["XDG_RUNTIME_DIR"] + "/pipewire-0")
    os.makedirs(env["XDG_CONFIG_HOME"] + "/halcyon")
    open(env["XDG_CONFIG_HOME"] + "/halcyon/trust-all-callers-in-headless-test-shell", "w").close()
    if part.startswith("gnome"):
        os.makedirs(env["XDG_DATA_HOME"] + "/gnome-shell/extensions")
        os.symlink(f"{ROOT}/gnome-extension/{UUID}", f"{env['XDG_DATA_HOME']}/gnome-shell/extensions/{UUID}")
        env.update(GSETTINGS_BACKEND="keyfile")
    else:
        env.update(HALCYON_KDE_NO_REFRESH="1", CARGO_TARGET_DIR=os.path.dirname(BIN), XDG_CURRENT_DESKTOP="KDE")
        subprocess.run([ROOT + "/tools/install-kde.sh"], env=env, check=True, stdout=subprocess.DEVNULL)
        with open(env["XDG_DATA_HOME"] + "/applications/org.halcyon.probe.desktop", "w") as f:  # the desk's mouse
            f.write(f"[Desktop Entry]\nType=Application\nName=Probe\nExec={BIN}/examples/wl-probe\nX-KDE-Wayland-Interfaces="
                    "zkde_screencast_unstable_v1,org_kde_kwin_fake_input,kde_output_management_v2,kde_output_device_registry_v2\n")
    env.update(GTK_A11Y="none", GDK_DEBUG="no-portals", TEST_TMP=tmp, WAYLAND_DISPLAY="halcyon-test", GDK_BACKEND="wayland",
               RUST_LOG=env.get("RUST_LOG", "info"))
    try:
        return subprocess.run(["timeout", "-k", "3", "140", "dbus-run-session", "--", sys.executable, os.path.abspath(__file__), part],
                              env=env, stderr=open(tmp + "/err", "w"), stdout=open(tmp + "/out", "w")).returncode
    finally:
        test_leftovers.end(tmp)
        print(f"== {part}\n" + open(tmp + "/out").read() + (f"logs: {tmp}" if KEEP else ""), flush=True)
        if not KEEP:
            shutil.rmtree(tmp, ignore_errors=True)


if "TEST_TMP" not in os.environ:
    for package, helper in (("halcyon-dnd", "dnd-probe"), ("halcyon-kde", "wl-probe")):
        subprocess.run(["cargo", "build", "-q", "--release", "-p", package, "--example", helper], cwd=ROOT, check=True,
                       env={**os.environ, "CARGO_TARGET_DIR": os.path.dirname(BIN)})
    with ThreadPoolExecutor() as pool:
        sys.exit(max(pool.map(outside, PARTS or ALL)))

TMP, PART = os.environ["TEST_TMP"], PARTS[0].split("-")[0]
children, results = [], []


def spawn(name, args, **kw):
    p = subprocess.Popen(args, stdout=open(f"{TMP}/{name}.log", "w"), stderr=subprocess.STDOUT, text=True, **kw)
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


def wait(what, seconds, ready):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        r = ready()
        if r:
            return r
        time.sleep(0.03)
    print("TIMEOUT waiting for", what, flush=True)
    return None


def check(name, ok, detail=""):
    results.append(bool(ok))
    print("PASS" if ok else "FAIL", name, "|", detail, flush=True)


def lines(name):
    return open(f"{TMP}/{name}.log").read().splitlines()


def tell(*words):
    """One command to the probe; its answer, or None."""
    n = len(lines("probe"))
    probe.stdin.write("\t".join(map(str, words)) + "\n")
    probe.stdin.flush()
    new = wait(words, 8, lambda: (got := lines("probe")[n:]) and any(g.startswith(("OK " + words[0], "ERROR " + words[0])) for g in got) and got)
    for g in new or []:
        if g.startswith("ERROR"):
            print("  ", g, flush=True)
    return next((json.loads(g.split(" ", 1)[1]) for g in new or [] if g.startswith(("LAYOUT ", "ITEMS ", "UNDER "))), None)


def since(name, n, start):
    return [g for g in lines(name)[n:] if g.startswith(start)]


def at(title, fx, fy):
    """A point of a window, as VR knows positions."""
    t = next(t for t in tell("layout")["tiles"] if t["title"] == title)
    return t["x"] + fx * t["width"], t["y"] + fy * t["height"]


def move(*points):
    for p in points:
        tell("motion", *p)
        time.sleep(0.04)


def glide(a, b, n=6):
    move(*[(a[0] + (b[0] - a[0]) * i / n, a[1] + (b[1] - a[1]) * i / n) for i in range(n + 1)])


def shell(js):
    subprocess.run(["gdbus", "call", "--session", "-d", "org.gnome.Shell", "-o", "/org/gnome/Shell", "-m", "org.gnome.Shell.Eval", js],
                   stdout=subprocess.DEVNULL)


def desktop():
    if PART == "gnome":
        subprocess.run(["gsettings", "set", "org.gnome.shell", "enabled-extensions", f"['{UUID}']"])
        subprocess.run(["gsettings", "set", "org.gnome.shell", "welcome-dialog-last-shown-version", "99"])
        # The pointer starts in it, and the overview takes no input from VR.
        subprocess.run(["gsettings", "set", "org.gnome.desktop.interface", "enable-hot-corners", "false"])
        spawn("desktop", ["gnome-shell", "--headless", "--unsafe-mode", "--wayland-display", "halcyon-test", "--virtual-monitor", "1920x1080"])
    else:
        spawn("desktop", ["kwin_wayland", "--virtual", "--width", "1920", "--height", "1080", "--xwayland", "--socket", "halcyon-test",
                          "--no-lockscreen", "--no-global-shortcuts"])
    wait("the desktop", 15, lambda: os.path.exists(os.environ["XDG_RUNTIME_DIR"] + "/halcyon-test"))
    subprocess.run(["dbus-update-activation-environment", "WAYLAND_DISPLAY", "XDG_CURRENT_DESKTOP", "RUST_LOG"])
    time.sleep(2)


def main():
    global probe
    files = {t: f"{TMP}/{t} file ü.txt" for t in ("A", "B")}
    for f in files.values():
        open(f, "w").write("x")
    desktop()
    for title, f in files.items():
        spawn(title, [sys.executable, ROOT + "/tools/drag_window.py", title, f])
    probe = spawn("probe", [BIN + "/examples/dnd-probe"], stdin=subprocess.PIPE)
    wait("the probe", 5, lambda: "ready" in lines("probe"))
    wait("the bridge", 10, lambda: isinstance(tell("items"), list))
    ids = wait("both windows", 8, lambda: (f := {i["title"]: i["id"] for i in tell("items") if i["title"] in files}) and len(f) == 2 and f)
    if PART == "gnome":  # a new session starts there, and it takes the clicks
        shell("Main.overview.hide()")
    tell("open")
    if PART == "gnome":  # its virtual monitor appears once somebody watches it
        node = tell("layout")["node_id"]

        def serial():
            objects = json.loads(subprocess.run(["pw-dump", str(node)], capture_output=True, text=True).stdout or "[]")
            return next((o["info"]["props"]["object.serial"] for o in objects if o["id"] == node), None)
        spawn("watch", ["gst-launch-1.0", "-q", "pipewiresrc", f"target-object={wait('the stream', 5, serial)}", "!",
                        "video/x-raw,width=1920,height=1200,max-framerate=60/1", "!", "fakesink"])
    wait("the dashboard", 6, lambda: tell("layout")["ready"])
    tell("activate", ids["A"])
    tell("activate", ids["B"])
    tell("lock", ids["B"])
    tell("activate", ids["A"])
    wait("both in VR", 6, lambda: len((now := tell("layout"))["tiles"]) == 2 and not now["blocked"])
    focus = tell("layout")["focused_id"]
    tell("show")
    time.sleep(0.8)
    now = tell("layout")
    check("the drag window leaves the focus alone", focus and now["focused_id"] == focus, f"{focus} then {now['focused_id']}")
    check("the drag window is no app, tile or panel", len(now["tiles"]) == 2 and not now["popups"]
          and not [i for i in tell("items") if i["title"] == "Halcyon"], str(now["popups"]))

    def begin():
        n = {k: len(lines(k)) for k in ("A", "B", "probe")}
        a, b = at("A", 0.2, 0.4), at("A", 0.3, 0.6)
        move(a)
        tell("button", "true")
        glide(a, b)
        return n

    def click_arrives():
        n = len(lines("A"))
        move(at("A", 0.2, 0.4))
        tell("button", "true")
        tell("button", "false")
        time.sleep(0.2)
        return since("A", n, "PRESS")
    # A window that has just been shown doesn't always take a press yet.
    wait("a click to reach A", 5, click_arrives)
    time.sleep(0.5)  # no double click with the next press

    print("-- out of a window and into VR")
    n = begin()
    t = time.monotonic()
    check("the drag window comes up", tell("under", "true") is True)
    got = wait("the files", 2, lambda: since("probe", n["probe"], "EVENT Offered"))
    check("it learns the files while the button is held", got and files["A"] in got[0], f"{got} after {(time.monotonic() - t) * 1000:.0f} ms")
    tell("button", "false")
    got = wait("the drop", 2, lambda: since("probe", n["probe"], "EVENT Dropped"))
    check("releasing hands them over", got and files["A"] in got[0], str(got))
    got = wait("the end of the drag", 2, lambda: since("A", n["A"], "DRAG end"))
    check("the app sees a finished copy, not a move", got == ["DRAG end copy"], str(got))

    print("-- out, and on into another window")
    n = begin()
    tell("under", "true")
    wait("the files", 2, lambda: since("probe", n["probe"], "EVENT Offered"))
    glide(at("B", 0.4, 0.4), at("B", 0.7, 0.6))
    check("the drag leaves VR again", wait("leave", 2, lambda: since("probe", n["probe"], "EVENT Left")))
    tell("button", "false")
    got = wait("the drop in B", 2, lambda: since("B", n["B"], "DROP"))
    check("the other window gets the file", got and files["A"] in got[0], str(got))
    check("and VR does not", not since("probe", n["probe"], "EVENT Dropped"))

    print("-- from VR into a window")
    for title in ("B", "A"):
        n = {k: len(lines(k)) for k in ("A", "B", "probe")}
        move(at("A", 0.5, 0.5))
        tell("under", "true")
        tell("arm", files["B"])
        tell("button", "true")
        check("a press starts the drag", wait("the start", 2, lambda: since("probe", n["probe"], "EVENT Started")))
        glide(at(title, 0.4, 0.4), at(title, 0.75, 0.5))
        want = at(title, 0.75, 0.5)
        tell("button", "false")
        got = wait(f"the drop in {title}", 2, lambda: since(title, n[title], "DROP"))
        check(f"{title} gets the file", got and files["B"] in got[0], f"{got}, aimed at {want}")
        got = wait("the end", 2, lambda: since("probe", n["probe"], "EVENT Ended"))
        check("and VR knows", got and "dropped: true" in got[0], str(got))

    print("-- from VR into nothing")
    n = {k: len(lines(k)) for k in ("A", "B", "probe")}
    tell("under", "true")
    tell("arm", files["B"])
    tell("button", "true")
    wait("the start", 2, lambda: since("probe", n["probe"], "EVENT Started"))
    glide(at("B", 0.4, 0.4), at("B", 0.6, 0.6))
    tell("under", "true")
    time.sleep(0.2)
    tell("button", "false")
    got = wait("the end", 2, lambda: since("probe", n["probe"], "EVENT Ended"))
    check("the drag ends without a drop", got and "dropped: false" in got[0] and not since("B", n["B"], "DROP"), str(got))

    print("-- a drag that is none")
    n = {k: len(lines(k)) for k in ("A", "B", "probe")}
    a = at("A", 0.55, 0.2)
    move(a)
    tell("button", "true")
    glide(a, at("A", 0.8, 0.3))
    time.sleep(0.1)
    before = since("A", n["A"], "SELECTED")[-1:]
    tell("under", "true")
    time.sleep(0.4)
    check("selecting text goes on under the drag window", before and since("A", n["A"], "SELECTED")[-1:] == before,
          f"{before} then {since('A', n['A'], 'SELECTED')[-1:]}")
    check("which hears nothing of it", not since("probe", n["probe"], "EVENT"), str(since("probe", n["probe"], "EVENT")))
    glide(at("A", 0.8, 0.3), at("A", 0.9, 0.5))
    tell("button", "false")
    time.sleep(0.2)
    check("and grows when the laser is back", since("A", n["A"], "SELECTED")[-1:] != before, str(since("A", n["A"], "SELECTED")[-1:]))
    tell("hide")


# ---- the objects, in the host


def ctl(*args):
    return subprocess.run([BIN + "/halcyonctl", *args], capture_output=True, text=True).stdout.strip()


def host_windows():
    return [w for w in json.loads(ctl("context") or "{}").get("windows", []) if not w.get("popup_of")]


def aim(where, fx=0.5, fy=0.5):
    """A window (by title) at a fraction of its size, or any target of `halcyonctl aim`."""
    now = host_windows() if where in "ABC" else []
    for i, w in enumerate(now):
        if w["title"] == where:
            x, y, width, height = w["source"]
            where = f"win:{i},{x + fx * width},{y + fy * height}"
            break
    ctl("aim", where)
    time.sleep(0.06)


def press(*buttons):
    for b in buttons:
        ctl("click", b)
        time.sleep(0.12)


def said(n, *what):
    return wait(what, 4, lambda: next((g for g in lines("host")[n:] if "[files]" in g and all(w in g for w in what)), None))


def capture(name):
    ctl("capture", f"{TMP}/{name}")


# Of Halcyon's keyboard, px.
KEYBOARD_EDGE, KEY = 34, 58

# Stands in for the file manager.
FILE_MANAGER = """
from gi.repository import Gio, GLib
xml = '<node><interface name="org.freedesktop.FileManager1"><method name="ShowItems"><arg type="as" direction="in"/><arg type="s" direction="in"/></method><method name="ShowFolders"><arg type="as" direction="in"/><arg type="s" direction="in"/></method></interface></node>'
def call(_c, _s, _p, _i, method, args, invocation):
    print(method, *args.unpack()[0], flush=True)
    invocation.return_value(None)
def up(bus, _name):
    bus.register_object("/org/freedesktop/FileManager1", Gio.DBusNodeInfo.new_for_xml(xml).interfaces[0], call, None, None)
Gio.bus_own_name(Gio.BusType.SESSION, "org.freedesktop.FileManager1", 0, up, None, None)
GLib.MainLoop().run()
"""


SKY = "at:0.5,4,-1"


def setup(moved_to=None):
    """Three windows that take files, in VR. Their files, and the folder with these."""
    import gi
    gi.require_version("GdkPixbuf", "2.0")
    from gi.repository import GdkPixbuf
    picture = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, False, 8, 1600, 1000)
    for i in range(8):
        picture.new_subpixbuf(i * 200, 0, 200, 1000).fill((0x20 * i + 0x1F) << 24 | (0xE0 - 0x18 * i) << 16 | 0x90FF)
    folder = f"{TMP}/Folder"
    os.makedirs(folder + "/Inside")
    picture.savev(f"{folder}/picture.png", "png", [], [])
    picture.scale_simple(400, 900, 2).savev(f"{folder}/a tall picture.png", "png", [], [])
    picture.scale_simple(900, 900, 2).savev(f"{folder}/b square.png", "png", [], [])
    # A big one, with pictures here and there.
    for i in range(3000):
        name = f"{folder}/Inside/{i:04}"
        os.link(f"{folder}/picture.png", name + ".png") if i % 3 == 0 else open(name + ".txt", "w").close()
    # What opens a picture: an app that writes down which.
    apps = os.environ["XDG_DATA_HOME"] + "/applications"
    os.makedirs(apps, exist_ok=True)
    open(TMP + "/opener", "w").write(f'#!/bin/sh\necho "$@" >> {TMP}/opened\n')
    os.chmod(TMP + "/opener", 0o755)
    open(apps + "/org.halcyon.opener.desktop", "w").write(f"[Desktop Entry]\nType=Application\nName=Opener\nExec={TMP}/opener %F\nMimeType=image/png;\n")
    open(os.environ["XDG_CONFIG_HOME"] + "/mimeapps.list", "w").write("[Default Applications]\nimage/png=org.halcyon.opener.desktop\n")
    for name in ["notes.txt", "song.flac", "main.rs", "film.mp4", "all.zip"] + [f"page {i:02}.txt" for i in range(30)]:
        open(f"{folder}/{name}", "w").write("x")
    files = {"A": f"{folder}/picture.png", "B": f"{folder}/notes.txt", "C": folder}
    desktop()
    for title, f in files.items():
        spawn(title, [sys.executable, ROOT + "/tools/drag_window.py", title, f],
              env={**os.environ, **({"MOVE_TO": moved_to} if moved_to else {})})
    spawn("host", [BIN + "/halcyon-host", "--headless-bridge", "--fake-aim", "--fake-voice", "--no-agent", "--size", "1920x1200"], cwd=ROOT,
          # The trash of this session is on the drive of its files, as GLib only trusts that of the home folder.
          env={**os.environ, "HOME": TMP})
    spawn("files", [sys.executable, "-c", FILE_MANAGER])
    if PART == "gnome":
        time.sleep(0.5)
        shell("Main.overview.hide()")
    wait("the dashboard", 20, lambda: any("dashboard monitor logical" in g for g in lines("host")))
    time.sleep(0.5)
    show = """(e => { for (const t of ['A', 'B', 'C']) { const w = global.get_window_actors().map(a => a.meta_window).find(w => w.get_title() === t);
              e._showWindow(w, true, 0, t !== 'A'); } })(Main.extensionManager.lookup('halcyon@halcyon.local').stateObj)"""
    if PART == "gnome":
        shell(show)
    else:
        call = ["gdbus", "call", "--session", "-d", "org.halcyon.Bridge", "-o", "/org/halcyon/Bridge", "-m"]
        items = subprocess.run([*call, "org.halcyon.Bridge1.ListItems"], capture_output=True, text=True).stdout
        items = json.loads(items[items.index("["):items.rindex("]") + 1].replace("\\'", "'").replace("\\\\", "\\"))
        ids = {i["title"]: i["id"] for i in items if i["title"] in files}
        for t in "ABC":
            subprocess.run([*call, "org.halcyon.Bridge1.ActivateItem", ids[t]], stdout=subprocess.DEVNULL)
            subprocess.run([*call, "org.halcyon.Bridge1.LockWindow", ids[t], "--", "-1"], stdout=subprocess.DEVNULL)
    if not wait("the windows in VR", 6, lambda: len(host_windows()) == 3):
        check("the windows are in VR", False, str(host_windows()))
        sys.exit(1)
    # A debug build takes half a minute to compile it.
    wait("the dashboard module", 90, lambda: any("dashboard: loaded" in g for g in lines("host")))
    time.sleep(1.2)
    return folder, files


def take(title):
    """Drags the file of a window into the air and lets go."""
    n = len(lines("host"))
    aim(title, 0.2, 0.4)
    press("down")
    aim(title, 0.35, 0.6)
    time.sleep(0.15)
    aim(SKY)
    time.sleep(0.4)
    if title == "A":
        capture("1-transient")
    press("up")
    return said(n, "materialized") and said(n, "is a ")


def dictate(phrase, meanwhile=lambda: None):
    ctl("voice", "phrase", phrase)
    ctl("voice", "dictate-start")
    time.sleep(0.7)
    meanwhile()
    ctl("voice", "dictate-stop")


def private():
    check("nothing personal is logged", not [g for g in lines("host") if "[files]" in g and TMP in g or "Ridge" in g or "age 00" in g or "fox" in g])


def host_main():
    folder, files = setup()

    print("-- out of a window")
    got = take("A")
    check("let go in the air it is an object", got and "Image" in got, str(got))
    check("the app sees a finished copy", wait("the end", 2, lambda: "DRAG end copy" in lines("A")))
    time.sleep(0.6)

    print("-- into another window")
    n = len(lines("host"))
    b = len(lines("B"))
    aim("A", 0.2, 0.4)
    press("down")
    aim("A", 0.35, 0.6)
    time.sleep(0.15)
    aim(SKY)
    time.sleep(0.3)
    aim("B", 0.4, 0.5)
    time.sleep(0.2)
    aim("B", 0.45, 0.5)
    press("up")
    got = wait("the drop in B", 3, lambda: since("B", b, "DROP"))
    check("an ordinary drop between two windows", got and files["A"] in got[0], str(got))
    time.sleep(0.4)
    check("which leaves no object", not [g for g in lines("host")[n:] if "materialized" in g])

    print("-- into the hand with a flick, and back")
    n, a, b = len(lines("host")), len(lines("A")), len(lines("B"))
    aim("A", 0.2, 0.4)
    press("down")
    aim("A", 0.35, 0.6)
    time.sleep(0.6)
    aim("A", 0.4, 0.6)
    press("stick:0,-1")
    check("a flick back takes it out of the app's window", said(n, "comes into the hand"))
    check("whose drag is over", wait("the end", 2, lambda: since("A", a, "DRAG end copy")))
    aim("B", 0.4, 0.5)
    time.sleep(0.3)
    m = len(lines("host"))
    press("stick:0,1")
    check("a flick forward sends it to a window", said(m, "goes from the hand"))
    time.sleep(0.4)
    aim("B", 0.45, 0.5)
    time.sleep(0.2)
    press("stick:0,-1")
    check("back in the hand", said(m, "comes into the hand") and said(m, "not dropped"))
    time.sleep(0.4)
    check("no window got it", not since("A", a, "DROP") and not since("B", b, "DROP"))
    m = len(lines("host"))
    press("stick:0,1")
    time.sleep(0.5)
    aim("B", 0.5, 0.5)
    time.sleep(0.2)
    press("up")
    got = wait("the drop in B", 3, lambda: since("B", b, "DROP"))
    check("letting go of the trigger drops it there", got and files["A"] in got[0] and said(m, "copied"), str(got))
    time.sleep(0.6)

    print("-- hold, push and put down")
    aim("at:0,0.1,-1")
    capture("2-resting")
    n = len(lines("host"))
    aim("file:0")
    press("grip")
    check("grip takes it", said(n, "gripped"))
    press("a")
    check("A shows the full picture", said(n, "expanded"))
    aim(SKY)
    press("stick:0,1")
    aim("at:0,0.1,-1")
    time.sleep(0.6)
    capture("2-expanded")
    m = len(lines("host"))
    press("down", "up")
    check("the trigger closes it again", said(m, "compact"))
    time.sleep(0.4)
    capture("3-compact")
    press("ungrip")
    check("and it is put down", said(n, "placed"))

    print("-- from the node into a window")
    n, b = len(lines("host")), len(lines("B"))
    aim("node:0")
    # As when the desk's mouse has been moved: the pointer is no longer VR's.
    time.sleep(0.3)
    if PART == "gnome":
        shell("Main.extensionManager.lookup('halcyon@halcyon.local').stateObj._returnPointer()")
    else:
        mouse = spawn("mouse", [BIN + "/examples/wl-probe"], stdin=subprocess.PIPE)
        time.sleep(0.3)
        mouse.stdin.write("move 300 300\n")
        mouse.stdin.flush()
    time.sleep(0.3)
    press("down")
    check("the node starts a drag", said(n, "dragging from"))
    aim("B", 0.4, 0.5)
    time.sleep(0.25)
    capture("4-wire")
    aim("B", 0.45, 0.5)
    press("up")
    got = wait("the drop in B", 3, lambda: since("B", b, "DROP"))
    check("the window gets the file", got and files["A"] in got[0], str(got))
    check("and the host knows", said(n, "copied"))
    aim("node:0")
    n = len(lines("host"))
    press("down")
    aim(SKY)
    time.sleep(0.2)
    press("up")
    check("in the air nothing is dropped, and the object stays", said(n, "not dropped"))

    print("-- a wire that doesn't fit")
    # A text in front of the window.
    take("B")
    time.sleep(0.8)
    aim("file:1")
    press("grip")
    # Aimed at the window, a flick would send it in there.
    aim(SKY)
    press("stick:0,1")
    aim("B", 0.08, 0.4)
    time.sleep(0.5)
    press("ungrip")
    b = len(lines("B"))
    for node, onto, name in (("node:0", "file:1", "object"), ("move:0", "node:1", "node"), ("move:0", "file:1", "object")):
        n = len(lines("host"))
        aim(node)
        press("down")
        said(n, "dragging from")
        aim("B", 0.6, 0.6)
        time.sleep(0.25)
        aim(onto)
        time.sleep(0.25)
        capture(f"4-refused-{node[:4]}-{name}")
        press("up")
        check(f"an {name} catches the {node[:4]} wire" if name == "object" else f"a {name} catches the {node[:4]} wire",
              said(n, "doesn't take the wire") and said(n, "not dropped"))
    time.sleep(1.7)  # the window moves files after 1.5 s
    check("and the window behind it gets nothing", not since("B", b, ("DROP", "MOVE")) and os.path.exists(files["A"]), str(lines("B")[b:]))
    n = len(lines("host"))
    aim("file:0")
    press("grip", "stick:0,-1,60")
    said(n, "dragging from")
    aim("B", 0.6, 0.6)
    press("stick:1,0")
    said(n, "to move")
    aim("file:1")
    time.sleep(0.25)
    press("down", "up")
    check("nor with one hand", said(n, "doesn't take the wire") and said(n, "not dropped") and not since("B", b, ("DROP", "MOVE")))
    # Not in front of it.
    aim("A", 0.75, 0.6)
    time.sleep(0.4)
    press("ungrip")
    m = len(lines("host"))
    aim("file:1")
    press("grip", "stick:1,0", "stick:0,-1", "stick:0,-1", "stick:0,-1", "a", "ungrip")
    said(m, "put away")
    time.sleep(0.5)

    print("-- from the other node, to move it")
    n, b = len(lines("host")), len(lines("B"))
    aim("move:0")
    press("down")
    check("the red node starts a move", said(n, "to move"))
    aim("B", 0.4, 0.5)
    time.sleep(0.25)
    capture("4-move")
    aim("B", 0.45, 0.5)
    press("up")
    got = wait("the move in B", 3, lambda: since("B", b, "MOVE"))
    check("the window is asked to move the file, not to copy it", got and files["A"] in got[0], str(got))
    time.sleep(0.8)
    check("nothing changes until it is done", os.path.exists(files["A"]) and not [g for g in lines("host")[n:] if "followed" in g])
    check("then the object follows the file", said(n, "followed"))
    b = len(lines("B"))
    aim("node:0")
    press("down")
    aim("B", 0.4, 0.5)
    time.sleep(0.25)
    aim("B", 0.45, 0.5)
    press("up")
    got = wait("the drop in B", 3, lambda: since("B", b, "DROP"))
    check("and hands out its new path", got and "/Moved/picture.png" in got[0], str(got))

    print("-- with one hand")
    def drop_in_b(what, path):
        b = len(lines("B"))
        aim("B", 0.4, 0.5)
        time.sleep(0.25)
        aim("B", 0.45, 0.5)
        press("down", "up")
        got = wait(what, 3, lambda: since("B", b, what))
        return got and path in got[0], str(got)
    n = len(lines("host"))
    aim("file:0")
    press("grip", "stick:0,-1,60")
    check("holding the stick back starts a copy", (got := said(n, "dragging from")) and "to move" not in got, str(got))
    aim("B", 0.4, 0.4)
    time.sleep(0.3)
    capture("5-one-hand")
    check("a click of the trigger drops it", *drop_in_b("DROP", "/Moved/picture.png"))
    check("and does nothing else", said(n, "copied") and not [g for g in lines("host")[n:] if "expanded" in g])
    n = len(lines("host"))
    press("stick:0,-1,60")
    said(n, "dragging from")
    aim("B", 0.4, 0.4)
    press("stick:1,0")
    check("right makes it a move", said(n, "to move"))
    press("ungrip")
    said(n, "placed")
    time.sleep(0.2)
    check("which goes on when the object is let go", *drop_in_b("MOVE", "/Moved/picture.png"))
    check("and the object follows the file", said(n, "followed"))
    n, b = len(lines("host")), len(lines("B"))
    aim("file:0")
    press("grip", "stick:0,-1,60")
    said(n, "dragging from")
    aim("B", 0.4, 0.4)
    time.sleep(0.3)
    press("stick:0,1")
    check("forward cancels", said(n, "cancelled") and said(n, "not dropped") and lines("B")[b:] == [], str(lines("B")[b:]))
    press("ungrip")
    time.sleep(0.3)

    time.sleep(1.1)  # one more line of numbers
    log = lines("host")
    first = next(i for i, g in enumerate(log) if "materialized" in g)
    count = lambda part: [int(g.split(" layers ")[1].split()[0]) for g in part if "] 1s: " in g]
    before, after = count(log[:first]), count(log[first:])
    check("objects are no layers of the runtime's", before and after and after[-1] <= before[-1], f"{before} {after}")

    print("-- its menu")
    n = len(lines("host"))
    aim("file:0")
    press("grip")
    aim("at:0,0.1,-1")
    time.sleep(0.3)
    capture("6-in-hand")
    press("stick:1,0")
    check("right opens it", said(n, "menu", "opened"))
    press("stick:0,-1")
    time.sleep(0.2)
    capture("6-menu")
    press("down", "up")
    got = wait("the file manager", 4, lambda: since("files", 0, "ShowItems"))
    here = f"{folder}/Moved/Moved/picture.png"
    check("Show in Files asks the file manager for the file", got and got[0].endswith("/Moved/Moved/picture.png"), str(got))
    press("stick:1,0", "a")
    got = wait("the app", 4, lambda: os.path.exists(TMP + "/opened") and open(TMP + "/opened").read())
    check("Open starts the default app with it", got and got.strip() == here, str(got))
    m = len(lines("host"))
    press("stick:1,0", "stick:0,-1,75", "stick:1,0")
    time.sleep(0.2)
    said(m, "menu", "opened")
    time.sleep(1)
    capture("7-confirm")
    press("a", "stick:-1,0")
    check("Cancel is what is selected first", said(m, "menu", "closed") and os.path.exists(here) and not [g for g in lines("host")[m:] if "Trash" in g or "dragging" in g])
    press("ungrip")
    said(m, "placed")
    m = len(lines("host"))
    aim("dots:0")
    press("down", "up")
    check("the button with the dots opens it too", said(m, "menu", "opened"))
    aim("menu:0,5")
    press("down", "up")
    aim("answer:0,1")
    capture("7-confirm-laser")
    press("down", "up")
    check("Confirm moves the file to the trash", said(m, "Trash", "done") and not os.path.exists(here)
          and os.path.exists(os.environ["XDG_DATA_HOME"] + "/Trash/files/picture.png"))
    time.sleep(0.6)
    aim("file:0")
    m = len(lines("host"))
    press("grip", "ungrip")
    check("and the object is gone", not [g for g in lines("host")[m:] if "gripped" in g])

    print("-- what can't go to the trash")
    take("B")
    time.sleep(1)
    os.rename(files["B"], TMP + "/away.txt")
    m = len(lines("host"))
    aim("dots:0")
    press("down", "up")
    aim("menu:0,4")
    press("down", "up")
    aim("answer:0,1")
    press("down", "up")
    check("it is told", said(m, "Trash", "failed"))
    aim("at:0,0.1,-1")
    time.sleep(0.3)
    capture("8-note")
    os.rename(TMP + "/away.txt", files["B"])

    print("-- a new name")
    # What any window gets to hear of a keyboard or of dictation.
    typed = lambda: [g for t in "ABC" for g in lines(t) if g.startswith(("KEY", "TYPED"))]

    def rename():
        m = len(lines("host"))
        aim("dots:0")
        press("down", "up")
        aim("menu:0,2")
        press("down", "up")
        said(m, "menu", "opened")
        time.sleep(0.3)

    def key(column, row):
        """On Halcyon's keyboard: the middle of a key, in units from the left."""
        aim(f"panel:3,{KEYBOARD_EDGE + column * KEY},{KEYBOARD_EDGE + (row + 0.5) * KEY}")
        time.sleep(0.1)
        press("down", "up")

    aim("B", 0.5, 0.97)
    press("down", "up")
    dictate("for the window")
    check("dictation goes into the window", wait("the text", 4, lambda: "TYPED for the window" in typed()), str(typed()))
    n, before = len(lines("host")), typed()
    rename()
    aim("B", 0.5, 0.97)
    dictate("Ridge at dusk.")
    got = wait("the name", 4, lambda: next((g for g in lines("host")[n:] if "for a menu input" in g and "->" in g), None))
    check("with the box open it goes there, though the laser is on the window", got and "In the text box" in got, str(got))
    aim("at:0,0.1,-1")
    time.sleep(0.3)
    capture("8-rename")
    key(1.75 + 1.5, 2)  # an S
    time.sleep(0.3)
    capture("8-rename-typed")
    check("nothing is renamed yet", os.path.exists(files["B"]))
    key(1.75 + 11 + 0.8, 2)  # Enter
    check("Enter on Halcyon's keyboard confirms it", said(n, "Rename", "done") and os.path.exists(f"{folder}/Ridge at dusks.txt")
          and not os.path.exists(files["B"]), str(sorted(os.listdir(folder))[:4]))
    check("no window heard of any of it", typed() == before, str(typed()))
    key(1.75 + 1.5, 2)
    check("then the keyboard is the window's again", wait("the key", 3, lambda: typed() != before), str(typed()))
    m, before = len(lines("host")), typed()
    rename()
    dictate("page 00")
    time.sleep(0.8)
    aim("answer:0,1")
    press("down", "up")
    check("a name that is taken is refused", said(m, "Rename", "failed") and open(f"{folder}/page 00.txt").read() == "x"
          and os.path.exists(f"{folder}/Ridge at dusks.txt"))
    aim("at:0,0.1,-1")
    time.sleep(0.3)
    capture("8-rename-taken")

    def cancel():
        aim("answer:0,0")
        press("down", "up")
        aim("B", 0.5, 0.97)
    dictate("for nobody", cancel)
    time.sleep(1)
    check("what is said for a box that closes is for nobody", typed() == before and os.path.exists(f"{folder}/Ridge at dusks.txt"), str(typed()))
    aim("dots:0")
    press("down", "up")

    print("-- a folder")
    # Out of the way: thrown, once it is in the hand again.
    n = len(lines("host"))
    aim("file:0")
    press("grip", "stick:0,-1", "stick:0,-1", "stick:0,-1")
    time.sleep(0.4)
    ctl("aim", "at:-3,0,1")
    ctl("click", "ungrip")
    check("a quick move throws it", said(n, "thrown"))
    got = take("C")
    check("the folder is an object", got and (got := said(n, "is a Folder")), str(got))
    time.sleep(1)
    n = len(lines("host"))
    aim("file:0")
    press("grip")
    aim(SKY)
    press("stick:0,1")
    aim("at:0,0.1,-1")
    press("a")
    time.sleep(0.8)
    press("ungrip")
    capture("9-folder")
    names = sorted((f for f in os.listdir(folder)), key=lambda f: (not os.path.isdir(f"{folder}/{f}"), f.lower()))
    n = len(lines("host"))
    aim("file:0,3")
    press("down")
    aim("at:0.45,0.05,-1")
    time.sleep(0.5)
    capture("10-taken-out")
    press("up")
    m = len(lines("host"))
    check("a drag takes a file out of it, as an object of its own", said(n, "is a ") and sorted(os.listdir(folder)) == sorted(names))
    time.sleep(1.5)  # it may still make room
    aim("file:1")
    press("grip", "stick:1,0", "stick:0,-1", "stick:0,-1", "stick:0,-1", "a", "ungrip")
    check("and can be put away", said(m, "put away") and sorted(os.listdir(folder)) == sorted(names))
    time.sleep(0.5)
    b, n = len(lines("B")), len(lines("host"))
    aim("file:0,7")
    press("stick:0,-1")
    time.sleep(0.5)
    capture("11-scrolled")
    aim("file:0,16")
    press("down")
    aim("B", 0.4, 0.5)
    check("a file comes out of it, also of a row further down", said(n, "is a "))
    time.sleep(0.25)
    capture("12-file-from-folder")
    aim("B", 0.45, 0.5)
    press("up")
    got = wait("the drop in B", 3, lambda: since("B", b, "DROP"))
    check("over a window it is copied there", got and got[0].endswith(f"{folder}/{names[16]}"), f"{got}, want {names[16]}")

    print("-- a big folder")
    m = len(lines("host"))
    aim("file:0,7")
    press("stick:0,1", "stick:0,1", "stick:0,1", "stick:0,1")
    time.sleep(0.4)
    aim("file:0,0")
    press("down")
    aim("at:0.45,0.05,-1")
    time.sleep(0.4)
    press("up")
    check("a folder comes out of it, too", said(m, "is a Folder"))
    time.sleep(1.5)
    aim("file:1")
    press("grip")
    aim("at:0.1,0.1,-1")
    press("a")
    time.sleep(2.2)
    log = len(lines("host"))
    ctl("click", "stick:0,-1,300")
    time.sleep(2.2)
    capture("13-big-scrolling")
    time.sleep(2)
    capture("14-big")
    for g in lines("host")[log:]:
        if "] 1s: " in g:
            print("  ", g.split("] ", 1)[1])
    press("ungrip")
    private()


# The gizmo drawer (panel 32) and its button on the rail (panel 7).
GIZMOS = ["folder", "text", "crop", "video", "gun", "mill", "needy"]
DRAWER = lambda name: f"panel:32,78,{59 + 82 * GIZMOS.index(name)}"
DRAWER_BUTTON = "panel:7,298,395"


def gizmo_main():
    to = TMP + "/To"
    os.makedirs(to)
    folder, files = setup(to)
    inside = lambda *p: sorted(os.listdir(os.path.join(to, *p)))

    def pull(node, onto, fx=0.5, fy=0.5, picture=None):
        """A wire from a node to somewhere. Its log lines start at the number that comes back."""
        n = len(lines("host"))
        aim(node)
        press("down")
        said(n, "dragging from")
        time.sleep(0.3)
        aim(onto, fx, fy)
        time.sleep(0.3)
        if onto in "ABC":
            aim(onto, fx + 0.03, fy)
        if picture:
            time.sleep(0.2)
            capture(picture)
        press("up")
        return n

    def out(name, where, number, far=True):
        """Takes one out of the drawer, which is then that object, and puts it there."""
        n = len(lines("host"))
        aim(DRAWER(name))
        time.sleep(0.15)
        press("down", "up")
        got = said(n, "is there")
        if not got:
            return None
        put(number, where, far)
        return got

    def put(number, where, far=True):
        time.sleep(0.6)
        aim(f"file:{number}")
        press("grip")
        aim(where)
        if far:
            press("stick:0,1")
        time.sleep(0.5)
        press("ungrip")
        aim(SKY)
        time.sleep(0.3)

    print("-- the drawer")
    capture("20-closed")
    aim(DRAWER_BUTTON)
    time.sleep(0.15)
    press("down", "up")
    aim(DRAWER("folder"))
    time.sleep(0.6)
    capture("21-drawer")
    got = out("folder", "at:-0.4,-0.1,-1", 0)
    check("a press takes an empty folder out", got and "halcyon.folder" in got, str(got))
    got = out("text", "at:0.1,-0.1,-1", 1)
    check("and a text", got and "halcyon.text" in got, str(got))
    capture("22-both")

    print("-- an empty folder")
    b = len(lines("B"))
    n = pull("node:0", "B", 0.2, 0.5, "23-folder-wire")
    check("its copy wire finds out the place in the window", said(n, "for object", "is found"))
    check("and writes a folder there", said(n, "is written") and wait("the folder", 3, lambda: inside() == ["New Folder"]), str(inside()))
    check("which is the only thing that is left there", not since("B", b, "DROP") and len(since("B", b, "MOVE")) == 1, str(lines("B")[b:]))

    print("-- a text")
    typed = lambda: [g for t in "ABC" for g in lines(t) if g.startswith(("KEY", "TYPED"))]
    before, n = typed(), len(lines("host"))
    aim("file:1")  # it goes to what the laser is on
    dictate("A red fox at dusk.")
    check("what is said goes into the text", wait("the text", 4, lambda: next((g for g in lines("host")[n:] if "->" in g and "voice" in g), None)))
    time.sleep(0.3)
    capture("24-text")
    b = len(lines("B"))
    pull("node:1", "B", 0.2, 0.5)
    got = wait("the drop in B", 4, lambda: since("B", b, "DROP"))
    path = got[0].split(" ", 3)[3] if got else ""
    check("a window gets it as a file", path.startswith(os.environ["XDG_CACHE_HOME"] + "/halcyon/") and open(path).read() == "A red fox at dusk.", path)
    n = pull("node:1", "file:0")
    check("the folder in memory doesn't take what has no place", said(n, "doesn't take the wire"))
    n = pull("move:1", "B", 0.2, 0.5)
    check("its move wire writes it there, and it is that file", said(n, "is that now") and inside() == ["New Folder", "New Text.txt"]
          and open(to + "/New Text.txt").read() == "A red fox at dusk.", str(inside()))
    check("no window heard a key", typed() == before, str(typed()))
    n = pull("node:1", "file:0")
    check("now the folder remembers it", said(n, "remembers 1 files"))
    n = pull("move:0", "B", 0.2, 0.5)
    check("and is written with it", said(n, "is that now") and inside("New Folder 2") == ["New Text.txt"], str(inside()))
    time.sleep(0.5)
    capture("25-real")
    check("nothing else is left behind", inside() == ["New Folder", "New Folder 2", "New Text.txt"], str(inside()))
    n = pull("move:1", "file:0")
    check("a move wire puts a file into a folder object", said(n, "1 files of object", "moved") and inside("New Folder 2") == ["New Text 2.txt", "New Text.txt"], str(inside("New Folder 2")))

    print("-- a gizmo with inputs")
    # The file first, as the gizmo comes to be before the window. All of it: a node behind the
    # window can't be hit.
    take("A")
    put(2, "at:0.55,0.4,-1")
    got = out("mill", "at:-0.6,0.9,-1", 3, far=False)
    if not got or "test.mill" not in got:
        print("SKIP  this host has no gizmo for tests")
        return private()
    time.sleep(0.6)
    aim("node:2")
    press("down")
    time.sleep(0.4)
    aim("at:0.4,0.3,-1")
    time.sleep(0.3)
    capture("26-lit-and-dimmed")
    aim("in:3,1")
    time.sleep(0.3)
    capture("27-refused")
    n = len(lines("host"))
    press("up")
    check("an input that takes no pictures refuses one", said(n, "doesn't take the wire"))
    n = pull("node:2", "in:3,0")
    check("one that does takes it", said(n, "is connected to input 0"))
    n = len(lines("host"))
    aim("button:3,0")
    press("down", "up")
    check("it can't work without words", said(n, "could not do it"))
    capture("28-missing")
    aim("in:3,1")
    press("down", "up")
    time.sleep(0.3)
    dictate("A red fox")
    time.sleep(0.8)
    capture("29-words")
    n = len(lines("host"))
    aim("button:3,0")
    time.sleep(0.2)
    press("down", "up")
    check("with them it does", said(n, "results came out"))
    capture("30-coming-out")
    time.sleep(1)
    capture("31-result")
    n = pull("out:3", "B", 0.2, 0.5)
    check("its output finds out a folder, too", said(n, "go to a folder") and wait("the result", 4, lambda: "flour.txt" in inside()), str(inside()))
    n = len(lines("host"))
    aim("file:3")
    press("grip", "down", "up")
    check("activated in the hand, its result goes there", said(n, "results came out") and wait("the result", 4, lambda: "flour 2.txt" in inside()), str(inside()))
    press("stick:1,0", "stick:0,-1", "a")
    time.sleep(0.3)
    capture("32-menu")
    check("its menu shows a folder in the file manager", wait("the call", 4, lambda: "ShowFolders" in open(TMP + "/files.log").read()), open(TMP + "/files.log").read())
    press("ungrip")
    out("needy", "at:-0.2,1.0,-1", 5)
    capture("33-needs")
    private()


main() if PARTS[0] == PART else host_main() if PARTS[0].endswith("-vr") else gizmo_main()
print(f"{sum(results)}/{len(results)} passed", flush=True)
sys.exit(0 if results and all(results) else 1)
