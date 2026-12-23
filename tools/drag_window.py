#!/usr/bin/env python3
"""A window for the drag tests. Its left half offers a file, its right half is a text to select, and
all of it takes files.

Usage: drag_window.py TITLE FILE   (prints PRESS x y, DROP x y path..., SELECTED count, DRAG begin|end|cancel)
"""
import sys

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, Gtk  # noqa: E402

title, path = sys.argv[1:3]


def say(*what):
    print(*what, flush=True)


def activate(app):
    window = Gtk.ApplicationWindow(application=app, title=title, default_width=800, default_height=500)
    source = Gtk.Label(label="drag me", hexpand=True, vexpand=True)
    drag = Gtk.DragSource(actions=Gdk.DragAction.COPY | Gdk.DragAction.MOVE)
    drag.connect("prepare", lambda *_: Gdk.ContentProvider.new_for_value(Gdk.FileList.new_from_list([Gio.File.new_for_path(path)])))
    drag.connect("drag-begin", lambda *_: say("DRAG begin"))
    drag.connect("drag-end", lambda _s, _d, delete: say("DRAG end", "move" if delete else "copy"))
    drag.connect("drag-cancel", lambda *_: say("DRAG cancel") or False)
    source.add_controller(drag)
    text = Gtk.TextView(hexpand=True, vexpand=True, editable=False, monospace=True)
    text.get_buffer().set_text("\n".join(["the quick brown fox jumps over it"] * 40))
    text.get_buffer().connect("notify::has-selection", lambda b, _: say("SELECT", b.get_has_selection()))
    text.get_buffer().connect("mark-set", lambda b, _i, m: m == b.get_insert() and b.get_has_selection()
                              and say("SELECTED", len(b.get_text(*b.get_selection_bounds()[-2:], False))))
    box = Gtk.Box(homogeneous=True)
    box.append(source)
    box.append(text)
    target = Gtk.DropTarget.new(Gdk.FileList, Gdk.DragAction.COPY | Gdk.DragAction.MOVE)
    target.set_propagation_phase(Gtk.PropagationPhase.CAPTURE)
    target.connect("drop", lambda _t, files, x, y: say("DROP", round(x), round(y), *[f.get_path() for f in files.get_files()]) or True)
    box.add_controller(target)
    press = Gtk.GestureClick(propagation_phase=Gtk.PropagationPhase.CAPTURE)
    press.connect("pressed", lambda _g, _n, x, y: say("PRESS", round(x), round(y)))
    box.add_controller(press)
    window.set_child(box)
    window.present()


app = Gtk.Application(application_id=f"org.ember.spike.{title}", flags=Gio.ApplicationFlags.NON_UNIQUE)
app.connect("activate", activate)
app.run([])
