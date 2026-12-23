# underworld-kde

Underworld's desktop side on KDE Plasma. On GNOME, a Shell extension provides `org.underworld.Bridge1`; here
the program `underworld-kde-bridge` provides the same interface, so the host doesn't know the difference.
Needs Plasma 6.8 or newer on Wayland.

```sh
tools/build-host.sh      # builds it with the host
tools/install-kde.sh     # lets D-Bus start it and lets it use KWin; no need to log out
tools/kde-test.py        # end to end in a private headless KWin, about a minute
```

The host asks D-Bus for the bridge when it starts; the bridge ends by itself after a minute without
a user. Its log goes where D-Bus sends that of the programs it starts, normally `journalctl --user`.

## Parts

| File | |
|---|---|
| `kwin/underworld.js` | Runs inside KWin: reports windows and does what it is asked. The bridge loads it and unloads it |
| `src/bridge.rs` | All state and rules: which windows are in VR, the row, sizes, menus, input. One thread |
| `src/wl.rs` | KWin's Wayland protocols: the virtual monitor, one stream per window, input, outputs |
| `src/access.rs` | Approvals (the same file as the extension's) |
| `src/apps.rs` | Desktop files, the task manager's launchers, starting apps |
| `src/tray.rs` | The tray icon while the dashboard is open |
| `src/geometry.rs` | Sizes and places |

## What KWin does, and what follows from it

Found by experiment with KWin 6.8.4.

- **A script can call D-Bus but not be called.** It keeps a `Next` call waiting whose answer is the
  next commands. KWin silently drops a call after about 25 s, so the bridge answers every 10 s.
  A round trip takes 0.2 ms.
- **KWin's values are live objects.** `const r = w.frameGeometry` changes with the window: copy it.
  A `QTimer` nobody refers to never fires.
- **Commands and input take different ways into KWin.** The windows in VR lie on top of each other,
  so a click must not overtake the raising of its window: the bridge waits for the script (`sync`).
- **The virtual monitor comes at scale 1** whatever was asked, so the bridge sets its scale and place.
  It leaves a gap to the desk's monitors, which the desk's mouse can't cross.
- **X11 windows shrink** when a monitor with a higher scale appears. The bridge puts them back.
- **PipeWire reuses node numbers.** Streams stay open for a second after their last use, or the host
  could take a new one for the one it already has.
- **A window's stream is its frame** at the monitor's scale, without the shadow. Its format changes
  with the window's size. Menus are only in the monitor's stream.
- **Protocols are only offered to programs whose desktop file asks for them** and whose `Exec` is the
  program's exact path. After moving the checkout, run `tools/install-kde.sh` again.

## Differences from GNOME

- The question whether a program may use the dashboard is a notification, not a dialog.
- KWin doesn't tell what kind of text field has the focus, and nothing about those of X11 apps.
- An X11 app's menu stays open when a Wayland window is clicked, as on KWin's desktop.

If the bridge crashes, the script puts the windows back on the desktop by itself.

`protocols/` holds KDE's own protocol descriptions (their licences are in the files).
