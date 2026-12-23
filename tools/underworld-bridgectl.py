#!/usr/bin/env python3
"""Command-line client for the Underworld GNOME extension (org.underworld.Bridge1).

One-shot commands:
  underworld-bridgectl.py list                      list launcher items (apps / windows)
  underworld-bridgectl.py activate ITEM_ID          launch an app or toggle a window
  underworld-bridgectl.py hide-all
  underworld-bridgectl.py layout                    print the dashboard layout JSON
  underworld-bridgectl.py click X Y [BUTTON]        click at dashboard logical coords (1=left, 3=right)
  underworld-bridgectl.py scroll DX DY
  underworld-bridgectl.py key KEYVAL                press+release a keyval (e.g. 65 for 'A')

Holding a dashboard open (the dashboard closes when the program that opened it exits):
  underworld-bridgectl.py open [W H SCALE] [--snap DIR] [--seconds N]
      opens a WxH (physical px) dashboard at SCALE, consumes the PipeWire stream with
      GStreamer, writes DIR/frame.png about twice a second, and holds it open for N
      seconds (default: until Ctrl+C).

Talks to whatever session bus DBUS_SESSION_BUS_ADDRESS points at, so it works with
a headless test shell as well as the real desktop.
"""
import json
import os
import signal
import subprocess
import sys

import dbus
import dbus.mainloop.glib
from gi.repository import GLib

BUS = "org.underworld.Bridge"
PATH = "/org/underworld/Bridge"
IFACE = "org.underworld.Bridge1"


def bridge(bus=None):
    bus = bus or dbus.SessionBus()
    return dbus.Interface(bus.get_object(BUS, PATH), IFACE)


class Consumer:
    """A GStreamer consumer of the dashboard stream that snapshots frames to PNG."""

    def __init__(self, node_id, width, height, snap_dir=None):
        self.proc = None
        self.restart(node_id, width, height, snap_dir)

    def restart(self, node_id, width, height, snap_dir=None):
        self.stop()
        sink = ["fakesink"]
        if snap_dir:
            os.makedirs(snap_dir, exist_ok=True)
            sink = ["videorate", "drop-only=true", "!", "video/x-raw,framerate=2/1", "!", "videoconvert", "!",
                    "pngenc", "!", "multifilesink", f"location={os.path.join(snap_dir, 'frame.png')}"]
        cmd = ["gst-launch-1.0", "-q", "pipewiresrc", f"path={node_id}", "always-copy=true", "!",
               f"video/x-raw,width={width},height={height}", "!", *sink]
        self.proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)

    def stop(self):
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(3)
            except subprocess.TimeoutExpired:
                self.proc.kill()
        self.proc = None


def cmd_open(args):
    dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
    snap = None
    seconds = None
    rest = []
    it = iter(args)
    for a in it:
        if a == "--snap":
            snap = next(it)
        elif a == "--seconds":
            seconds = float(next(it))
        else:
            rest.append(a)
    w, h, scale = (int(rest[0]), int(rest[1]), float(rest[2])) if len(rest) >= 3 else (3840, 2160, 2.0)
    bus = dbus.SessionBus()
    br = bridge(bus)
    node = int(br.OpenDashboard(w, h, scale))
    print(f"dashboard open: node {node}, {w}x{h} @{scale}x", flush=True)
    consumer = Consumer(node, w, h, snap)
    loop = GLib.MainLoop()

    def on_layout(js):
        lay = json.loads(js)
        print("layout:", json.dumps({k: lay[k] for k in ("ready", "tiles", "desired_width_px")}), flush=True)

    bus.add_signal_receiver(on_layout, "LayoutChanged", IFACE, BUS, PATH)
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGINT, loop.quit)
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, loop.quit)
    if seconds:
        GLib.timeout_add(int(seconds * 1000), loop.quit)
    loop.run()
    br.CloseDashboard()
    consumer.stop()
    print("dashboard closed")


def main():
    if len(sys.argv) < 2:
        print(__doc__)
        sys.exit(1)
    cmd, args = sys.argv[1], sys.argv[2:]
    if cmd == "open":
        return cmd_open(args)
    br = bridge()
    if cmd == "list":
        for it in json.loads(br.ListItems()):
            flags = "".join(c for c, on in (("R", it["running"]), ("S", it["shown"]), ("F", it["favorite"]),
                                            ("P", it["pending"])) if on)
            print(f"{it['id']:<45} {flags:<4} {it['name']}  {it['title']}")
    elif cmd == "activate":
        br.ActivateItem(args[0])
    elif cmd == "hide-all":
        br.HideAll()
    elif cmd == "layout":
        print(json.dumps(json.loads(br.GetLayout()), indent=1))
    elif cmd == "click":
        button = int(args[2]) if len(args) > 2 else 1
        br.PointerMotion(float(args[0]), float(args[1]))
        br.PointerButton(dbus.UInt32(button), True)
        br.PointerButton(dbus.UInt32(button), False)
    elif cmd == "scroll":
        br.PointerScroll(float(args[0]), float(args[1]))
    elif cmd == "key":
        br.Key(dbus.UInt32(int(args[0])), True)
        br.Key(dbus.UInt32(int(args[0])), False)
    else:
        print(__doc__)
        sys.exit(1)


if __name__ == "__main__":
    main()
