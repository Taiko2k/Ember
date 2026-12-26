#!/usr/bin/env python3
"""A test window: one flat colour that a check can recognise, with a white bar that moves at 60 Hz.

Usage: test_window.py TITLE RRGGBB [static]   (static: draws once; prints CLICK TITLE x y; a right click opens a yellow menu,
SIGUSR1 opens and closes a cyan dialog, SIGUSR2 makes it olive)
"""
import signal
import sys

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, GLib, Graphene, Gtk  # noqa: E402

title, colour = sys.argv[1], sys.argv[2]


def rgba(text):
    c = Gdk.RGBA()
    c.parse("#" + text)
    return c


class Fill(Gtk.Widget):
    """Drawn by the GPU, so that large windows still reach 60 Hz."""

    step = 0
    colour = colour

    def do_snapshot(self, snapshot):
        w, h = self.get_width(), self.get_height()
        snapshot.append_color(rgba(self.colour), Graphene.Rect().init(0, 0, w, h))
        snapshot.append_color(rgba("ffffff"), Graphene.Rect().init(20 + self.step % 200, 10, 30, 10))

    def tick(self, *_):
        self.step += 1
        self.queue_draw()
        return GLib.SOURCE_CONTINUE


def activate(app):
    window = Gtk.ApplicationWindow(application=app, title=title, default_width=800, default_height=500)
    fill = Fill(hexpand=True, vexpand=True)
    window.set_child(fill)
    if "static" not in sys.argv:
        fill.add_tick_callback(fill.tick)

    def olive():
        fill.colour = "808000"
        fill.queue_draw()
        return True

    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR2, olive)
    menu = Gtk.Popover(has_arrow=False)
    css = Gtk.CssProvider()
    css.load_from_string("popover > contents { background: #ffff00; padding: 0; }")
    Gtk.StyleContext.add_provider_for_display(window.get_display(), css, 800)
    menu.set_child(Gtk.Box(width_request=200, height_request=300))
    menu.set_parent(fill)

    def pressed(gesture, _n, x, y):
        print("CLICK", title, round(x), round(y), flush=True)
        if gesture.get_current_button() == 3:
            r = Gdk.Rectangle()
            r.x, r.y = int(x), int(y)
            menu.set_pointing_to(r)
            menu.popup()

    click = Gtk.GestureClick(button=0)
    click.connect("pressed", pressed)
    fill.add_controller(click)
    window.present()
    dialog = Gtk.Window(transient_for=window, title=title + " dialog", default_width=500, default_height=300, hide_on_close=True)
    css.load_from_string("popover > contents { background: #ffff00; padding: 0; } .cyan { background: #00c0c0; }")
    dialog.set_child(Gtk.Box(css_classes=["cyan"], hexpand=True, vexpand=True))
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR1, lambda: dialog.set_visible(not dialog.get_visible()) or True)


app = Gtk.Application(application_id=f"org.halcyon.spike.{title}", flags=32)  # NON_UNIQUE
app.connect("activate", activate)
app.run([])
