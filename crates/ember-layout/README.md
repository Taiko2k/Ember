# ember-layout

Pure dashboard layout logic for Ember. No I/O, no GPU, no clock. Builds for native and `wasm32-unknown-unknown`
(deps: `glam` with `serde`, `serde`). Every public type is `Serialize + Deserialize`, so `LayoutState` can be handed
across a hot module reload.

Units: metres in stage space (x right, y up, -z forward); window rectangles are GNOME logical px on the virtual monitor
(origin top-left, y down). A panel's local frame has +z towards the viewer.

## The extension / VR split

| Concern | Who | Where |
|---|---|---|
| Tiling windows on the virtual monitor (gaps 16 px, column width, 10% widening for two, `min(n,3)` columns, default tile size, row height, shelf, stream size, centring in the row) | **Extension** | consumed as-is through `ExtLayout` |
| Window mode caps (Single keeps newest, Split keeps first + newest), evicting tiles | Extension | `WindowMode`/`ModeSwitcher` only send and mirror the value |
| Custom sizes (kept until hide), clamping to `limits`, undoing maximize/fullscreen, pending launch joins, which new windows join | Extension | VR mirrors them in `DashboardState` for prediction only |
| Popup list and (maybe null) parent | Extension | VR resolves null/unknown parents (`resolve_popup_parent`) |
| Metres per px (1.6 m / base logical width x window-scale), flat vs curved (3+ tiles), cylinder about the head, tile pose and size | **VR** | `place` |
| Window area bottom fixed so windows grow upward/away from the launcher | VR | `place` |
| Popup panels attached to every visible instance of the parent (tile, dock, detached), 1 cm / 3 mm in front | VR | `place` |
| Docked copies (16 cm longer side x dock scale, stack from 5 cm up), detached poses (stage space), default in front of head | VR | `place`, `PinState` |
| Ray hit -> panel -> virtual-monitor logical px (for `PointerMotion`) | VR | `Placement::hit_test`, `Panel::hit` |
| Occluder quads for the laser layer | VR | `Placement::occluders` |
| Resize grip: which edge/corner a laser maps to, preview, release size | VR (sends `ResizeWindow`) | `resize_hit`, `resize_preview` |
| Window buttons positions and picking | VR | `window_buttons`, `pick_button` |
| Mover swing, distance stick, sliders | VR | `Anchor::begin_swing/swing`, `*_distance_step`, `quantize_window_scale` |
| Window state machine | Extension owns, VR mirrors | `state.rs` |

## API sketch

```rust
let mut st = LayoutState::new(Anchor::at_open(head_pos, Anchor::yaw_of(head_rot), 1.2));
// each LayoutChanged (or every frame with the latest one):
let placement = st.update(&ext_layout, &wrists);          // reconciles state, returns panels
for p in &placement.panels { /* draw p.pose, p.size, crop p.source from the stream */ }
if let Some((id, hit)) = placement.hit_test(&Ray::new(hand, dir)) {
    // hit.px -> PointerMotion(x, y); hit.local -> resize_hit / pick_button
}
let solid = placement.occluders();                         // laser layer
let cmds = st.dashboard.apply(DashEvent::ToggleOverlay);   // -> Command (D-Bus calls)
```

* `ext` – serde types for the layout JSON (`ExtLayout`, `ExtTile`, `ExtPopup`, `ExtPinned`, `PinMode`, `ExtLimits`).
* `place` – `Anchor`, `LayoutSettings`, `PinState`, `Wrists`, `Panel`, `PanelId`/`Instance`, `Placement`, `place()`,
  `default_detached_pose`, `facing_head_pose`, dock helpers.
* `interact` – `Edges`, `resize_hit`, `resize_preview`, `is_tap`, `glow_outline`, `ButtonKind`, `window_buttons`,
  `pick_button`, sliders, `WindowMode`, `ModeSwitcher`, stick functions, `SphereDrag` (mover and detached move).
* `state` – `WindowState`, `WindowEvent`, `transition()` (pure table), `DashboardState` (`apply`, `reconcile`),
  `Command` (names match DBUS.md methods), `DashEvent`.
* `spec` – every number with its FEATURES/PLAN item.

## Geometry rules

* Anchor frame: the anchor is `distance` (default 1.2 m, 0.60-1.90) in front of the head, yaw only; the mover adds pitch
  (+-65 deg), never roll. Main area centre = anchor + (0, 0.08, -0.35). The head is at (0, 0, distance) in anchor space.
* Tile centre: x from the tile's centre minus the centre of the tiles' bounding box (grows equally left and right), y from
  the row bottom (fixed) up, both x `mpp`. `mpp = 1.6 / base_logical_width x window_scale`, with the base fixed at open
  so a widened stream never changes sizes.
* Flat (1-2 tiles): z = -0.35 in anchor space. Curved (3+): cylinder about the head, radius = distance + 0.35 (1.55 m at
  defaults); tile angle = arc offset / radius; each quad faces the head (normal horizontal). Arc length is kept per tile.
  `curve_max_half_angle` (2.0 rad) is only a safety clamp (open question in PLAN 8).
* Popups: parent offset in the parent's plane, 10 mm in front (3 mm on docks); the hit px stays in monitor space.
* Rounded corners: radius = min(3.5% of shorter side, 24 source px / GNOME scale) x mpp.

## Unsure about the split or spec (assumptions made)

1. Anchor distance: PLAN 6.4 says 1.2 m, FEATURES 1.3 still says 1 m and 2.4 "1.35 m from the head by default"
   (1.0 + 0.35). Code uses 1.2 (so the curve radius is 1.55 m); `ANCHOR_DISTANCE_DEFAULT` is the one place to change.
2. Dock slider pill height is not specified; `DOCK_SLIDER_HEIGHT = 0.035` is assumed (affects stack spacing).
3. Unlock and mover button vertical offset below the bottom edge is not given; assumed 18 mm like the dock buttons.
4. Close button "4 mm in from the right edge": taken as the button centre.
5. Send-back button clearance (4 mm) and the watch-plane convention (outer side = -x on the left wrist) are assumed.
6. Whether the "stream scaled down while renegotiating" case needs VR compensation: not handled; VR trusts the reported
   rects (they are in the same space as the crop).
7. Tile `pinned` entry rects (shelf) are used for docked/detached crops; for `tile: true` they are assumed identical in size
   to the tile.
8. Docked window that is also a tile: Hide/HideAll move it to the shelf (not the desktop), per DBUS `HideAll`. Launcher
   `ActivateItem` on such a window is ambiguous in the docs.
9. Docked copies below 0.3 opacity take no input but still occlude while visible (assumed).
10. Not covered here (other areas of FEATURES 2/4/6): click freeze, cursor ownership, scrolling, dock/undock animations,
    stray laser, glow drawing. The launcher/keyboard panels' own placement (FEATURES 3.x) is also not here.
