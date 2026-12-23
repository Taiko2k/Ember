#!/usr/bin/env python3
"""Finds out which folder a place in a window stands for (crates/underworld-dnd/src/locate.rs), with real
GNOME Files in a private headless GNOME, and with a test window in a private headless KWin.

Its home and all folders that are dropped on are temporary ones. Files lists the real disks in its
sidebar all the same: nothing here may ever drop on those.

Usage: tools/locate-test.py [--keep] [list|icons|crash|kde]...    (the first three are GNOME; all at the same time, in a minute)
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
UUID = "underworld@underworld.local"
KEEP = "--keep" in sys.argv
ALL = ("list", "icons", "crash", "kde")
PARTS = [a for a in sys.argv[1:] if a in ALL]


def outside(part):
    tmp = tempfile.mkdtemp(prefix="underworld-locate-")
    far = tempfile.mkdtemp(prefix="underworld-locate-", dir="/dev/shm")  # another file system than /tmp
    env = {k: v for k, v in os.environ.items() if k not in ("DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY")}
    for name in ("CONFIG_HOME", "DATA_HOME", "CACHE_HOME", "STATE_HOME", "RUNTIME_DIR"):
        env["XDG_" + name] = os.path.join(tmp, name.lower())
        os.makedirs(env["XDG_" + name], mode=0o700)
    os.symlink(os.path.join(os.environ["XDG_RUNTIME_DIR"], "pipewire-0"), env["XDG_RUNTIME_DIR"] + "/pipewire-0")
    os.makedirs(env["XDG_CONFIG_HOME"] + "/underworld")
    open(env["XDG_CONFIG_HOME"] + "/underworld/trust-all-callers-in-headless-test-shell", "w").close()
    env.update(HOME=tmp + "/home", GTK_A11Y="none", GDK_DEBUG="no-portals", TEST_TMP=tmp, TEST_FAR=far, WAYLAND_DISPLAY="underworld-test", GDK_BACKEND="wayland",
               RUST_LOG=env.get("RUST_LOG", "info"))
    os.makedirs(env["HOME"])
    if part != "kde":
        os.makedirs(env["XDG_DATA_HOME"] + "/gnome-shell/extensions")
        os.symlink(f"{ROOT}/gnome-extension/{UUID}", f"{env['XDG_DATA_HOME']}/gnome-shell/extensions/{UUID}")
        env.update(GSETTINGS_BACKEND="keyfile")
    else:
        env.update(UNDERWORLD_KDE_NO_REFRESH="1", CARGO_TARGET_DIR=os.path.dirname(BIN), XDG_CURRENT_DESKTOP="KDE")
        subprocess.run([ROOT + "/tools/install-kde.sh"], env=env, check=True, stdout=subprocess.DEVNULL)
    try:
        return subprocess.run(["timeout", "-k", "3", "120", "dbus-run-session", "--", sys.executable, os.path.abspath(__file__), part],
                              env=env, stderr=open(tmp + "/err", "w"), stdout=open(tmp + "/out", "w")).returncode
    finally:
        test_leftovers.end(tmp)
        print(f"== {part}\n" + open(tmp + "/out").read() + (f"logs: {tmp}" if KEEP else ""), flush=True)
        shutil.rmtree(far, ignore_errors=True)
        if not KEEP:
            shutil.rmtree(tmp, ignore_errors=True)


if "TEST_TMP" not in os.environ:
    need = ["-p", "underworld-kde", "-p", "underworld-dnd", "--bins", "--example", "dnd-probe"]
    subprocess.run(["cargo", "build", "-q", "--release", *need], cwd=ROOT, check=True, env={**os.environ, "CARGO_TARGET_DIR": os.path.dirname(BIN)})
    with ThreadPoolExecutor() as pool:
        sys.exit(max(pool.map(outside, PARTS or ALL)))

TMP, FAR, HOME, PART = os.environ["TEST_TMP"], os.environ["TEST_FAR"], os.environ["HOME"], PARTS[0]
NEST = os.environ["XDG_CACHE_HOME"] + "/underworld/targets"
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


def lines():
    return open(f"{TMP}/{log}.log").read().splitlines()


def tell(*words):
    n = len(lines())
    probe.stdin.write("\t".join(map(str, words)) + "\n")
    probe.stdin.flush()
    new = wait(words, 8, lambda: probe.poll() is not None and ["gone"] or (got := lines()[n:]) and any(g.startswith(("OK " + words[0], "ERROR " + words[0])) for g in got) and got)
    for g in new or []:
        if g.startswith("ERROR"):
            print("  ", g, flush=True)
    return next((json.loads(g.split(" ", 1)[1]) for g in new or [] if g.startswith(("LAYOUT ", "ITEMS ", "UNDER "))), None)


def start_probe():
    global probe, log
    log = f"probe{len(children)}"
    probe = spawn(log, [BIN + "/examples/dnd-probe"], stdin=subprocess.PIPE)
    wait("the probe", 5, lambda: "ready" in lines())
    wait("the bridge", 10, lambda: isinstance(tell("items"), list))
    tell("open")
    if PART != "kde":  # its virtual monitor appears once somebody watches it
        node = tell("layout")["node_id"]

        def serial():
            objects = json.loads(subprocess.run(["pw-dump", str(node)], capture_output=True, text=True).stdout or "[]")
            return next((o["info"]["props"]["object.serial"] for o in objects if o["id"] == node), None)
        spawn(f"watch{len(children)}", ["gst-launch-1.0", "-q", "pipewiresrc", f"target-object={wait('the stream', 5, serial)}", "!",
                                        "video/x-raw,width=1920,height=1200,max-framerate=60/1", "!", "fakesink"])
    wait("the dashboard", 6, lambda: tell("layout")["ready"])
    tell("show")


def shell(js):
    subprocess.run(["gdbus", "call", "--session", "-d", "org.gnome.Shell", "-o", "/org/gnome/Shell", "-m", "org.gnome.Shell.Eval", js],
                   stdout=subprocess.DEVNULL)


def desktop():
    if PART != "kde":
        for schema, key, value in (("shell", "enabled-extensions", f"['{UUID}']"), ("shell", "welcome-dialog-last-shown-version", "99"),
                                   ("desktop.interface", "enable-hot-corners", "false"), ("nautilus.preferences", "default-folder-viewer", "list-view")):
            subprocess.run(["gsettings", "set", "org.gnome." + schema, key, value])
        spawn("desktop", ["gnome-shell", "--headless", "--unsafe-mode", "--wayland-display", "underworld-test", "--virtual-monitor", "1920x1080"])
    else:
        spawn("desktop", ["kwin_wayland", "--virtual", "--width", "1920", "--height", "1080", "--socket", "underworld-test", "--no-lockscreen", "--no-global-shortcuts"])
    wait("the desktop", 15, lambda: os.path.exists(os.environ["XDG_RUNTIME_DIR"] + "/underworld-test"))
    subprocess.run(["dbus-update-activation-environment", "WAYLAND_DISPLAY", "XDG_CURRENT_DESKTOP"])
    time.sleep(2)


def picture(name):
    if PART != "kde":
        subprocess.run(["gdbus", "call", "--session", "-d", "org.gnome.Shell", "-o", "/org/gnome/Shell/Screenshot", "-m",
                        "org.gnome.Shell.Screenshot.Screenshot", "false", "false", f"{TMP}/{name}.png"], stdout=subprocess.DEVNULL)


def window(name, args, env=None):
    """Opens a window and puts it into the dashboard's main slot."""
    old = {i["id"] for i in tell("items")}
    p = spawn(f"{name}{len(children)}", args, env=env and {**os.environ, **env})
    new = wait(name, 10, lambda: [i for i in tell("items") if i["kind"] == "window" and i["id"] not in old])
    if new:
        tell("activate", new[0]["id"])
        wait("it in VR", 5, lambda: tell("layout")["tiles"])
        time.sleep(1.2)
    return p


def files(uri):
    subprocess.run(["nautilus", "-q"], stderr=subprocess.DEVNULL)
    wait("Files to close", 5, lambda: not tell("layout")["tiles"])
    window("files", ["nautilus", "--new-window", uri])


def point(fx, fy):
    t = tell("layout")["tiles"][0]
    return t["x"] + fx * t["width"], t["y"] + fy * t["height"]


def click(fx, fy):
    tell("motion", *point(fx, fy))
    tell("button", "true")
    tell("button", "false")
    time.sleep(0.5)


def drop(fx, fy):
    """Points the target node there, and returns the answer."""
    n = len(lines())
    tell("motion", *point(0.5, 0.5))
    tell("under", "true")
    tell("target", NEST)
    tell("button", "true")
    wait("the start", 2, lambda: "EVENT Started" in lines()[n:])
    for i in range(6):
        tell("motion", *point(fx - 0.05 + i * 0.01, fy))
        time.sleep(0.03)
    time.sleep(0.3)
    tell("button", "false")


def answer(n):
    return wait("the answer", 25, lambda: next((g for g in lines()[n:] if g.startswith("TARGET")), None)) or ""


def left():
    return [os.path.join(b, d) for r in (TMP, FAR) for b, ds, fs in os.walk(r) for d in ds + fs if d.startswith(".underworld-target-")] + os.listdir(NEST)


def expect(name, fx, fy, want):
    n = len(lines())
    drop(fx, fy)
    got = answer(n)
    ok = got.endswith(f'Ok("{want}")' if want.startswith("/") else f"Err({want})")
    check(name, ok and not left(), f"{got.replace(TMP, 'TMP').replace(FAR, 'FAR')} {left() or ''}")


def gnome():
    for d in ("Docs", "Music", "Pictures"):
        os.makedirs(f"{HOME}/{d}")
    os.makedirs(FAR + "/Child")
    desktop()
    start_probe()
    shell("Main.overview.hide()")
    {"list": in_list, "icons": icons, "crash": crash}[PART]()


def in_list():
    # Fractions of the window: rows of the list are 26 px apart in a picture of 930 px.
    row = lambda i: 0.1 + i * 0.0457
    files(f"file://{HOME}")
    expect("the folder that a window shows", 0.6, 0.9, HOME)
    expect("a folder in the list", 0.3, row(1), HOME + "/Music")
    expect("Home in the sidebar", 0.04, 0.061, HOME)
    expect("Home in the path bar", 0.366, 0.02, HOME)
    expect("the trash is refused", 0.04, 0.195, "Trash")
    expect("Recent is refused", 0.04, 0.094, "NotTaken")
    picture("list")
    files(f"file://{HOME}")
    click(0.81, 0.02)  # search in this folder
    tell("type", "usi")
    time.sleep(2)
    picture("search")
    expect("the background of a search is refused", 0.6, 0.9, "NotTaken")
    expect("a folder among search results", 0.3, row(0), HOME + "/Music")
    picture("search after")


def icons():
    subprocess.run(["gsettings", "set", "org.gnome.nautilus.preferences", "default-folder-viewer", "icon-view"])
    files(f"file://{HOME}")
    expect("an icon", 0.283, 0.106, HOME + "/Music")
    expect("the background of icons", 0.6, 0.7, HOME)
    files(f"file://{FAR}")
    expect("on another disk", 0.6, 0.7, FAR)
    expect("a folder in it", 0.2, 0.106, FAR + "/Child")
    files("trash:///")
    expect("the trash's own view is refused", 0.6, 0.7, "Trash")
    os.chmod(HOME + "/Docs", 0o555)
    files(f"file://{HOME}/Docs")
    expect("a folder that can't be written to is refused", 0.6, 0.7, "NotTaken")
    os.chmod(HOME + "/Docs", 0o755)
    subprocess.run(["nautilus", "-q"], stderr=subprocess.DEVNULL)
    wait("Files to close", 5, lambda: not tell("layout")["tiles"])
    for name, args in (("a text editor", ["gnome-text-editor", "--standalone"]), ("a terminal", ["kgx", "-e", "sleep 60"])):
        if shutil.which(args[0]):
            p = window(args[0], args)
            expect(name + " is refused", 0.5, 0.6, "NotTaken")
            p.terminate()
            wait("it to close", 5, lambda: not tell("layout")["tiles"])


def crash():
    for name, d in (("this disk", HOME + "/Pictures"), ("another disk", FAR)):
        files(f"file://{d}")
        tell("lose")
        drop(0.6, 0.7)
        probe.wait(5)
        time.sleep(0.6)
        lost = [g for g in left() if d in g]
        picture("lost on " + name)
        start_probe()
        tell("target", NEST)  # which tidies first
        check(f"after a crash, {name} is clean again", len(lost) == 1 and not [g for g in left() if d in g], f"left there before: {len(lost)}")


def kde():
    desktop()
    start_probe()
    to = HOME + "/Some folder"
    window("app", [sys.executable, ROOT + "/tools/drag_window.py", "A", "/dev/null"], {"MOVE_TO": to})
    n = len(lines())
    drop(0.3, 0.5)
    got = answer(n)
    check("where an app moves it, 1.5 s after the drop", got.endswith(f'Ok("{to}")') and not left(), got.replace(TMP, "TMP"))


kde() if PART == "kde" else gnome()
print(f"{sum(results)}/{len(results)} passed", flush=True)
sys.exit(0 if results and all(results) else 1)
