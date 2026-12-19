# Concept 2: implementation plan (temporary)

Working plan for building the concept in this folder (`canvas.json`, the `*.dc.html` boards and
`images/`). It is updated as work lands and deleted once everything is done and the CONCEPT docs
describe the result. Status: `[ ]` to do, `[~]` in progress, `[x]` done.

The concept replaces the whole dashboard UI. The smoked-glass launcher island and the glass
material go away; controls float in the scene with a soft shadow and no panels behind them.

## Where things live today

| Part | Code |
|---|---|
| Window tiling, modes, D-Bus | `gnome-extension/ember@ember.local/extension.js` (`_tiles`, `_trimTiles`, `SetWindowMode`, `_layout`) |
| Layout JSON, prediction | `crates/ember-layout` (`ext.rs`, `predict.rs`, `interact.rs` `WindowMode`/`ModeSwitcher`, `state.rs`) |
| Dock, keyboard, settings, games sub-dock | `crates/ember-host/modules/dashboard` (wasm module, hot-reloadable, drawn by ember-ui) |
| Theme and glass | `crates/ember-ui` (`theme.rs`, `render/`, `themes/ember-float.toml`), host `gfx/ui.rs` (glass lighting map) |
| Predicted slots, grab and drop | host `panels/stage.rs`, `panels/window_grab.rs`, `ember-layout/src/grab.rs` |
| Fake bridge for tests | host `bridge/fake.rs` |

## Phase A: main window and side slots (FEATURES 2.12–2.12c)

- [x] **Extension.** Drop `SetWindowMode`, `windowMode` and `_trimTiles`. Keep `_tiles` in row
  order plus a `_locked` set: the one tile not in it is the main window, always first.
  - Showing a window (launcher, Show Apps, an app's new window, `SetPin('')` re-attach) makes it
    the main window; the previous main window returns to the desktop. Locked tiles are untouched.
  - `ActivateItem(win:)` on the main window hides it (as now), on a locked window focuses it.
  - New `LockWindow(s id, i slot)`: `slot` −1 locks the main window, or a detached window, into
    a new side slot at the right end; `slot` 0 makes a locked window the main one, swapping with
    the current main window (which takes its place).
  - Hiding, minimizing or closing a locked window frees its slot (the row closes up).
  - Layout JSON: each tile gets `"locked": bool`; `window_mode` is removed.
  - Decision: the main slot is not reserved while empty (locked windows stay centred until the
    next switch). Revisit after a headset check.
- [x] **ember-layout.** `ExtTile.locked`; `predict.rs`: `Show` replaces the main window, new
  `Change::Lock { id, slot }`, drop `SetMode`, `cap`, `WindowMode`, `ModeSwitcher`,
  `ModeEvicted`. Drop preview: insertion slot right of the row vs replacing the main window.
- [x] **Host.** `bridge/mod.rs` `LockWindow` call, `stage.rs` parse `LockWindow`, fake bridge
  emulates the new rules. Remove `SetWindowMode` everywhere.
- [x] **Drag to lock.** Grip a tile and move sideways (pull towards you still detaches, 4.16):
  past the right end of the row a side slot appears (insertion border); release there sends
  `LockWindow(id, -1)`; a locked window dropped on the main window sends `LockWindow(id, 0)`.
  A detached window dropped on the side slot locks it, on the main window replaces it.
- [x] Docs: FEATURES 2.12–2.12c status, DBUS.md methods. (TESTING.md checks: with Phase C.)

## Phase B: the new look (flat, glass only where it helps)

Changed on 2026-12-19 at the user's request: glass is **not** removed. It stays as an opt-in
material for a few elements: the keyboard and select-like popups (menus) get a light, clear
glass (`[glass.clear]`). Everything else is flat.

- [x] New default theme `crates/ember-ui/themes/ember-float.toml` (replaces Graphite & Amber):
  slate palette from the concept board, amber accent `#F0A35E`, blue running dots `#7CC4FF`
  (`running`), `battery_low`, `rail_icon`.
- [x] Flat sheets: `Theme::surface(name)` / `Div::surface(theme, name)` read `sheet.<name>`,
  `sheet.<name>.radius`, `shadow.sheet.<name>` (`panel`, `popup`).
- [x] Floating icons: a soft `shadow.float` halo (a shadow-only rect) under icons and labels
  that have no backing panel. (No per-glyph shadow in the renderer: not needed for the look.)
- [x] `[glass.clear]` preset; keyboard and the games menu use it. Settings, notices, volume pill
  and games row are flat sheets. The old dark glass presets stay, recoloured.
- [ ] The launcher island, scale capsule and item menu: replaced in Phase C.

## Phase C: the new dashboard layout (Concept B board)

- [x] **System rail**: Home (closes pages), Minimize all (`HideAll`), All apps, Desktop
  mirroring, Audio routing, System monitor, Keyboard, Settings, Power (second press within 4 s
  sends host `system.quit`). The open page's entry is lit. Pages not built yet show a notice.
- [x] **App column** (inner, half a step lower): the launcher items with a glowing blue running
  dot. Icons: `appsym:<desktop-id>`; host `gfx/icons.rs` resolves `<icon>-symbolic` from any
  icon theme, else the colour icon. ember-ui's renderer tints one-colour icons and draws
  colour ones as they are at 85% (`COLOUR_ICON_DIM`), so no extra round trip is needed.
- [x] **Status row** (`status.rs`, panel 4): light clock, date, batteries (headset, L/R
  controllers, trackers) from host `system.batteries` (libmonado
  `mnd_root_get_device_battery_status`, own thread, 20 s); amber at ≤ 20% when not charging;
  `--fake-bridge` returns canned values.
- [x] **Window controls** (`controls.rs` `WindowControls`, panel 5): grab bar centred under the
  main window (trigger: host `anchor.grab` / `anchor.release`, `input/swing.rs`: swings the
  anchor around the head, same distance, ±65° elevation, no roll), size slider to its right.
  The corner resize grip is the host's existing resize grip.
- [x] Rail, status row and controls follow the main window (`model::MainFrame`, on the curve
  when the row is curved); the volume pill sits under the window's left edge.
- [x] Removed: launcher island, Ember symbol, mode capsule, keyboard round button (the rail
  opens the keyboard). Keyboard and games row hang off the window controls.
- [ ] Windows of one app grouped under one item (hold for a list): not done; items are still
  the extension's `ListItems` (one per app or window).

## Phase D: pages in the main area

Host `src/pages.rs` (capabilities `apps`, `audio`, `system`, `files`), module `pages.rs`
(panel 6, a flat sheet the size of the main window, attached to it; Home closes it).

- [x] **All apps**: every visible desktop file in the XDG data dirs (`apps.list`, read on a
  thread), a grid of colour icons; a click launches (`ActivateItem("app:<id>")`) and closes the page.
- [x] **Audio routing** (patch bay): `pw-dump` nodes with audio ports (monitor ports left out)
  as outputs and inputs; pick an output, then click inputs to link or unlink them
  (`pw-link`, port by port by channel; mono goes to every channel). Polled every 2 s.
- [x] **System monitor**: CPU (`/proc/stat`), memory (`/proc/meminfo`), GPU load and VRAM
  (amdgpu sysfs), temperatures (hwmon), every second; bars amber over 90%.
- [x] **Files**: folders and files in the home folder (no hidden files), up button, a click
  opens a file with the desktop's default app (`gio open`). Paths outside home are refused.
- [ ] **Desktop mirroring**: not built (needs a Mutter ScreenCast monitor stream); the rail
  entry shows a notice.

## Phase E: clean-up

- [x] Dead code: mode capsule, island, keyboard button output, `DOCK_POS` and the old settings
  `output` entry point removed. Glass stays as an opt-in material (user decision).
- [x] Docs: ember-ui README, host README (theme path, `appsym:` icons), agent/SYSTEM.md.
- [ ] Still open: Desktop mirroring page, grouping windows of one app under one item, headset
  check of the whole layout (swing grab, batteries, curved row). Delete this file when done.

## Parallel work: SteamVR / OpenVR overlay

Planned by a subagent, handed to Codex (CLI) in its own git worktree so it does not collide with
the UI work. Kept to new modules; see the Codex hand-off notes when it starts.

## Log

- 2026-12-19: plan written; Phase A started.
- 2026-12-19: Phase A done. Tests: ember-layout 74, ember-host 203, dashboard module 49, all passing; extension syntax-checked (`node --check`), not yet run in GNOME. A carried locked window dropped on the main slot swaps (extension `_wasLocked`). The mode capsule is removed from the module; the island stays until Phase C.
- 2026-12-19: Phase B: glass kept for the keyboard and menus (user request), Ember Float theme, flat sheets. ember-ui tests and module tests pass.
- 2026-12-19: Phase C done and checked headless (`--headless --fake-bridge --fake-aim`, `emberctl capture`): rail, app column, status row, controls and volume pill in place. Module 53 tests, host 205 tests pass.
- 2026-12-19: Phase D: All apps, Audio routing, System monitor and Files pages, checked headless. Module 57 tests, host 209 tests pass.
- 2026-12-19: Codex finished SteamVR in the worktree (uncommitted): default host 205 tests, `--features openvr` 219 tests pass here too. Needs headset checks.
- 2026-12-19: SteamVR plan handed to Codex (`codex exec`, workspace-write) in the worktree `../EmberVR-steamvr`, branch `steamvr-openvr`; plan in that worktree's `STEAMVR-PLAN.md`; Codex does not commit.
