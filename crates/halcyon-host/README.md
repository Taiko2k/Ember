# halcyon-host

The host of the Halcyon rewrite. It runs an XR_EXTX_overlay session on Monado and shows the GNOME
dashboard windows (one quad per window, flat for 1-2, curved for 3+, popups in front), the dock
(the `dashboard` wasm module, drawn by halcyon-ui), the environment (halcyon-env) and lasers, with
full pointer input on windows and module panels. It also offers a local dev control interface.
Design: `CONCEPT/PLAN.md` (3, 4, 6.3 to 6.6, 9, 12), `CONCEPT/FEATURES.md` (2, 3) and
`CONCEPT/DBUS.md`. Headset checks: [TESTING.md](TESTING.md).

## SteamVR (OpenVR overlay)

Build from the repository root. With SteamVR already running under the same user, run

```sh
tools/build-host.sh
target/host/release/halcyon-host
```

OpenVR support is built in by default (`tools/build-host.sh --no-openvr` leaves it out);
`libopenvr_api.so` is loaded only when SteamVR is picked. `--runtime auto` prefers a Monado socket, then a running
SteamVR server, and otherwise waits for OpenXR. Use `--runtime openxr` to force
OpenXR. The flag overrides `HALCYON_RUNTIME`. Headless mode skips both runtimes.
Set `HALCYON_OPENVR_LIB` if the system loader and standard Steam directories
cannot find `libopenvr_api.so`. The client needs the interfaces listed in the
[checked-in bindings](../halcyon-openvr-sys/README.md).

Halcyon opens in front of you, wherever you are by then. If it is already open, its dashboard tab brings it there.

Halcyon starts hidden on SteamVR. Select its dashboard tab and dismiss the SteamVR
dashboard, press Enter in the host terminal, or run `target/host/release/halcyonctl toggle`.
The system button stays with SteamVR. Rebind **Toggle Halcyon** in SteamVR Input
if the default is unsuitable. A short press toggles Halcyon. Holding for 0.8 seconds
takes a screenshot when the shortcut is enabled and Halcyon is visible.

| Controller | Toggle |
| --- | --- |
| Index, Touch | Right thumbstick click |
| Vive wand | Left application menu |
| Windows Mixed Reality | Left menu |

Registration lasts for this session, unless `tools/install-steamvr.py` has added Halcyon to
SteamVR's app list for good (`tools/uninstall.py` takes it out). Halcyon writes the application manifest,
actions and default bindings under `$XDG_DATA_HOME/halcyon/openvr/` (default
`$HOME/.local/share/halcyon/openvr/`). It leaves SteamVR autostart unchanged.
The game input block uses action-set priority for shared controls. Valve's SDK
requires **Experimental overlay input overrides** under SteamVR Developer settings
for this to take effect. Halcyon leaves that setting alone.

SteamVR supplies the background. Halcyon uses neutral glass lighting and skips its
sky, floor and play-space movement. Orbs are small panels that face the head there (`gfx/orb_flat.rs`; `HALCYON_FLAT_ORBS=1` shows them like that elsewhere, too). Each panel has its own overlay.
Lasers and rings draw over other panels. Slot outlines are small overlays,
ordered by distance. Projection-only button graphics are absent. Eye captures
show Halcyon's local composition and exclude the game and SteamVR dashboard. See the [headset checklist](TESTING.md#steamvr-headset-checks).

## Architecture

```
src/
  main.rs, config.rs, logging.rs   CLI (spike defaults), log tee to $XDG_RUNTIME_DIR/halcyon-host.log
  app.rs        setup, frame loop, teardown (one frame in flight)
  xr/           instance + overlay session, Chain (an XR swapchain or a local image for
                --headless), layers.rs (one layer list for both xrEndFrame and the debug
                composite), math.rs (projection, yaw placement)
  gfx/          device (through XR_KHR_vulkan_enable2), images, shaders.rs (runtime shaderc
                compile, override dir, last-good fallback), filter.rs (2-pass Mitchell),
                ui.rs (the halcyon-ui renderer + glass lighting map), icons.rs (XDG icon lookup
                for `app:` / `icon:` images), scene.rs (lasers layer), composite.rs (eyes)
  capture/      PipeWire dmabuf import + explicit sync (stream.rs, dmabuf.rs), one stream per window (feeds.rs),
                per-buffer cache (import.rs), Mutter RecordVirtual (mutter.rs)
  bridge/       org.halcyon.Bridge1 client: Hello/token, layout + items state, input worker
                (pointer, FocusWindow, TypeText, PressEnter), command worker for module calls,
                SetDashboardVisible on toggle; fake.rs = --fake-bridge (canned apps, emulated
                tiling, test texture)
  input/        actions.rs (bindings per profile), pointer.rs (holds 200/250 ms, 4 deg drag,
                optional One Euro), gestures.rs (B/Y recogniser -> actions), voice.rs (hook,
                logs only), monado.rs (play-space via libmonado, input blocking)
  panels/       placement.rs (window panels from the module's placement, hits -> monitor px,
                built-in halcyon-layout fallback), windows.rs (footprint quads per window panel,
                2 px border, hysteresis, occluders), module_panels.rs (exact-size sRGB
                swapchain per module panel, halcyon-ui render on change, hit test)
  modules/      wasmtime runtime: a worker per module, a loader thread, epoch CPU limit,
                swap/rollback/freeze, the retained output tree
  media/        media players over MPRIS (mod.rs: worker and `media.*` host calls; model.rs: metadata,
                which players get a bar; cover.rs: cover art) -> the `Media` bus signal
  context.rs    the state GetContext returns: lasers, gaze, windows, modules, env, recent actions
  dev/          org.halcyon.Dev (D-Bus);  stats.rs (HUD);  watch.rs (hot reload)
  bin/halcyonctl.rs
modules/dashboard  the dock + window placement (wasm, hot-reloadable; halcyon-ui + halcyon-layout)
modules/hello   example guest (wasm32-unknown-unknown): one panel, its colour changes on each click
shaders/        host GLSL (compiled at startup; this directory is the default override dir)
```

**Layers, back to front:**
1. Projection with sky and floor. Home mode only.
2. One quad per window and popup (tiles first, popups last).
3. One quad per module panel (the dock).
4. Projection with lasers and pointer rings. It uses premultiplied alpha and is depth-tested against window and panel rects drawn 0.5 mm behind them.

**Toggle (PLAN 3.6).** In Home, the toggle hides only the dashboard. In OverGame, hidden means zero layers are submitted. When the dashboard is shown again, the anchor is placed 1.2 m in front of the head, using yaw only.

**Gestures (PLAN 4).** The trigger and A/X give a left click with holds.

| Button | Gesture | Action |
|---|---|---|
| Right B | tap | right click, sent 350 ms after release |
| Right B | hold | dictation |
| Right B | double-tap and hold | talk to the chosen agent (or the one whose orb the laser is on) |
| Right B | double-tap on an orb | choose that agent |
| Left Y | on a window | right button down and up |
| Left Y | elsewhere, double-tap and hold | play-space grab |

**Voice, agent, orb, haptics.**
- `input/voice.rs`: the recogniser's dictate / agent start and stop drive halcyon-voice (its worker thread loads the models while the first dictation is being spoken, and frees them after 5 minutes without one; `--voice-unload SECS`, 0 loads them at the start and keeps them). A job keeps the target and the context snapshot from the B press. Final text: a window target gets `FocusWindow` then `TypeText`; module panels take no text, so the widget says "Not typed"; the agent target sends it to the agent. While recording, A cancels (the A press does not click through). `--fake-voice` is a scripted recogniser.
- `agent/`: a headless coding agent as a child process in the repo, one conversation kept across requests. The settings page picks the backend (`agent_backend` in settings.toml; `--agent codex|claude|gemini|qwen|local` for one session; default codex); switching ends the old process and starts a new conversation. All backends map onto one event type (`event.rs`), so `mod.rs` (bubbles, orb state, pulses, stop, approvals) does not care which one runs. **Codex** (`codex.rs`): one long-lived `codex app-server` (JSON-RPC lines over stdio; schema from `codex app-server generate-json-schema`): `initialize`, `thread/start` (model `gpt-6.2-sol`, effort medium via `--agent-model` / `--agent-effort`, sandbox workspace-write with network and `$CARGO_HOME` (else `~/.cargo`) writable, approval policy on-request, `agent/SYSTEM.md` as developer instructions, re-read at each process start), `turn/start` per request, `turn/interrupt` for stop (kill after 3 s), `thread/resume` if the process dies. Reasoning summaries become thinking bubbles, agent messages agent bubbles, command / file-change / tool items tool chips plus an orb pulse; `item/*/requestApproval` becomes an Allow/Deny bubble (accept / decline); other server requests (user-input questions, MCP prompts) are answered with an error. Uses the Codex ChatGPT login. **Claude** (`parse.rs`, `proc.rs`): `claude -p --output-format stream-json ... --permission-prompt-tool stdio --permission-mode acceptEdits --allowedTools ...`, `--resume` after a crash, `--append-system-prompt`. **Gemini CLI and Qwen Code** (`acp.rs`): `--acp`, the [Agent Client Protocol](https://agentclientprotocol.com) v1: `session/new`, `session/prompt`, `session/cancel`, `session/load` after a crash; `SYSTEM.md` goes in front of a conversation's first request; file edits are allowed and commands ask (`--approval-mode`), and Allow only ever picks the one-time option. `--fake-agent` replays `testdata/fake-agent.jsonl` (Claude format) with any backend. `HALCYON_AGENT_RECORD=FILE` appends the raw lines the agent prints (how `testdata/codex-app-server.jsonl` was recorded). The Codex sandbox has no session D-Bus, so `halcyonctl` needs an approval there (see `agent/SYSTEM.md`).
- `agent/team.rs`: the agents that are on (`agents` in settings.toml), each with its own process and conversation, and the chosen one (`agent_backend`). They share the repository, so only one works at a time: a request to another waits.
- `agent/local.rs`: the **local agent**, a model on this computer run by [Ollama](https://ollama.com) (`local`). A worker thread stands in for a process and talks to `127.0.0.1:11434` only: no proxy, no redirects, none of Ollama's cloud models. It uses the tools of `agent/tools.rs`, up to ten rounds for a request. The model is the one chosen in the settings (`local_model`), else the first that can see pictures, by the list `PREFERRED`; `--agent local --agent-model NAME` picks another. The conversation is only in memory and never logged; **Forget** beside its orb, switching it off and quitting clear it and unload the model. It doesn't touch the repository, so it never waits for the others. The model loads while the user speaks, and leaves the graphics card after 5 minutes.
- `agent/tools.rs`: what the local agent can do. `find`, `read` and `write_file` run on its own thread; `look`, `describe`, `make`, `set`, `connect`, `run`, `move`, `put_away` and `show` are carried out by the frame loop in `files/hands.rs`, with the functions that the user's hands use. `write_file` always asks in a bubble with the path and the start of the text, whatever the model says; it keeps the old file for a week. A gizmo that would change the user's files is left for the user to start.
- `agent/pull.rs`: the suggested models and their download by Ollama. Only those in its list, one at a time, after a second press that shows the size.
- `vram.rs`: shares out the graphics memory between dictation, the local agent and the photo printer. Each asks before it loads a model. If there is no room for both, models that are not in use are unloaded, in that order; if the room is taken by one that is in use, the request is refused with "Insufficient VRAM". A picture that the local agent asks for waits until the agent has finished its reply. Models that are not in use are also unloaded when the card runs nearly full for any other reason. Decisions are logged as `[vram]`, with the memory in use. It needs the figures of amdgpu; on other cards everything is allowed.
- `agent/page.rs`: the web page in the window under the laser, over AT-SPI: its address for every agent (without a name and password in it, only `http` and `https`), its text only for the local one, never what is in password fields. It switches `org.a11y.Status IsEnabled` on while an agent is on, and off again if it was off in the desktop's settings.
- `agent/sight.rs`: what the local agent sees: the picture of the window under the laser with the spot, or the file object: a picture, a text, the names in a folder; in the file manager the file under the laser, or else the folder on show. Made on a thread, never written to a file, never made for the cloud agents.
- `orb.rs`: one halcyon-orb per agent, with shared GPU objects, drawn in the lasers' pass, relative to the anchor, grip to grab, A on it stops that agent; its theme and shaders are watched and prepared off-thread.
- `files/scaffolds.rs`: gizmos and menu items of scaffolds (`scaffolds/`, programs run by `halcyon-scaffold`; `HALCYON_SCAFFOLDS` names another folder of built-in ones). `files/errands.rs`: added menu items, tasks from gizmos to the chosen agent (only after the user's yes). `files/printer.rs`: the photo printer's 3D body, from `halcyon-models`: where its parts are, how they move, and how pictures leave it; `files/look/deck.rs`: what is written on it.
- `haptics.rs`: an OpenXR haptic action per hand; hover on a new dock object, clicks, `CommandKind::Haptic` from modules; settings on the command line.
- `modules/agent`: transcript widget, bubbles, stop button (halcyon-ui). The host feeds it `Voice`, `Agent` and `OrbPose` BusSignals (Topic::Bridge); it answers with `CommandKind::Host` (`agent.stop`, `agent.approve`) and haptics.
- `halcyonctl voice ...` drives all of it without a headset (TESTING.md section 8).

**Dashboard: module / host split (PLAN 6.3).** The `dashboard` module owns the rules, the host owns the pixels and the input:
- The host forwards the extension's state to modules subscribed to `Topic::Bridge` as `BusSignal`s: `ItemsChanged` (body: the `ListItems` JSON, each item with `"icon_ok"`: the host found an icon file) and `LayoutChanged` (the layout JSON). It also sends `Theme` (the theme TOML, at load and on change), `Clock` (once a second), `OverlayVisible` / `OverGame`. A (re)loaded module gets all of it again.
- The module draws the dock (FEATURES 3: island at (0, -0.47, -0.35) from the anchor, 1 mm/px, 2x supersampled; items with running/shown state, tooltip, Halcyon symbol, clock) and offers each item as an object (GetContext shows it under the pointer).
- Clicks become `CommandKind::Bridge` calls (`ActivateItem`, `HideAll`, ...; `Capability::Bridge`). The host runs them on a worker thread, whitelisted (no Hello/OpenDashboard/pointer calls), and returns the result as `CommandResult`.
- The module computes the window placement with halcyon-layout and sends it as `Output.windows` (`Capability::Windows`): poses relative to the anchor, sizes, source rects on the monitor. Only when it changes, because the host keeps it. The host resolves the frames every frame, draws the filtered quads, builds the occluders, and maps laser hits back to monitor px. The rules (curve, sizes, popups) are hot-reloadable that way and the host never waits on the module. Until a module sends a placement, the host uses halcyon-layout's placement itself (same rules, `placement::default_layout`).
- Grants: a module named `dashboard` gets Bridge, Windows and Settings; others get Settings.

**Pointer on windows.** Hits come from the window panels, so curved rows and popups map exactly. One pointer owner (the hand that pressed / last moved on a window). Pressing on a window that is not `focused_id` sends `FocusWindow` first. Stick: scroll on windows (`PointerScroll`) and on module panels (`PointerKind::Scroll`).

**UI rendering (halcyon-ui README, native integration).** One renderer on the host's queue, the embedded font table, the icon resolver (`app:<desktop id>` via the GIcon from ListItems or the desktop file, `appsym:<desktop id>` for the app's `-symbolic` icon from any icon theme (the colour icon when there is none), `icon:<name>` via Adwaita symbolic; halcyon-ui's built-in icons win). Each module panel gets an R8G8B8A8_SRGB swapchain of exactly `Renderer::target_size`; it is redrawn only when its display list changes, on capture, when the lighting switches (Home/OverGame), or for glass panels when the head moved > 5 mm relative to the panel. Glass lighting: the baked sky halved on the GPU to 256x128 and blurred (about 40 ms at startup and after an env reload); a neutral map over a game. The theme file (`--theme`, default `crates/halcyon-ui/themes/halcyon-float.toml`) is watched.

**Modules (PLAN 6.3, 12.1).** The interface is `halcyon-proto`: postcard over core wasm, at `ABI_VERSION` 3.
- **Ids.** The host assigns each module a `ModuleId`. Ids local to a module are namespaced as `(ModuleId, id)`.
- **Loading and swapping.** Compiling happens on the loader thread, never on the frame thread. A swap runs old `save`, then new `restore`, then an empty update.
- **Crash handling.** A trap rolls back to the previous module and its last good state. After 3 traps in a row, the module is frozen.
- **CPU limit.** Every call is bounded by wasmtime epochs: a 1 ms tick and a 250 ms deadline (`--module-deadline-ms`).
- **Retained output.** Outputs are kept: panels, scene nodes and meshes (PLAN 12.2a; kept but not drawn yet), typed objects, and commands.

## Run

```sh
CARGO_TARGET_DIR=target/host cargo build --release -p halcyon-host
(cd crates/halcyon-host/modules/dashboard && CARGO_TARGET_DIR=../../../../target/host \
   cargo build --release --target wasm32-unknown-unknown)
tools/halcyon-host-run.sh            # extension path (first run: GNOME consent dialog)
tools/halcyon-host-run.sh --direct   # Mutter RecordVirtual, no extension, no input
target/host/release/halcyon-host --fake-bridge --fake-aim  # XR, canned apps, test texture, no GNOME
target/host/release/halcyon-host --headless --fake-bridge --fake-aim   # no XR at all (CI / dev)
```

`--help` lists the options. `tools/install-envision-host-plugin.sh` registers tools/halcyon-host-run.sh in Envision as "Halcyon (host)" (`~/.local/share/applications/halcyon-host.desktop`). The log is appended to `$XDG_RUNTIME_DIR/halcyon-host.log`. The bridge token lives in `~/.config/halcyon/halcyon-host-token`.

**`--fake-bridge`.** Replaces the extension: a canned app list (Files, Text Editor, Console, Calculator, Settings, and a running "Test App" without icon), an emulation of the extension's window handling and tiling rules (DBUS.md), and a generated test texture as the stream (one coloured panel per tile with a grid, a centre cross and its number as blocks). Pointer calls are logged. With `--fake-aim`, `halcyonctl aim dock:X,Y | win:N,X,Y` and `halcyonctl click [left|right]` drive the fake right controller, which is how the dock was tested without a headset (TESTING.md).

**Hot reload.** It runs off the frame thread and watches:
- `shaders/`, or `--shader-dir`. Shaders are recompiled on the watcher thread. If that fails, the old pipelines stay in use.
- crates/halcyon-env `shaders/` and `env-params.toml`.
- the `.wasm` files of the loaded modules.
- the theme file.

## Dev control (`org.halcyon.Dev`, `halcyonctl`)

| Method | halcyonctl | Returns |
|---|---|---|
| `CaptureEyes(s dir) -> as` | `capture [DIR]` | `eye_left.png` and `eye_right.png`: this frame's submitted layers, re-composited the way the runtime would (no lens distortion, no game) |
| `ReloadModules() -> s` | `reload` | JSON with ok, generation and error for each module |
| `ListModules() -> s` | `list` | JSON with the module status: state, generation, counters, last error |
| `GetStats() -> s` | `stats` | JSON for the last one-second window: fps, cpu/gpu/wait avg and max, stream, layers. The same line is logged every second |
| `GetContext() -> s` | `context` | JSON with what the lasers and the gaze point at, layout, modules, panels, env mode and params, recent interactions, stats |
| `SnapshotContext(s) -> t`, `GetSnapshot(t) -> s` | `snapshot [LABEL]`, `get-snapshot [ID]` | the context frozen at one moment. The B press takes one automatically |
| `SetAim(s) `, `Click(s)` | `aim TARGET`, `click [BUTTON]` | `--fake-aim` only: point the fake right ray at `dock:X,Y` (panel px), `win:N,X,Y` (window panel N, monitor px), a file object (`file:N`, `node:N`, `move:N`, `in:N,INPUT`, `out:N`, `button:N,BUTTON`, `dots:N`, `menu:N,ITEM`, `answer:N,BUTTON`) or `default`; click `left` / `right` |

GetContext now also has `dock_items` (the ListItems JSON with `icon_ok`), `windows` (id, title, focused, popup_of, size, source rect, curved) and, for a laser on the dock, `widget` = the offered item (`{id, kind, label}`, e.g. `app:org.gnome.Calculator.desktop`, "launcher / Calculator (idle)").

## Not done: off-thread env reload

halcyon-env's worker API needs every use of the single graphics queue to take its queue lock. This host's other queue users (the halcyon-ui renderer's own submits, Monado's client code) cannot take it, so `poll_reload()` is still synchronous. Needs: `halcyon_ui::Renderer` taking an `Arc<Mutex<()>>` for its submits (or a second graphics-family queue, which this GPU does not expose).

## API changes needed in halcyon-env

- **A small radiance map.** Done in halcyon-env: `Env::lighting_map(w, h)` builds a 256x128 approximation on the CPU in about 5 ms (no GPU work), but it ignores `sky_bake.frag` overrides and averages away local detail. The host still halves the baked sky on the GPU (40 ms, exact); switch if startup time matters more.
- **Compiling and baking off the frame thread.** `poll_reload()` and `reload_shaders()` currently compile GLSL and re-bake the sky and grid on the calling thread, with a device-idle wait. Proposed split:
  1. `prepare_reload(&ReloadInput) -> Prepared`, which is `Send`: compiles and parses on any thread.
  2. `apply(Prepared)`, a quick pipeline swap on the frame thread. GPU bakes are recorded into the caller's command buffer.
- **An external trigger.** Let the host pass in changed paths instead of polling mtimes. The host's watcher already calls `poll_reload()` only after a change.
- **Params as data.** `Params: Serialize`, so GetContext can return them as JSON rather than Debug text.

## Needed in halcyon-ui

- (Done: the host frees the old glass lighting map on env reload with `Renderer::replace_environment`.)
