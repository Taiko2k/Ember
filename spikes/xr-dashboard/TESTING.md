# xr-dashboard: headset test checklist

The phase 0 combined demo. It shows the GNOME dashboard's windows on a 1.6 m wide panel 1.2 m in
front of you (one quad layer per window), over the sky and floor grid, with a laser from each
controller drawn over the windows, but hidden wherever a window is in front of them.

Layer order: projection layer 1 (ember-env: sky, floor) -> one quad per window -> projection layer 2
(lasers and pointer rings, transparent, premultiplied alpha). Layer 2 has its own depth buffer: each
window's rectangle (same pose, size and rounded corners as its quad) is drawn into it first, depth only,
then beams and rings are depth tested, so a beam behind a window is cut off by it.

## Before you start

1. The GNOME extension `ember@ember.local` is enabled (bus name `org.ember.Bridge` exists).
2. Start Monado yourself with real tracking (Envision). The demo never starts or stops Monado.
3. Build once: `CARGO_TARGET_DIR=<repo>/target/xr-dash cargo build --release -p xr-dashboard`
   (`run.sh` also builds it if it is missing).

## First run: from a terminal on the desktop (one-time consent)

```sh
<repo>/spikes/xr-dashboard/run.sh
```

The first `Hello` makes GNOME show **"Allow VR dashboard access?"** on the desktop. Click Allow
(120 s timeout). The token is saved to `~/.config/ember/xr-dashboard-token` (0600), so later runs
are approved silently. Approval is per executable, so use the release binary (`run.sh` and
Envision both do). Quit with Ctrl+C, or `q` + Enter.

## Later runs: from Envision

The "Ember (rewrite)" plugin runs `tools/ember-rewrite-run.sh`. Stdin is `/dev/null` there, so
the overlay can only be toggled with the controller button. The log is in
`$XDG_RUNTIME_DIR/ember-rewrite.log` (`tail -f` it from a terminal).

Options (both ways): `--show <app-id>` puts that app on the dashboard (for example
`--show org.gnome.TextEditor`; see "Putting a window on the dashboard" below). `--size WxH --scale S` sets the stream size; the default is
5120x2880 at 2. `--no-system-buttons-ext` turns off `XR_MNDX_system_buttons` for the system
button test. `--direct` is a self-test mode: no extension, no input, wallpaper only.

New options (defaults in brackets):

| Option | What it does |
|---|---|
| `--filter KERNEL` [`mitchell`] | Downsampling kernel for the window quads: `mitchell`, `lanczos3`, `lanczos2`, `box`, `tent`, `bilinear` (= no filtering, roughly the old look). For an A/B test in the headset. |
| `--oversample X` [1.25] | Window swapchain px per headset px at the view centre. Higher = sharper but more shimmer. |
| `--corner-radius PX` [8] | Rounded window corners in logical px (0 = square), anti-aliased. |
| `--distance M` [1.2] | Panel distance from your head at placement (panel width in metres is unchanged, `--width-m`). |
| `--hold-press-ms N` [200] | Pointer hold after a press (`--click-freeze-ms` still works as an alias). |
| `--hold-release-ms N` [250] | Pointer hold after a release. |
| `--drag-deg D` [4] | While the button is held, aiming this many degrees away from the held point starts a drag. |
| `--smooth` [off] | Turns on the One Euro filter on the hit point (the hold already covers click jitter; off keeps the ring exactly on the beam's end). |
| `--one-euro MINCUT,BETA` [1,10] | Implies `--smooth`: min cutoff in Hz, beta in Hz per m/s on the panel. Lower MINCUT = steadier, higher BETA = less lag on fast moves. |
| `--env-dir DIR` [`crates/ember-env` in the repo] | Directory laid out like `crates/ember-env`: shader overrides in `DIR/shaders/`, look parameters in `DIR/env-params.toml`. Both are polled once a second and reloaded live (see "Environment"). The default points at the repo, so editing those files while the demo runs reloads them. |
| `--filter-test` | Offline, no headset (see below). |

## Offline check (no headset, no XR session)

```sh
<repo>/target/xr-dash/release/xr-dashboard --filter-test [--filter-png FILE] [--direct]
```

Draws a text-heavy test pattern at 5120x2880 (Adwaita Sans at GNOME scale 2, 1-px line gratings,
diagonals, a zone plate), optionally loads a PNG and, with `--direct`, grabs one frame of a Mutter
RecordVirtual monitor (stopped right after; the log must say `cleanup OK: no Meta-* monitor left`).
It runs the downsampler with every kernel at scales 0.37 / 0.50 / 0.75 on a standalone Vulkan
device and writes `captures/filter/`: `*_sheet.png` (the same crop for every kernel, enlarged),
`*_mitchell.png` / `*_bilinear.png` (full output) and `metrics.txt` (GPU time, detail, shimmer).
Unit tests for the pointer hold (including the logged double-click that used to miss):
`CARGO_TARGET_DIR=<repo>/target/xr-dash cargo test --release -p xr-dashboard`.

## The log

Everything is also appended, with timestamps, to `$XDG_RUNTIME_DIR/xr-dashboard.log`
(normally `/run/user/1000/xr-dashboard.log`), whatever way the demo was started, so you can read
it after an external terminal or Envision is gone: `tail -n 200 $XDG_RUNTIME_DIR/xr-dashboard.log`.
(Envision's plugin also writes `$XDG_RUNTIME_DIR/ember-rewrite.log` with the same text.)
It records every D-Bus call and its result or error (`[dbus] Hello`, `OpenDashboard`, `ListItems`,
`ActivateItem`, `CloseDashboard`, `PointerButton`), every `ItemsChanged` / `LayoutChanged` signal
with the number of windows on the dashboard, the first stream frame, and `dashboard windows N`
on each `1s:` line. A `--show` problem is logged at ERROR level (`--show ...: FAILED`).

## Environment (sky, floor grid) and the toggle

The first projection layer is drawn by the `ember-env` crate (baked Aurora sky + floor grid),
then the window quads, then the lasers layer. Log lines start with `[env]`.

- **Hot reload:** edit `crates/ember-env/env-params.toml` or a file in `crates/ember-env/shaders/`
  while the demo runs. Within about a second the log says `[env] reload OK: compile .. ms, sky bake ..`
  (or `reload FAILED (previous version stays in use): <error>`, the old look stays). Sky keys re-bake the
  sky, some grid keys re-bake the grid, the rest only update a uniform (no bake line). A re-bake is a short hitch.
- **Mode (PLAN 3.6):** the demo listens for `XrEventDataMainSessionVisibilityChangedEXTX` and logs
  `main session visible: .. -> env mode Home|OverGame`. Start: Home. Another XR app in front (a game
  started in the main session): OverGame.
  - Home: the system button (or Enter) toggles **only the dashboard** (window quads and their pointer
    input). Sky, floor and lasers stay. The `1s:` line says `HIDDEN` but `hidden` frames stay 0.
  - OverGame: sky and floor are not drawn (first layer not submitted); the toggle shows or hides the
    dashboard and lasers over the game; hidden means zero layers, nothing of Ember.

## Putting a window on the dashboard

An empty dashboard (no window on it) is drawn as a **dim grey panel with a lighter border and a
small empty-window pictogram**, not black, and the log says
`[panel] no windows on the dashboard`. Black means the stream itself is black.

`--show APP_ID` finds the app in `ListItems`; `ListItems` only lists favorites and apps that are
running. An app that is not listed is launched anyway: the demo calls `ActivateItem("app:<id>.desktop")`
and the extension resolves any installed desktop id (`Shell.AppSystem.lookup_app`), starts a new
window and puts its first window on the dashboard (it is "pending" for 30 s). The result is
checked through `ListItems` and retried up to 4 times; each failure is an ERROR line that also
lists the ids `ListItems` knows.

The ids known on this machine at the last failed run (`--show` accepts them with or without
`.desktop`): `firefox`, `org.gnome.Nautilus`, `tauonmb`, `org.gnome.Console`, `steam`,
`com.discordapp.Discord`, `org.gabmus.envision.Devel`, `com.anthropic.Claude`, `openhouse`.
**For your next test use `--show org.gnome.Nautilus` (Files) or `--show org.gnome.Console`**:
they are in the list and have large readable text. (If they already have a window open on the
desktop, that window is moved onto the dashboard and goes back at exit.) To test a fresh window
that is not listed, `--show org.gnome.TextEditor` or `--show org.gnome.Calculator` now launches it.

With Envision, put the options into the plugin's arguments or start from a terminal:

```sh
<repo>/spikes/xr-dashboard/run.sh --show org.gnome.Nautilus
```

To check without the headset: the log must contain `--show ...: OK`, a `LayoutChanged` line with
`1 window(s) on the dashboard`, and `[panel] 1 window(s) on the dashboard`.

## Play-space move (floor height and position)

Gesture, on either controller (B on the right, Y on the left Touch controller, B on both Index
controllers):

1. Point the laser **away from the panel** (on the panel B/Y is a right click).
2. Tap B/Y once, release, and within 0.35 s press it again and **keep it held**.
3. While held the whole world (floor, sky, panel, every app) follows that hand: move your hand
   down to lower the world, up to raise it. Translation only, including height.
4. Release. The final offset is saved to `~/.config/ember/playspace.json` and reapplied the
   next time the demo starts (delete the file to reset; restarting Monado also resets it).

It uses libmonado (`libmonado.so`, found in `/usr/lib`, `$LIBMONADO_PATH` or an Envision prefix)
and writes the tracking-origin offset of every tracking origin. The log lines start with
`[playspace]`: `libmonado loaded ... N tracking origin(s)`, `GRAB by right`, `offset now [...]`,
`RELEASE ... final offset`, `saved offset`. If libmonado is missing or the connection fails you
get one ERROR line and everything else still works.
If the world moves the wrong way, or jitters, note it: the sign was checked in the simulator
(`--selftest-playspace`), the feedback loop with a real hand was not.

Pointer details (the ring is the cursor; GNOME's own cursor is hidden in the stream):
- The hit point is **not** smoothed (the log says `[pointer] ... smoothing off`); `--smooth` turns the
  One Euro filter back on. The aim pose of both beam and ring is located at the frame's
  `predictedDisplayTime` and the hit is computed in the same frame it is drawn.
- Left click = trigger, **A** (right) or **X** (left Touch) or A on either Index controller: same press / hold /
  drag behaviour. B/Y stay right click (and the B/Y double-tap + hold play-space move).
- After a press the position sent to GNOME is **held** for 200 ms, after a release for 250 ms.
  During a hold, aim movement is ignored: a press inside the hold lands exactly on the held
  point (so a double-click can't be split by the jerk of the trigger pull). Only while the
  button is held, aiming more than 4° away from the held point starts a drag at once.
- While held, the ring stays on the held point and turns **amber**; the beam keeps following
  your hand. When the hold ends the ring jumps straight back onto the beam's end and turns white (no easing).
- The log has a line for every hold: `[hold] START (press|release) at (x, y) for N ms`,
  `[hold] press during the release hold: sent at the held point, live aim was N px away`,
  `[hold] END after N ms, reason time | drag escape (5.2° > 4.0°) | overlay hidden`, and
  `[hold] now following the aim again, sending (x, y)`.

Window rendering: each window rectangle from `LayoutChanged` (tiles, shelf windows, popups; the
whole monitor when there is none) gets its own quad and swapchain, sized to the pixels it covers in
the headset (head distance x headset px/deg x `--oversample`). The stream is downsampled into it
in linear light with a Mitchell filter whenever a new stream frame arrives or the size changes
(more than 15 % change in head distance). Each swapchain has a 2 px transparent border and
anti-aliased rounded corners, so window edges don't stair-step. Log lines: `[filter] headset:
... px/deg at the view centre`, `[filter] footprint scale A -> B (head D m from the panel ...)`,
`[filter] window N: swapchain WxH for wxh content`. Monado ignores swapchain mip levels for quads
(its views cover mip 0 only and its sampler has maxLod 0), so the filtering has to happen here.

## What to look at

Write the results in the right-hand column.

| # | Check | How | Result |
|---|-------|-----|--------|
| 1 | Panel appears | The dashboard monitor is on a 1.6 m wide panel about 1.2 m ahead at eye height, facing you, with no stretching (16:9). | |
| 2 | Text sharpness | Read small text in a window on the panel, for example after `--show org.gnome.Nautilus`. It should be as sharp as before or sharper. | |
| 2a | Text shimmer when moving the head | Look at small text and lines (file names, a list's separators) and slowly move/tilt your head sideways and up/down. The text should stay calm, with no sparkle or crawling edges. Compare once with `--filter bilinear` (roughly the old look) and, if you like, `--filter lanczos3` and `--oversample 1.0` / `1.5`. Lean in to ~0.6 m and back to ~1.5 m: the log shows `[filter] footprint scale` changes, and text stays sharp at both distances. | |
| 2b | Edge quality | Look at the outline of a window against the sky, and at its corners, while moving your head: the edges should be smooth (no stair steps, no flickering edge pixels), corners slightly rounded. | |
| 3 | Laser over windows | Point at a window: the beam is drawn **in front of** the window and **ends at the hit point** (it doesn't go through). The sky and floor are still behind the windows. | |
| 3a | Window occludes the laser | Hold one controller so its beam passes **behind** a window (aim past the window's edge, or point the other hand's beam at the panel from behind a window, e.g. cross the beams): the part of the beam behind the window is not visible, the part in front is. The ring at a hit stays fully visible, also on a popup/menu and near rounded corners. | |
| 4 | Laser alignment | Each beam starts at the controller tip and points where the controller points: blue on the right, orange on the left, brighter while it hits a window. A white ring (about 12 mm, dark outline, visible on white windows) marks the hit point. | |
| 4a | Ring on the beam's end | Sweep the beam across the window quickly and slowly: the ring sits exactly at the beam's tip, no lag behind it (outside an amber hold). | |
| 5 | Clicks land where pointed | Point the ring at a button and pull the trigger. The click must hit what is under the ring. Also check that holding the trigger drags. The log shows `[pointer] left button DOWN at (x, y)`. | |
| 5a | Click with A / X | Click and drag with A on the right controller and X on the left (Touch), and A on either Index controller: same as the trigger, including holds and double-click. Log: `[input] action 'select' PRESSED hand=...`; `bindings ...` lists `Select=.../a/click` (or x/click). B/Y still right-click, and the B/Y double-tap + hold move still works. | |
| 6 | Scroll | Point at a scrollable window and push the thumbstick forward or back. Forward scrolls up. | |
| 7 | Toggle via system button | Press the system button (Index) or menu button (Touch) on each hand. The overlay should hide (nothing drawn) and come back in front of you. The log shows `TOGGLE by OpenXR action 'menu' hand=… profile=…`. **If no `[input] action 'menu'` line appears for either hand, the system button does not reach the overlay session as an OpenXR action.** Also try `--no-system-buttons-ext`. From a terminal, Enter also toggles. | |
| 8 | Profiles | The log shows `[profile] xrGetCurrentInteractionProfile(/user/hand/left) = …` per hand and the bound sources for `menu`. Write down the profile and the `menu` sources. | |
| 9 | Frame timing | Read the `1s:` lines: xr fps (should match the panel rate), cpu, gpu with its parts `[copy+filter ..., sky/floor ..., lasers layer ...]`, xrWaitFrame, stream fps, imports. Imports should stop growing after the first few frames. Note any hitching, and the `lasers layer` and `copy+filter` times. | |
| 11 | Empty dashboard | Start without `--show`: the panel is dim grey with a border, not black; the log says `[panel] no windows on the dashboard`. | |
| 12 | `--show` | Start with `--show org.gnome.Nautilus`: the window appears on the panel with readable text; the log says `--show ...: OK`. | |
| 13 | Right click | Point at the panel and press B (right) / Y (left): a context menu opens where the ring is. Log: `[pointer] right button DOWN`. | |
| 14 | Play-space move | Do the gesture above away from the panel. The floor and the panel follow your hand; after release, restart the demo: the floor height is the same (`reapplied saved offset`). | |
| 15 | B/Y bindings | The log shows `[input] action 'back' ... PRESSED hand=...` for B and Y, and `back=[...]` bound sources per hand. | |
| 16 | Crop to the windows | With a window shown (`--show org.gnome.Nautilus`) only the window rectangles (and menus/popups, slightly in front) are drawn, one quad each, 1 logical px = the same size as before; no black or bright fringe around them. The laser only hits the windows, not the gap around them. Open a menu (right click): it appears in front of its window with smooth edges. | |
| 17 | Double-click | With `--show org.gnome.Nautilus`, double-click a folder with the trigger **5 times** (go back each time) and count how many open: __ / 5. The log shows for each double-click two `left button DOWN at` lines with the **same** position and `press during the release hold`. Then check that dragging (select files with the trigger held, move > 4°) and scrolling still work. Tune with `--hold-press-ms`, `--hold-release-ms`, `--drag-deg`. | |
| 17a | Hold is visible | Click and watch: the ring stays put for a moment while the beam keeps moving, then the ring rejoins the beam. During the hold the ring is amber (#FFB86B); it jumps back onto the beam's end and turns white when the hold ends. | |
| 17b | Ring as cursor | Move slowly over small buttons: the ring follows the beam's tip exactly (small jitter of your hand shows in both; click jitter is handled by the hold), and fast sweeps don't lag noticeably behind the beam. The GNOME mouse cursor is not visible (the stream hides it); the ring is the cursor. | |
| 18 | Sky look | At home, look around. Compare with `crates/ember-env/preview/` (run `env-preview` or view `sky-equirect.png`, `view-horizon.png`, `view-aurora.png`): a dark star-filled night sky, a soft warm horizon glow, a faint green-teal aurora curtain with vertical rays, a dark ground. No banding in the dark gradients, no visible seams of the equirect (straight up/down, behind you). | |
| 19 | Grid brightness | The floor grid is a thin, dim blue-grey line grid on a dark floor, fading out by about 13 m. Visible but not bright or distracting; lines not glowing. Edit `grid_opacity` in `env-params.toml` while wearing the headset to try other values (live). | |
| 20 | No shimmer on the grid | Move your head slowly and quickly over the floor: the lines are steady, no crawling or sparkle near the horizon (anisotropic filtering), no moiré in the distance. | |
| 21 | Toggle at home | With no other VR app running, press the system button: the window panel disappears and comes back, the **sky, floor grid and lasers stay**. Log: `TOGGLE ... dashboard HIDDEN (env mode Home: sky, floor and lasers stay)`. | |
| 22 | Over a game | Start a VR game (main session), then Ember over it. The log shows `main session visible: true ... env mode OverGame`. The sky and floor are **not drawn** (the game is visible around the panel); the system button shows/hides the dashboard, and when hidden nothing of Ember is visible. Quit the game: `visible: false -> Home`, the environment returns. | |
| 23 | Hot reload | While running, change `grid_opacity` or a sky colour in `env-params.toml` and save: look changes within about a second, log `[env] reload OK`. Break a shader file on purpose: log `reload FAILED`, the old look stays. | |
| 10 | Clean exit | Ctrl+C (or stop it in Envision). The windows go back to the desktop, the log ends with `cleanup: OK, no virtual monitor left behind`, and no `xr-dashboard` process is left. | |

Open question for item 7 (PLAN 8, "Still open" #1): does the system button reach an
`XR_EXTX_overlay` session as an OpenXR action on Monado?

Answer: ______________________

## Notes

- The panel stays where it was placed. Toggling it off and on places it again in front of you
  (yaw only).
- The stream size stays as opened. If the extension later wants a wider stream (many tiles),
  it shrinks the tiles instead. This demo doesn't renegotiate.
- Expected log noise: none. `XR_ERROR_PATH_UNSUPPORTED` lines would mean that Monado refused a
  binding. The `bindings …` lines list what was accepted and refused per profile.
