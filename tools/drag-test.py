#!/usr/bin/env python3
"""Files dragged between windows and VR, without a headset, in a private headless GNOME and a private
headless KWin, at the same time. Under a minute.

`gnome` and `kde` test the drag window (crates/ember-dnd) with the bridge, `gnome-vr` and `kde-vr` the
objects in ember-host, with its fake controller.

Usage: tools/drag-test.py [--keep] [gnome|kde|gnome-vr|kde-vr]...    (build with tools/build-host.sh first)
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

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, os.environ.get("CARGO_TARGET_DIR", "target/host"), "release")
UUID = "ember@ember.local"
KEEP = "--keep" in sys.argv
ALL = ("gnome", "kde", "gnome-vr", "kde-vr")
PARTS = [a for a in sys.argv[1:] if a in ALL]


def outside(part):
    tmp = tempfile.mkdtemp(prefix="ember-test-")
    env = {k: v for k, v in os.environ.items() if k not in ("DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY")}
    for name in ("CONFIG_HOME", "DATA_HOME", "CACHE_HOME", "STATE_HOME", "RUNTIME_DIR"):
        env["XDG_" + name] = os.path.join(tmp, name.lower())
        os.makedirs(env["XDG_" + name], mode=0o700)
    os.symlink(os.path.join(os.environ["XDG_RUNTIME_DIR"], "pipewire-0"), env["XDG_RUNTIME_DIR"] + "/pipewire-0")
    os.makedirs(env["XDG_CONFIG_HOME"] + "/ember")
    open(env["XDG_CONFIG_HOME"] + "/ember/trust-all-callers-in-headless-test-shell", "w").close()
    if part.startswith("gnome"):
        os.makedirs(env["XDG_DATA_HOME"] + "/gnome-shell/extensions")
        os.symlink(f"{ROOT}/gnome-extension/{UUID}", f"{env['XDG_DATA_HOME']}/gnome-shell/extensions/{UUID}")
        env.update(GSETTINGS_BACKEND="keyfile")
    else:
        env.update(EMBER_KDE_NO_REFRESH="1", CARGO_TARGET_DIR=os.path.dirname(BIN), XDG_CURRENT_DESKTOP="KDE")
        subprocess.run([ROOT + "/tools/install-kde.sh"], env=env, check=True, stdout=subprocess.DEVNULL)
        with open(env["XDG_DATA_HOME"] + "/applications/org.ember.probe.desktop", "w") as f:  # the desk's mouse
            f.write(f"[Desktop Entry]\nType=Application\nName=Probe\nExec={BIN}/examples/wl-probe\nX-KDE-Wayland-Interfaces="
                    "zkde_screencast_unstable_v1,org_kde_kwin_fake_input,kde_output_management_v2,kde_output_device_registry_v2\n")
    env.update(GTK_A11Y="none", GDK_DEBUG="no-portals", TEST_TMP=tmp, WAYLAND_DISPLAY="ember-test", GDK_BACKEND="wayland",
               RUST_LOG=env.get("RUST_LOG", "info"))
    try:
        return subprocess.run(["timeout", "-k", "3", "75", "dbus-run-session", "--", sys.executable, os.path.abspath(__file__), part],
                              env=env, stderr=open(tmp + "/err", "w"), stdout=open(tmp + "/out", "w")).returncode
    finally:
        print(f"== {part}\n" + open(tmp + "/out").read() + (f"logs: {tmp}" if KEEP else ""), flush=True)
        if not KEEP:
            shutil.rmtree(tmp, ignore_errors=True)


if "TEST_TMP" not in os.environ:
    for package, helper in (("ember-dnd", "dnd-probe"), ("ember-kde", "wl-probe")):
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
        spawn("desktop", ["gnome-shell", "--headless", "--unsafe-mode", "--wayland-display", "ember-test", "--virtual-monitor", "1920x1080"])
    else:
        spawn("desktop", ["kwin_wayland", "--virtual", "--width", "1920", "--height", "1080", "--xwayland", "--socket", "ember-test",
                          "--no-lockscreen", "--no-global-shortcuts"])
    wait("the desktop", 15, lambda: os.path.exists(os.environ["XDG_RUNTIME_DIR"] + "/ember-test"))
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
          and not [i for i in tell("items") if i["title"] == "Ember"], str(now["popups"]))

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
    return subprocess.run([BIN + "/emberctl", *args], capture_output=True, text=True).stdout.strip()


def host_windows():
    return [w for w in json.loads(ctl("context") or "{}").get("windows", []) if not w.get("popup_of")]


def aim(where, fx=0.5, fy=0.5):
    """A window (by title) at a fraction of its size, or any target of `emberctl aim`."""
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


def host_main():
    import gi
    gi.require_version("GdkPixbuf", "2.0")
    from gi.repository import GdkPixbuf
    picture = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, False, 8, 1600, 1000)
    for i in range(8):
        picture.new_subpixbuf(i * 200, 0, 200, 1000).fill((0x20 * i + 0x1F) << 24 | (0xE0 - 0x18 * i) << 16 | 0x90FF)
    folder = f"{TMP}/Folder"
    os.makedirs(folder + "/Inside")
    picture.savev(f"{folder}/picture.png", "png", [], [])
    for name in ["notes.txt", "song.flac", "main.rs", "film.mp4", "all.zip"] + [f"page {i:02}.txt" for i in range(30)]:
        open(f"{folder}/{name}", "w").write("x")
    files = {"A": f"{folder}/picture.png", "B": f"{folder}/notes.txt", "C": folder}
    desktop()
    for title, f in files.items():
        spawn(title, [sys.executable, ROOT + "/tools/drag_window.py", title, f])
    spawn("host", [BIN + "/ember-host", "--headless-bridge", "--fake-aim", "--no-voice", "--no-agent", "--size", "1920x1200"], cwd=ROOT)
    if PART == "gnome":
        time.sleep(0.5)
        shell("Main.overview.hide()")
    wait("the dashboard", 20, lambda: any("dashboard monitor logical" in g for g in lines("host")))
    time.sleep(0.5)
    show = """(e => { for (const t of ['A', 'B', 'C']) { const w = global.get_window_actors().map(a => a.meta_window).find(w => w.get_title() === t);
              e._showWindow(w, true, 0, t !== 'A'); } })(Main.extensionManager.lookup('ember@ember.local').stateObj)"""
    if PART == "gnome":
        shell(show)
    else:
        call = ["gdbus", "call", "--session", "-d", "org.ember.Bridge", "-o", "/org/ember/Bridge", "-m"]
        items = subprocess.run([*call, "org.ember.Bridge1.ListItems"], capture_output=True, text=True).stdout
        items = json.loads(items[items.index("["):items.rindex("]") + 1].replace("\\'", "'").replace("\\\\", "\\"))
        ids = {i["title"]: i["id"] for i in items if i["title"] in files}
        for t in "ABC":
            subprocess.run([*call, "org.ember.Bridge1.ActivateItem", ids[t]], stdout=subprocess.DEVNULL)
            subprocess.run([*call, "org.ember.Bridge1.LockWindow", ids[t], "--", "-1"], stdout=subprocess.DEVNULL)
    if not wait("the windows in VR", 6, lambda: len(host_windows()) == 3):
        return check("the windows are in VR", False, str(host_windows()))
    time.sleep(1.2)
    sky = "at:0.5,4,-1"

    def take(title):
        """Drags the file of a window into the air and lets go."""
        n = len(lines("host"))
        aim(title, 0.2, 0.4)
        press("down")
        aim(title, 0.35, 0.6)
        time.sleep(0.15)
        aim(sky)
        time.sleep(0.4)
        if title == "A":
            capture("1-transient")
        press("up")
        return said(n, "is there")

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
    aim(sky)
    time.sleep(0.3)
    aim("B", 0.4, 0.5)
    time.sleep(0.2)
    aim("B", 0.45, 0.5)
    press("up")
    got = wait("the drop in B", 3, lambda: since("B", b, "DROP"))
    check("an ordinary drop between two windows", got and files["A"] in got[0], str(got))
    time.sleep(0.4)
    check("which leaves no object", not [g for g in lines("host")[n:] if "is there" in g])

    print("-- hold, push and put down")
    aim("at:0,0.1,-1")
    capture("2-resting")
    n = len(lines("host"))
    aim("file:0")
    press("grip")
    check("grip takes it", said(n, "gripped"))
    press("a")
    check("A shows the full picture", said(n, "expanded"))
    aim("at:0,0.1,-1")
    press("stick:0,1")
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
        shell("Main.extensionManager.lookup('ember@ember.local').stateObj._returnPointer()")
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
    aim(sky)
    time.sleep(0.2)
    press("up")
    check("in the air nothing is dropped, and the object stays", said(n, "not dropped"))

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
    first = next(i for i, g in enumerate(log) if "is there" in g)
    count = lambda part: [int(g.split(" layers ")[1].split()[0]) for g in part if "] 1s: " in g]
    before, after = count(log[:first]), count(log[first:])
    check("objects are no layers of the runtime's", before and after and after[-1] <= before[-1], f"{before} {after}")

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
    check("the folder is an object", got and "Folder" in got, str(got))
    time.sleep(1)
    n = len(lines("host"))
    aim("file:0")
    press("grip")
    aim("at:0,0.1,-1")
    press("stick:0,1", "a")
    time.sleep(0.8)
    press("ungrip")
    capture("5-folder")
    b = len(lines("B"))
    aim("file:0,1")
    press("down")
    check("a file comes out of it", said(n, "taken out"))
    aim("B", 0.4, 0.5)
    time.sleep(0.25)
    capture("6-file-from-folder")
    aim("B", 0.45, 0.5)
    press("up")
    got = wait("the drop in B", 3, lambda: since("B", b, "DROP"))
    check("over a window it is copied there", got and folder + "/" in got[0], str(got))
    check("nothing personal is logged", not [g for g in lines("host") if "[files]" in g and TMP in g])


main() if not PARTS[0].endswith("-vr") else host_main()
print(f"{sum(results)}/{len(results)} passed", flush=True)
sys.exit(0 if results and all(results) else 1)
