#!/usr/bin/env python3
"""Harmless animated window, fullscreened on the spike's virtual monitor only.

Usage: damage_window.py X Y W H   (logical position of the virtual monitor, -1 -1 if unknown)
Exits by itself after 20 s. Used by pw-dmabuf to produce continuous damage.
"""
import math
import sys
import time

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

x, y, w, h = (int(a) for a in sys.argv[1:5])


def find_monitor():
    mons = Gdk.Display.get_default().get_monitors()
    cands = [mons.get_item(i) for i in range(mons.get_n_items())]
    for m in cands:
        g = m.get_geometry()
        if x >= 0 and (g.x, g.y) == (x, y):
            return m
    for m in cands:  # fallback: a Mutter virtual connector
        if (m.get_connector() or "").startswith("Meta-"):
            return m
    return None


def on_activate(app):
    mon = find_monitor()
    if mon is None:
        print("damage_window: virtual monitor not found, not opening anything", file=sys.stderr)
        app.quit()
        return
    print(f"damage_window: using {mon.get_connector()} {mon.get_geometry().x},{mon.get_geometry().y}", file=sys.stderr)
    win = Gtk.ApplicationWindow(application=app, title="pw-dmabuf damage")
    area = Gtk.DrawingArea()
    t0 = time.monotonic()

    def draw(_a, cr, aw, ah):
        t = time.monotonic() - t0
        cr.set_source_rgb(0.5 + 0.5 * math.sin(t), 0.3, 0.5 + 0.5 * math.cos(t))
        cr.paint()
        cr.set_source_rgb(1, 1, 1)
        cr.rectangle((aw - 200) * (0.5 + 0.5 * math.sin(t * 2)), ah / 2 - 100, 200, 200)
        cr.fill()

    area.set_draw_func(draw)
    area.add_tick_callback(lambda a, _c: (a.queue_draw(), True)[1])
    win.set_child(area)
    win.fullscreen_on_monitor(mon)
    win.present()
    GLib.timeout_add_seconds(20, app.quit)


app = Gtk.Application(application_id="org.underworld.PwDmabufDamage")
app.connect("activate", on_activate)
app.run([])
