#!/usr/bin/env python3
"""A window for the drag tests. Its left half offers a file, its right half is a text to select, and
all of it takes files. Below is a line to type into. Files offered to be moved go into a folder
"Moved" next to them, or into $MOVE_TO.

Usage: drag_window.py TITLE FILE   (prints PRESS x y, DROP|MOVE x y path..., SELECTED count, DRAG begin|end|cancel,
KEY name, TYPED text)
"""
import os
import sys

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, GLib, Gtk  # noqa: E402

title, path = sys.argv[1:3]


def say(*what):
    print(*what, flush=True)


def drop(target, files, x, y):
    paths = [f.get_path() for f in files.get_files()]
    move = target.get_current_drop().get_actions() == Gdk.DragAction.MOVE
    say("MOVE" if move else "DROP", round(x), round(y), *paths)
    if move:  # as a file manager does it, a while after the drop
        for p in paths:
            to = os.environ.get("MOVE_TO") or os.path.dirname(p) + "/Moved"
            os.makedirs(to, exist_ok=True)
            GLib.timeout_add(1500, lambda p=p, to=to: os.rename(p, to + "/" + os.path.basename(p)))
    return True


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
    target.connect("drop", drop)
    box.add_controller(target)
    press = Gtk.GestureClick(propagation_phase=Gtk.PropagationPhase.CAPTURE)
    press.connect("pressed", lambda _g, _n, x, y: say("PRESS", round(x), round(y)))
    box.add_controller(press)
    keys = Gtk.EventControllerKey(propagation_phase=Gtk.PropagationPhase.CAPTURE)
    keys.connect("key-pressed", lambda _c, key, *_: say("KEY", Gdk.keyval_name(key)) or False)
    window.add_controller(keys)
    entry = Gtk.Entry(hexpand=True)
    entry.connect("changed", lambda e: say("TYPED", e.get_text()))
    both = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
    both.append(box)
    both.append(entry)
    window.set_child(both)
    window.present()


app = Gtk.Application(application_id=f"org.underworld.spike.{title}", flags=Gio.ApplicationFlags.NON_UNIQUE)
app.connect("activate", activate)
app.run([])
