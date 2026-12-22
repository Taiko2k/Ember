# Plan: SteamVR (OpenVR overlay) backend for ember-host

For a coding agent working in this git worktree (branch `steamvr-openvr`), without the planning conversation. Monado (OpenXR + `XR_EXTX_overlay`) stays the primary target and its behaviour must not change. This file is a working document: tick items off and note decisions as you go; it is not meant to be merged as is.

---

## 0. Rules (read first)

1. **Independence rule (CLAUDE.md).** All code is original. Work only from: `CONCEPT/`; Valve's public OpenVR SDK headers (`openvr.h`, `openvr_capi.h`, BSD-3-Clause, installed at `/usr/include/openvr/` by the distribution's `openvr` package); Valve's OpenVR wiki/docs (Vulkan page, SteamVR Input / action manifest page); crate docs on docs.rs. **Do not open, read or paraphrase** GPL or otherwise incompatible overlay projects (e.g. wlx-overlay-s, OVR Advanced Settings — a copy may be installed under the Steam library, do not look inside — OpenVR-InputEmulator, xrizer, OpenComposite). MIT crates such as `openvr_sys` may be used as dependencies under their licence; do not copy example code from other people's apps.
2. **Never stop or restart a monado-service or SteamVR (vrserver, vrcompositor, vrmonitor) you did not start.** Detection code must not start SteamVR either (see 4.2).
3. **Privacy:** nothing personal in the repo: no personal data, absolute home paths, logs, screenshots, eye captures, tokens. Use `$HOME` / XDG variables in code and docs.
4. **User files only under XDG paths:** generated OpenVR manifests → `$XDG_DATA_HOME/ember/openvr/`; settings → `$XDG_CONFIG_HOME/ember/`; logs/state → `$XDG_STATE_HOME/ember/` (the existing log tee stays as is); throwaway → `$XDG_CACHE_HOME/ember/` or `$XDG_RUNTIME_DIR`.
5. **A large UI rewrite is running in parallel on `main`** in `crates/ember-host/src/panels/`, `crates/ember-ui/`, `crates/ember-host/modules/dashboard`, `crates/ember-layout` (window layout rules) and the GNOME extension. Do not edit those paths. Keep OpenVR work in new modules; keep edits to shared files (`app.rs`, `config.rs`, `xr/swapchain.rs`, `gfx/device.rs`, `games/mod.rs`, `main.rs`, `Cargo.toml`) small and mechanical; do not reformat them. Keep the Phase 1 refactor separable from the rest so it rebases easily.
6. **Do not commit.** Leave all changes in this worktree's working tree; the user reviews and commits. Do not push.

---

## 1. How Ember runs today (what is OpenXR/Monado-specific)

The frame loop is one function, `run_inner` in `crates/ember-host/src/app.rs` (~3200 lines). The runtime is held in `xrc: Option<XrCtx>` (`None` = `--headless`). Runtime-specific touch points:

| Concern | Where | Today |
|---|---|---|
| Instance, system, extensions | `app.rs::create_xr_parts`, `xr/instance.rs` (`create_instance`, `wait_for_system`), `xr/info.rs` | Requires `XR_KHR_vulkan_enable2` + `XR_EXTX_overlay`; uses depth, cylinder, generic controller, `XR_MNDX_system_buttons` when present |
| Vulkan device | `gfx/device.rs::VkContext::new(xr, system)` (via `xrCreateVulkanInstanceKHR`/`DeviceKHR`), `VkContext::standalone()` for headless | Device extensions for dmabuf import; single graphics queue |
| Session | `xr/instance.rs::create_overlay_session`, `app.rs::attach_session` | Overlay session (placement 0), STAGE→LOCAL_FLOOR→LOCAL space + VIEW space |
| Session events | `app.rs` ~716-750 | READY/STOPPING/EXITING; `MainSessionVisibilityChangedEXTX` → env Home vs OverGame + `Event::OverGame` broadcast; interaction profile changes |
| Frame pacing | `app.rs` ~764 | `waiter.wait()` + `stream.begin()` → predicted display time, should_render, period |
| Views / head | `app.rs` ~791 | `locate_views`, `view_space.locate` |
| Swapchains | `xr/swapchain.rs` (`Chain`, `Factory::{Xr, Local}`), `app.rs::fact()` | Every panel, window tile and env/laser projection owns a `Chain` |
| Composition layers | `xr/layers.rs` (`Layer::{Projection, Panel}`, `submit`, `for_composite`, `sort_back_to_front`), `app.rs::build_layers` | Env projection + depth, quads/cylinders (cylinder pose = panel pos + rot·Z·r, `central_angle = width / r`), lasers projection (premultiplied) |
| Input | `input/actions.rs` (`Input`, `InputEvent`, `HandState`, per-profile bindings) | aim pose, trigger, select, menu/system, B/Y, A/X, grip, stick, haptic action |
| Haptics | `haptics.rs` (runtime-neutral queue) + `Input::pulse` (OpenXR), called from `app.rs` ~2219 | |
| Toggle | `app.rs` ~850-900: `InputEvent::Menu` → `screenshot.rs` sys_button (short press toggles, hold = screenshot), + stdin | |
| Play space, input blocking | `input/monado.rs` (`PlaySpace`, libmonado via dlopen), `input/block.rs` (`BlockMachine` pure, `BlockWorker` libmonado) | |
| Running games | `games/mod.rs` (`Games::start`, libmonado client poller), `games/matching.rs`, `games/procs.rs`, `games/steam.rs` (mostly runtime-neutral: /proc + Steam library) | |
| Math types | `xr/math.rs`, `xr/surface.rs`; `xr::View`, `xr::Posef`, `xr::Fovf`, `xr::Time` used as plain value types throughout `app.rs` | |

Already runtime-neutral, reuse unchanged: hit testing (`xr/surface.rs::ray_hit`, `mpanels.hit`, `win_panels`), pointer holds and gestures (`input/pointer.rs`, `input/gestures.rs`), `haptics.rs` queueing, `BlockMachine`, `screenshot.rs` + `CaptureEyes` (composite from `layers::for_composite`), modules, bridge, capture, panels.

Check the line numbers yourself; they are approximate.

---

## 2. Runtime abstraction (Phase 1, no behaviour change on Monado)

### 2.1 Enum backend, not a `dyn` trait

`Factory<'a>` borrows the session and `Layer<'a>` borrows chains, so `dyn` is awkward. Use static dispatch through an enum. **Move the OpenXR code out of `app.rs`, do not rewrite it.**

New module `crates/ember-host/src/runtime/`:

```
runtime/mod.rs          enum Runtime { OpenXr(xr_backend::XrRuntime), #[cfg(feature="openvr")] OpenVr(crate::openvr::VrRuntime) }
                        shared types: FrameInfo, RtEvent, Caps, RuntimeKind
runtime/xr_backend.rs   XrCtx + PartialXr + create_xr_parts + attach_session + event pump + frame begin
                        + views/head + input sync + pulse + submit, moved verbatim from app.rs
runtime/select.rs       pure auto-detect decision (testable), see 4.2
```

`app.rs` keeps `rt: Option<Runtime>` (`None` still = `--headless`); each `xrc` use becomes one method call:

```rust
pub struct Caps { pub cylinder: bool, pub depth: bool, pub projection_layers: bool,
                  pub playspace: bool, pub libmonado: bool, pub system_button: bool }
pub struct FrameInfo { pub time: xr::Time, pub should_render: bool, pub period_ms: f32 }
pub enum RtEvent { Running(bool), Focused(bool), OverGame(bool), ProfilesChanged { force_log: bool }, Exit, Toggle(String) }

impl Runtime {
  pub fn caps(&self) -> Caps;
  pub fn kind(&self) -> RuntimeKind;
  pub fn formats_and_eye(&self) -> Result<(vk::Format, vk::Format, vk::Extent2D)>;
  pub fn factory(&self) -> Factory<'_>;                                   // replaces fact()
  pub fn poll_events(&mut self, out: &mut Vec<RtEvent>) -> Result<()>;
  pub fn periodic(&mut self, running: bool);                              // profile refresh (2 s)
  pub fn begin_frame(&mut self) -> Result<FrameInfo>;
  pub fn views(&self, f: &FrameInfo) -> Result<[xr::View; 2]>;
  pub fn head(&self, f: &FrameInfo) -> Option<(Vec3, Quat)>;
  pub fn sync_input(&mut self, f: &FrameInfo, ev: &mut Vec<InputEvent>) -> Result<[HandState; 2]>;
  pub fn pulse(&mut self, hand: usize, strength: f32, ms: u32);
  pub fn set_input_block(&mut self, on: bool);   // OpenXR: no-op (libmonado BlockWorker stays as is)
  pub fn submit(&mut self, vkc: &VkContext, f: &FrameInfo, views: &[xr::View; 2], layers: &[Layer]) -> Result<()>;
  pub fn request_exit(&mut self) -> Result<()>;
}
```

- The `app.rs` event match becomes a match over `RtEvent` with the same side effects and log lines (`env.set_mode`, `modules.broadcast(Topic::Overlay, Event::OverGame(..))`, session begin/end inside the backend, `app.rs` only sees `Running(bool)`).
- Keep `xr::View/Posef/Fovf/Time` as the shared value types (the `openxr` crate stays a hard dependency), so panel and screenshot code is untouched. `InputEvent`/`HandState` stay in `input/actions.rs`; `Layer` stays in `xr/layers.rs` and the OpenVR backend consumes the same `&[Layer]`, so `build_layers`, `sort_back_to_front`, `CaptureEyes` and screenshots work on both runtimes.
- Gate libmonado users on `caps().libmonado` instead of `xrc.is_some() && !args.direct` (`PlaySpace::connect`, `BlockWorker::spawn`, `Games::start`). `can_curve` becomes `rt.as_ref().is_none_or(|r| r.caps().cylinder)`.

**Phase 1 acceptance:** `cargo build` + `cargo test -p ember-host` pass without the feature; `--headless --fake-bridge --fake-aim` runs and `emberctl stats/context/capture` give the same structure as before (compare layer counts; captures go to `$XDG_CACHE_HOME/ember/`, never the repo); the `app.rs` diff is limited to `xrc` sites plus removed functions. Headset check on Monado is for the user: toggle, game overlay mode, lasers, haptics, play-space grab, games sub-dock, input blocking unchanged.

### 2.2 Small shared-file changes needed later

- `xr/swapchain.rs`: add `Factory::OpenVr`, which creates a local image like `Local` with usage `COLOR_ATTACHMENT | SAMPLED | TRANSFER_SRC`, one image per chain (3.4). Add `pub generation: u64`, incremented in `release()`, so the submitter knows a chain was redrawn. `raw()` returns NULL for it. Panels call `Chain::new(&factory, ...)` without matching on the variant (check with `grep -rn "Factory::" src/`).
- `gfx/device.rs`: factor `standalone()`'s body into `VkContext::custom(req: DeviceReq)` with `DeviceReq { extra_instance_exts, pick: PhysicalPick, extra_device_exts }`; `standalone()` calls it with defaults; `VkContext::new` (XR path) stays untouched.

---

## 3. OpenVR backend design

Everything in `crates/ember-host/src/openvr/` behind `#[cfg(feature = "openvr")]`; FFI in a new crate `crates/ember-openvr-sys` (4.1).

```
openvr/mod.rs        VrRuntime (the Runtime methods), init/shutdown, Drop
openvr/api.rs        thin wrapper over the C function tables (System, Overlay, Input, Applications, Compositor queries)
                     + `trait OverlayApi` (the subset overlays.rs uses) so it can be faked in tests
openvr/math.rs       HmdMatrix34 <-> glam, panel -> overlay transform/curvature/texel aspect/bounds, eye FOV from GetProjectionRaw
openvr/overlays.rs   overlay pool: Layer::Panel -> overlay handle, diffing, sort order, texture submission
openvr/lasers.rs     laser + ring overlays per hand
openvr/input.rs      SteamVR Input: action manifest, handles, UpdateActionState -> InputEvent/HandState, haptics, priority
openvr/manifest.rs   embedded actions.json / bindings / vrmanifest, written to $XDG_DATA_HOME/ember/openvr/
openvr/games.rs      scene-app source for the games sub-dock
openvr/dashboard.rs  the SteamVR dashboard tab (toggle entry point)
crates/ember-host/openvr/actions.json, bindings_*.json   (the vrmanifest is generated in code)
```

### 3.1 Init

1. Detection already chose OpenVR (4.2). `dlopen` `libopenvr_api.so` (search `EMBER_OPENVR_LIB`, the system lib dir, then SteamVR's `bin/linux64` built from `$HOME`/XDG at runtime, never hard-coded); fail clearly if missing. Log `VR_GetRuntimePath`; warn if the runtime path isn't SteamVR (e.g. a translation layer pointing at Monado).
2. `VR_InitInternal2(&err, EVRApplicationType_VRApplication_Overlay, null)`; get function tables with `VR_GetGenericInterface("FnTable:IVRSystem_0xx")` etc. for IVRSystem, IVROverlay, IVRInput, IVRApplications, IVRCompositor, using the version-string constants from the header. Keep the init token.
3. Register: write manifests (3.6), `IVRApplications::AddApplicationManifest(path, bTemporary = true)` (no persistent SteamVR config change), `IdentifyApplication(getpid(), "org.ember.host")`.
4. Input: `IVRInput::SetActionManifestPath(abs path)` before the first `UpdateActionState` / `PollNextEvent`.
5. Vulkan: instance extensions from `IVRCompositor::GetVulkanInstanceExtensionsRequired`; create the instance with `VkContext::custom`, pick the physical device with `IVRSystem::GetOutputDevice(&dev, TextureType_Vulkan, instance)`; device extensions from `GetVulkanDeviceExtensionsRequired(pd)` merged with `DMABUF_DEVICE_EXTENSIONS` (dedup). Keep Vulkan 1.3, dynamic rendering, sync2 and multiview as `standalone()` requests. If the compositor interface isn't available to an overlay app, fall back to `standalone()` selection (match by device UUID if possible) and log it.
6. Formats: colour `R8G8B8A8_SRGB`, depth `D32_SFLOAT` (local only); eye extent from `IVRSystem::GetRecommendedRenderTargetSize`.
7. Caps: `{cylinder: true, depth: false, projection_layers: false, playspace: false, libmonado: false, system_button: false}`.
8. Shutdown (`Drop`): destroy overlays → `VR_ShutdownInternal` → Vulkan teardown (after OpenVR shutdown, per Valve's Vulkan notes). On `VREvent_Quit`: `IVRSystem::AcknowledgeQuit_Exiting()`, emit `RtEvent::Exit`, leave the loop like `EXITING` does today.

### 3.2 Frame pacing, views, head

- `begin_frame`: `IVROverlay::WaitFrameSync(timeout_ms = ceil(1000/refresh) + 5)`; on timeout return `should_render = false` and keep looping (modules and bridge still tick). `period_ms = 1000 / Prop_DisplayFrequency_Float`. `time` is an `xr::Time` from a monotonic clock (stats/dev only).
- Prediction: `secs_to_photons = period - GetTimeSinceLastVsync() + Prop_SecondsFromVsyncToPhotons_Float`, clamped to 0..0.05. Head: `GetDeviceToAbsoluteTrackingPose(TrackingUniverseStanding, secs_to_photons, ..)`, index 0 when valid.
- Views per eye: `pose = head · GetEyeToHeadTransform(eye)`; fov from `GetProjectionRaw(eye, &l, &r, &t, &b)`: `angle_left = atan(l)`, `angle_right = atan(r)`, `angle_up = atan(-t)`, `angle_down = atan(-b)` — verify the sign convention with a unit test (keep the conversion in `openvr/math.rs`). Views are only used for the eye midpoint, `px_per_tan`, glass lighting and `CaptureEyes`; nothing is submitted per eye.
- Universe: Standing everywhere (Ember's anchor maths assumes y = 0 at the floor, like STAGE).

### 3.3 Panels → overlays

**One world overlay per `Layer::Panel`** (window tile, popup, module panel), not a composited texture: keeps text sharpness, per-panel resolution and redraw-on-change, maps 1:1 to the existing chains, and SteamVR supports per-overlay curvature. Limit `k_unMaxOverlayCount` (128): above ~120 per frame, log and drop the farthest.

- Identity: key overlays by `chain.images[0].as_raw()` (stable for the panel's life). Overlay key `org.ember.host.p<hex>`. Pool entry `{handle, last_generation, last_params, seen_frame}`.
- Per frame in `submit(layers)` (already back-to-front):
  1. Skip `Layer::Projection` (3.5).
  2. For each `Panel { chain, used, pos, rot, size, radius }` at index i:
     - Create if new: `SetOverlayInputMethod(None)` (Ember does its own hit testing, 3.7); `SetOverlayFlag(IsPremultiplied, true)`; `HideLaserIntersection` and `NoDashboardTab` true; `SetOverlayTextureColorSpace(Auto)` (check on the headset whether sRGB needs `Gamma`).
     - `math::panel_to_overlay(pos, rot, size, radius, used, extent)` (pure): `width_m = size.0` (arc length when curved); `curvature = if radius > 0 { size.0 / (2π·radius) } else { 0 }` (per the header comment); transform = `HmdMatrix34` from `(pos, rot)` — Ember's `pos` is the panel centre on the surface; verify on the headset that SteamVR's curvature bends the same way as Ember's `surface::point` (concave towards the viewer) and fix only in `math.rs` if not; `bounds = {0, 0, used.0/extent.w, used.1/extent.h}` (check the v orientation with the test pattern); `texel_aspect = (size.0/used.0) / (size.1/used.1)`.
     - Call `Set*` only when params changed (epsilon compare).
     - `SetOverlaySortOrder(handle, BASE_PANELS + i)`.
     - Submit the texture if `chain.generation != last_generation` (3.4). `ShowOverlay` if hidden.
  3. Overlays not seen this frame: `HideOverlay`; destroy after 10 s unseen or when their chain is gone.
  4. Dashboard hidden over a game (zero layers): hide all, destroy nothing (FEATURES 1.6 "hiding keeps everything live").
- Testability: write against `trait OverlayApi`; a `RecordingOverlayApi` in tests asserts the call sequence over several frames (create once; no re-`Set*` for unchanged params; hide on toggle-off; destroy after timeout; sort order follows `sort_back_to_front`; texture only on generation change).

### 3.4 Vulkan texture submission

- `SetOverlayTexture(handle, &Texture_t{ handle: &VRVulkanTextureData_t, eType: TextureType_Vulkan, eColorSpace: Auto })` with image, device, physical device, instance, queue, queue family, width/height = `chain.extent` (bounds select `used`), format `as_raw() as u32`, sample count 1.
- SteamVR copies the image on **the queue we pass** (Valve's Vulkan wiki): one image per chain is enough; call `SetOverlayTexture` **after** this frame's `vkQueueSubmit` (and after the ember-ui renderer's own submits on the same thread); never touch the queue from another thread during the call.
- Layout: images must be `TRANSFER_SRC_OPTIMAL` when handed over. Before the texture calls, record/submit a small command buffer transitioning every chain redrawn this frame from its producer's final layout to `TRANSFER_SRC_OPTIMAL`. Audit producers' final layouts first (window tiles in `gfx/filter.rs`; module panels/icons via `gfx/ui.rs`, read-only). If a producer can't start from `UNDEFINED`/`TRANSFER_SRC`, copy into a dedicated export image rather than changing panel code. Vulkan validation must stay at 0 errors (`VALIDATION_ERRORS` is logged at exit).
- Sync: the existing one-frame-in-flight fence covers reuse, since the copy is queued before the next frame's submit.

### 3.5 Lasers, rings, env, orb

- Env (sky/floor): an overlay app cannot submit eye textures and SteamVR always has something behind Ember. On OpenVR report `OverGame(true)` once at start (env never drawn, hidden = nothing drawn, glass gets the neutral lighting map). Document as a known difference.
- Lasers (`openvr/lasers.rs`): one overlay per hand, a thin quad ~3 mm wide, length = hit distance or `LASER_NO_HIT_M`; a tiny premultiplied gradient texture made once on the CPU (local `GpuImage`); colour via `SetOverlayColor` with the existing laser colour constants (move to a shared const if needed, `app.rs` constants only). Pose from a pure `laser_quad(origin, dir, len, eye_mid) -> (pos, rot)` with tests (long axis = ray, normal = component of (eye − midpoint) orthogonal to the ray, centre = origin + dir·len/2), set with `SetOverlayTransformAbsolute` using this frame's aim pose (the same pose the hit was computed with).
- Ring: one overlay per hand at the hit point, 1 mm towards the viewer along the panel normal, `RING_RADIUS_MM`; states via `SetOverlayColor` on a white ring texture.
- Sort order: panels `BASE_PANELS + i`, lasers `+1000`, rings `+1001`. Known difference: lasers are not depth-occluded by nearer panels.
- Data source: expose the per-hand `(origin, dir, len, colour, ring)` that `app.rs` already computes for the laser pass as a small struct passed to `Runtime::submit`. The laser projection can still render into a local chain for `CaptureEyes`/screenshots.
- Orb: disabled on OpenVR in the first iteration (`orb = None` with a log line); later a stereo side-by-side overlay.

### 3.6 Manifests and packaging

Original JSON written from Valve's SteamVR Input docs, in `crates/ember-host/openvr/`:
- `actions.json`: action set `/actions/ember`; actions mirroring the OpenXR `Kind`s: `aim` (pose), `trigger` (vector1), `select` (boolean, A/X), `back` (boolean, B/Y), `abutton` (boolean), `grip` (vector1), `stick` (vector2), `toggle` (boolean), `haptic` (vibration); `default_bindings` for `knuckles`, `oculus_touch`, `vive_controller`, `holographic_controller`, `generic`; `localization` en_US.
- `bindings_<controller>.json`: aim → `/user/hand/*/pose/tip`; the rest → same physical inputs as `input/actions.rs` `PROFILES`.
- Toggle default binding (the system button belongs to the SteamVR dashboard): Index right thumbstick click; Touch left menu; Vive left application_menu; WMR left menu. Users can rebind in SteamVR's binding UI.
- `ember.vrmanifest` generated at runtime (`binary_path_linux` must be absolute, from `std::env::current_exe()`): `app_key "org.ember.host"`, `launch_type "binary"`, `is_dashboard_overlay true`, `action_manifest_path` → the written `actions.json`, `strings.en_us.name "Ember"`.
- Written with `include_str!` to `$XDG_DATA_HOME/ember/openvr/` at startup only when content differs (temp file in the same dir + rename).
- Never call `AddApplicationManifest(.., false)`, `SetApplicationAutoLaunch` or other persistent SteamVR config changes by default.
- Tests: all JSON parses; every action a binding references exists; every OpenXR `Kind` has an OpenVR action; the generated vrmanifest contains no home path except the runtime `current_exe` (test with a fake path).

### 3.7 Input

- Handles: `GetActionSetHandle("/actions/ember")`, `GetActionHandle` per action, `GetInputSourceHandle("/user/hand/left"|"/user/hand/right")`.
- Per frame `UpdateActionState(&[VRActiveActionSet_t{ set, restrict: 0, secondary: 0, nPriority }])`, `nPriority = k_nActionSetOverlayGlobalPriorityMin` while input blocking is wanted, else 0 (per the header this disables the scene app's inputs on the same sources; replaces libmonado IO blocks). `set_input_block(on)` is driven by the existing pure `BlockMachine` decision: when `caps().libmonado` is false, `app.rs` calls `rt.set_input_block(wish)` instead of `block_worker.send(..)` — the only change at that site.
- Per hand (restricted to that hand's source): select = digital `select` OR the analog trigger through the existing `trigger_step` (`TRIGGER_PRESS`/`RELEASE`); `back`, `abutton`, `toggle` from `bChanged`; grip through `grip_step` + `WINDOW_GRIP_PRESS`; stick; aim from `GetPoseActionDataForNextFrame(aim, Standing, ..)` → `xr::Posef`. Emit the same `InputEvent`s and log lines. Route `toggle` as `InputEvent::Menu{hand, pressed}` so the existing sys_button machine (short press toggles, 0.8 s hold = screenshot) is reused unchanged.
- Laser pointing: compute intersections ourselves with overlay mouse events off (`InputMethod_None`) — Ember's hit logic (curved rows, popups, occluders, module panels, resize grips, holds, two hands, one pointer owner, gestures) is runtime-neutral and tested.
- Focus: `focused = !IVROverlay::IsDashboardVisible()`; react to `VREvent_DashboardActivated/Deactivated` with `RtEvent::Focused`. `bActive == false` = no state.
- Haptics: `TriggerHapticVibrationAction(haptic, 0.0, ms/1000, frequency, strength, hand_source)` with a named const frequency (e.g. 160 Hz, tune on the headset). `haptics.rs` unchanged.

### 3.8 Toggle and the SteamVR dashboard tab

- `CreateDashboardOverlay("org.ember.host.dashboard", "Ember", &main, &thumb)`; thumbnail via `SetOverlayFromFile` with a runtime-resolved icon path, or `SetOverlayRaw` from a small embedded PNG; main shows a small static texture ("Ember is open in your space").
- When `IsActiveDashboardOverlay(main)` turns true (dashboard events / `PollNextOverlayEvent(main)`), emit `Toggle("SteamVR dashboard tab")` once if Ember is hidden.
- Toggle sources on SteamVR: the `toggle` action, the dashboard tab, stdin Enter and `emberctl` (unchanged). FEATURES 1.2 (starts hidden) and 1.3 (yaw-only placement on open) are unchanged.

### 3.9 Running games

Minimal refactor of `games/mod.rs`: `trait SessionSource: Send { fn poll(&mut self) -> Result<Vec<SourceSession>> }` with `SourceSession { id: u32, name: String, state: &'static str, pid: Option<i32> }`; `MonadoSource` wraps the existing libmonado code (a move); `Games::start_with(Box<dyn SessionSource>)`, keeping `start()` as the Monado default. With a known pid, matching skips the /proc runtime-library search and goes to `procs::resolve_app_id` + `steam.rs`.

OpenVR source: the frame thread polls once a second (the C API isn't documented as thread-safe): `IVRApplications::GetCurrentSceneProcessId()`, `GetSceneApplicationState()`, and with pid ≠ 0 `GetApplicationKeyByProcessId` + `GetApplicationPropertyString(key, VRApplicationProperty_Name_String)`; send `(pid, key, name, state)` over a channel to a `ChannelSource`. id = pid; state "focused" when Running and the SteamVR dashboard isn't visible, else "visible". Exclude SteamVR's own scene apps (SteamVR Home, keys starting `openvr.` or `system.`, Ember itself). `games.quit` keeps its safety checks; add `vrserver`, `vrcompositor`, `vrmonitor`, `vrstartup`, `steam` to a unit-tested never-kill list.

### 3.10 Play-space move

libmonado-only. On OpenVR `caps().playspace = false`: the gesture logs "play-space move is not available on SteamVR" (the `playspace == None` path exists). ChaperoneSetup-based moving changes the user's SteamVR room setup: **out of scope**.

---

## 4. Bindings, runtime selection, config, features

### 4.1 Rust bindings

| Option | Licence | Notes |
|---|---|---|
| `openvr` 0.9 | MIT | High-level; likely lacks IVROverlay curvature/`WaitFrameSync`/Vulkan `SetOverlayTexture` and IVRInput — check docs.rs |
| `openvr_sys` 2.x | MIT | Raw bindgen; builds vendored OpenVR C++ (cmake, libclang); check SDK version |
| `ovr_overlay` | MIT/Apache | Stale; don't use |
| **Own bindgen of `openvr_capi.h` (BSD-3)** | BSD-3 header | **Chosen** |

- New crate `crates/ember-openvr-sys`. `tools/gen-openvr-bindings.sh` runs the `bindgen` CLI once on `openvr_capi.h` from `$OPENVR_INCLUDE_DIR` (default `/usr/include/openvr`), allowlisting only what is used (the `VR_IVR{System,Overlay,Input,Applications,Compositor}_FnTable` structs, `VR_InitInternal2`, `VR_ShutdownInternal`, `VR_GetGenericInterface`, `VR_IsInterfaceVersionValid`, `VR_GetVRInitErrorAsEnglishDescription`, `VR_GetRuntimePath`, needed enums/structs, version strings). Check the output in as `src/capi.rs`, with Valve's BSD-3 copyright/licence in `crates/ember-openvr-sys/LICENSE-openvr` and a header comment naming the SDK version. If the `bindgen` CLI is not installed and can't be installed in the sandbox, fall back to `openvr_sys` (below).
- No link-time dependency: load `libopenvr_api.so` with `libc::dlopen`/`dlsym` for the few `VR_*` exports (as `input/monado.rs` does for libmonado); all interface calls go through function tables. A `--features openvr` build still starts without SteamVR installed.
- Layout safety: keep bindgen's layout tests; mind `#pragma pack` on Linux; add explicit `size_of` asserts for `VREvent_t`, `TrackedDevicePose_t`, `VRVulkanTextureData_t`, `InputPoseActionData_t`, `InputDigitalActionData_t`, `InputAnalogActionData_t`, `VRActiveActionSet_t` against values from a one-off C++ `static_assert` check you run by hand (record the numbers; don't commit a C++ build step).
- Fallback: depend on `openvr_sys` (MIT) behind the same feature; note the C++ build requirement in the README.
- Record dependency and generated-file provenance in `crates/ember-openvr-sys/README.md`. Check the workspace licence in the root `LICENSE` / `Cargo.toml` and make sure BSD-3/MIT is compatible with it.

### 4.2 Runtime selection

- `--runtime auto|openxr|openvr` (default auto) in `config.rs` + `EMBER_RUNTIME` (flag wins); add to `USAGE`. `--headless` still means no runtime. No settings.toml key (settings UI belongs to the rewrite).
- Pure `runtime/select.rs::decide(facts) -> Result<RuntimeKind>`, `Facts { requested, feature_openvr, monado_socket, vrserver_running }`; `monado_socket` = `$XDG_RUNTIME_DIR/monado_comp_ipc` exists; `vrserver_running` = `/proc/*/comm == "vrserver"` owned by our uid (reuse `games/procs.rs` scanning).
  - auto: Monado socket → OpenXR (if SteamVR also runs, log a hint about `--runtime openvr`); else vrserver + feature → OpenVR; else vrserver without feature → error "built without the openvr feature"; else OpenXR (today's wait-for-HMD behaviour).
  - explicit `openvr` without vrserver → error "SteamVR is not running; start it first". Never call `VR_Init` then (it would launch SteamVR).
  - Unit-test every branch. Log the decision next to the startup banner in `app::run`.

### 4.3 Cargo feature

```toml
# crates/ember-host/Cargo.toml
[features]
openvr = ["dep:ember-openvr-sys"]
[dependencies]
ember-openvr-sys = { path = "../ember-openvr-sys", optional = true }
```

Add the crate to the workspace members; not default at first. `tools/build-host.sh`: accept `--openvr` to pass the feature. Commands that must pass: `cargo build -p ember-host`, `cargo build -p ember-host --features openvr`, `cargo test -p ember-host [--features openvr]`, `cargo test -p ember-openvr-sys`, `cargo clippy` for both.

### 4.4 Docs

- `crates/ember-host/README.md`: short "SteamVR (OpenVR overlay)" section: run commands, known differences (no env/sky, no play-space move, lasers not occluded, toggle binding instead of the system button, orb deferred), where manifests are written.
- `crates/ember-host/TESTING.md`: a SteamVR headset checklist.
- Do not edit `CONCEPT/` (it is the design source and is not tracked in git); propose wording in your final report instead.

---

## 5. Phases

Work through as many phases as you can, in order; each must build and pass tests before the next. Report clearly where you stopped.

### Phase 1: runtime abstraction (OpenXR only)
Section 2.1: move code verbatim, `runtime/select.rs` OpenXR-only, `--runtime` flag (`openvr` errors "not built" without the feature). Tests: existing `cargo test -p ember-host`, new `select.rs` tests, a `--headless --fake-bridge --fake-aim --seconds 5` run if the sandbox allows it (no Monado or GPU access may be available; say so if not). Done when there's no behaviour diff and the diff touches only `app.rs` (xrc sites + moved functions), `main.rs` (`mod runtime;`), `config.rs` and new files.

### Phase 2: FFI crate and bare OpenVR session
`ember-openvr-sys` (4.1), `openvr/mod.rs` init/shutdown, `VkContext::custom`, `Factory::OpenVr`, pacing, views, head, `VREvent_Quit`; `submit` ignores layers. Tests: bindgen layout/size asserts; `math.rs` tests (HmdMatrix34 round-trip, FOV from projection raw, prediction clamp); `select.rs` for openvr.

### Phase 3: panels as overlays, lasers, toggle
`overlays.rs` (pool, params, sort order, texture submission, layout transition), `lasers.rs`, `dashboard.rs`, env forced off with `OverGame(true)`, orb off. Tests: `RecordingOverlayApi` sequence tests; `panel_to_overlay` (curvature = width/(2πr), flat at r = 0, bounds, texel aspect); `laser_quad` orientation; transition planner (only chains with a new generation get transitions/textures).

### Phase 4: input, haptics, blocking
`manifest.rs` + JSON, `input.rs`, haptics, priority-based blocking, focus rule. Tests: manifest/bindings consistency, vrmanifest generator, pure action-data → `InputEvent` mapping with fabricated structs.

### Phase 5: games sub-dock and docs
`games/mod.rs` source refactor + `openvr/games.rs`, never-kill guard, README and TESTING.md sections. Tests: `SessionSource` mapping with fake pids/keys, never-kill guard; existing games tests unchanged.

Headset checks (SteamVR and Monado) are for the user afterwards; list them in TESTING.md rather than claiming them.

### Later / optional
Orb as a stereo SBS overlay; skip laser/env projection rendering on OpenVR except for captures; opt-in `emberctl steamvr-register`; play-space via ChaperoneSetup (needs design and consent); making `openvr` a default feature.

---

## 6. Risks

| Risk | Mitigation |
|---|---|
| Conflicts with the parallel UI rewrite in `app.rs` | Phase 1 as a mechanical, separable change; never touch panels, ember-ui, ember-layout, the dashboard module or the extension; keep OpenVR logic in `openvr/` |
| Curvature convention / facing differs from Ember's cylinder maths | All conversion in `openvr/math.rs`; verify with the test pattern; fix there only |
| `SetOverlayTexture` layout or sync errors | Submit first, then set textures on the same queue/thread; zero validation errors; fallback copy into an export image |
| Struct packing in `openvr_capi.h` on Linux | Size asserts against a one-off C++ check |
| No system button on SteamVR | Toggle action + dashboard tab + rebinding; document |
| No env/sky, lasers not occluded on SteamVR | Document; OverGame lighting |
| `VR_Init` launching SteamVR | Detect vrserver first; refuse otherwise |
| An OpenVR translation layer registered on a Monado system | auto prefers Monado when its socket exists; warn when the runtime path isn't SteamVR |
| SteamVR Vulkan / validation quirks | `EMBER_NO_VALIDATION=1` as today; log the selected GPU and match `GetOutputDevice` |
| `WaitFrameSync` stalls | Bounded timeout; modules/bridge keep ticking; count timeouts in stats |
| Input priority blocking differs from libmonado IO blocks | Headset check in a game |

## 7. Final report

When you stop, write a short report at the end of this file (section "Progress"): what is done per phase, test results (paste the summary lines), what is untested or needs a headset, any deviation from this plan and why, and open questions for the user.

## Progress

- [x] Phase 1. Moved OpenXR into the runtime enum, including profile refresh inside the backend, and added CLI/environment selection and capability gates. Workspace and host builds passed. Host tests, including the selection matrix, returned `test result: ok. 203 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 7.37s`. No hardware Vulkan device is exposed. The original host crashed on Lavapipe after pre-existing shader and image-view validation errors.
  - The refactored build also hit the Lavapipe crash, including a retry without validation or orb. The later headless comparison is described below.
- [x] Phase 2. Added opt-in generated SDK 2.18.4 bindings, dynamic loading with a second process check just before init, Vulkan requirements, local generations, frame pacing, views and quit. The flat header disables its global declarations, so dlsym signatures follow openvr.h. The C++ size assertions and bindgen checks passed. Both host builds passed. The standalone/custom device enables the shader demote feature when supported after the baseline validation finding. OpenXR device creation is unchanged.
  - Default host — `test result: ok. 203 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 7.36s`
  - OpenVR host — `test result: ok. 206 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 7.36s`
  - Sys — `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s`
- [x] Phase 3. Added retained overlays, dirty texture transitions, copy completion fence, laser and ring quads, tab, OverGame startup and orb suppression. The app supplies pointer geometry from hit testing. Both producers start from UNDEFINED and finish in COLOR_ATTACHMENT_OPTIMAL, restored by the capture compositor too. OpenVR skips the home lighting-map readback. The tab uses optional ab_glyph with Ember's embedded font. Both builds passed.
  - Default — `test result: ok. 203 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 7.36s`
  - OpenVR — `test result: ok. 211 passed; 0 failed; 3 ignored; 0 measured; 0 filtered out; finished in 7.36s`
  - Separate Lavapipe transfer/order test with validation (no SteamVR) — `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 213 filtered out; finished in 0.03s`
- [x] Phase 4. Added temporary app registration, embedded action manifest and five controller bindings, input edges, haptics, dashboard focus and block priority. Valve's SDK describes the global override as experimental. Rejected priorities fall back to zero. Both builds passed.
  - Default — `test result: ok. 203 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 7.36s`
  - OpenVR — `test result: ok. 215 passed; 0 failed; 3 ignored; 0 measured; 0 filtered out; finished in 7.36s`
- [x] Phase 5. Added Monado and SteamVR session sources, direct PID matching, the runtime process denylist and a fresh SteamVR scene check on quit. Updated host README and TESTING.md. Both builds, workspace build, host Clippy in both configurations and sys Clippy passed. Existing lint warnings remain. Bindings regenerate identically.
  - Default — `test result: ok. 205 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 7.36s`
  - OpenVR — `test result: ok. 219 passed; 0 failed; 3 ignored; 0 measured; 0 filtered out; finished in 7.35s`
  - Sys — `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s`
  - Vulkan test run separately with the Khronos layer loaded and zero errors — `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 221 filtered out; finished in 0.04s`

### Integration checks and differences

- The feature build refused explicit OpenVR with no vrserver. Headless mode ignored the requested backend. The CLI flag overrode the environment. This checkout lacked the assumed `emberctl toggle` command, so a small D-Bus request now routes it through the existing toggle logic. Verified hide and show on a private test bus.
- A fence after the runtime's queued copies protects images that can be retired before the next host submit. Several placeholder slots may share one icon chain. Such slots get separate overlay handles and a single layout transition. A weak reference handles Vulkan image handle reuse. OpenVR timeouts appear in stats only for that backend.
- Five-second headless fake-bridge and fake-aim runs on Lavapipe used temporary constant sky and grid bake shaders, with validation disabled. Original and feature builds matched on stats and context keys (27 and 13), layer count (2), and both 1280×1280 captures byte for byte. The dashboard was still compiling during those frames. Other runs on this software driver crashed intermittently in both builds. Full host validation on hardware remains outstanding.
- A longer comparison with the same overrides and `LP_NUM_THREADS=0` completed after a retry. Both runs loaded the dashboard WASM, reported three module panels and five layers, returned identical stats/context field sets and captured two 1280×1280 eyes. These runs used a private D-Bus session, isolated XDG folders and no voice or agent.

### Remaining headset checks and open questions

Neither runtime was started, stopped or exercised live. Follow [TESTING.md](crates/ember-host/TESTING.md#steamvr-headset-checks) for both runtimes. Check the actual SteamVR queue handoff and validation, colour, vertical orientation, curvature, input bindings, global blocking, haptics, game detection and shutdown. No real game was signalled. Window borders and close/minimize graphics that exist only in the local projection pass do not appear in the SteamVR overlays. Should those be separate overlays in a follow-up? Which controllers should get the first hardware binding checks?

Suggested CONCEPT wording — “Monado remains the primary runtime. On an already running SteamVR session, Ember can open as world overlays from a dashboard tab or a rebindable action. SteamVR supplies the background. Ember starts hidden, retains windows when hidden and places them by head yaw on open. The first version omits the orb and play-space movement. Pointer overlays draw above panels.”

All changes are uncommitted. The parallel UI paths and CONCEPT were left alone.
