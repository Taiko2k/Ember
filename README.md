# ![Ember XR](data/branding/ember-xr-readme.png)

Ember is a VR dashboard overlay.

It works on Linux (GNOME only) with Monado (OpenXR) or SteamVR (OpenVR).

Windows can be placed from your desktop into the VR environment and moved independently. This is achieved using a GNOME extension.

This project is a vibe-coded research concept and is alpha quality. Run at your own risk.

![The Ember dashboard with the Files app open above the dock, over the Afterglow sky](data/branding/ember-xr-files.webp)

## Features

 - View your apps in high resolution with proper UI scaling.
 - Launch apps and move windows between your VR environment and your desktop.
 - Playspace mover (tap and hold `B`)
 - Dictation support (hold `Y`)
 - Audio device patchbay with auto switching

## Requirements

- GNOME Shell 49–51 and [Monado](https://monado.freedesktop.org/) (for example through Envision)
- Rust with the WASM target: `rustup target add wasm32-unknown-unknown`
- For voice (optional): ROCm on AMD, or otherwise `cmake`, `clang`, `glslc` and the Vulkan headers

## Build

```sh
tools/build-host.sh
```

It picks the voice backend for you (ROCm if installed, else Vulkan) and tells you what to install if anything is missing.

## Install and run

1. Install the GNOME extension, then log out and back in:
   ```sh
   tools/install-extension.sh
   ```
2. Start Monado, then run Ember from a terminal:
   ```sh
   tools/ember-host-run.sh
   ```
   The first time, approve Ember in the dialog on your desktop.
3. Optional: add Ember to Envision with `tools/install-envision-host-plugin.sh`, then enable "Ember" in Envision's plugin list.

Speech models are offered for download in the headset the first time you use dictation.
Log: `$XDG_RUNTIME_DIR/ember-host.log`. All options: `target/host/release/ember-host --help`.

## Controls

Point with the laser of either controller. The left X button acts like A; the B and Y gestures
differ per hand (from `crates/ember-host/src/input/gestures.rs`).

| Input | Action |
|---|---|
| Menu / system button (either hand) | Show / hide the dashboard (it reappears 1.2 m in front of you) |
| Trigger or A / X | Left click; hold to drag |
| Right B tap | Right click (sent 350 ms after release, so a double tap stays one click) |
| Right B hold (> 300 ms) | Dictation while held; text goes to the window or panel you point at when you release B |
| Right B double-tap and hold | Talk to the agent while held |
| A / X while recording | Cancel the recording |
| Left Y on a window | Right button down / up (held as long as Y is) |
| Left Y double-tap and hold (not on a window) | Grab and move the play space |
| Thumbstick over a window or panel | Scroll |
| Grip or trigger on the orb | Grab and move the agent orb |
| A / X on the orb | Stop the agent |
| Keyboard button (under the launcher's left end) | Show / hide the on-screen keyboard; it types into the focused dashboard window |
| Tap Shift, Ctrl, Alt or AltGr on the keyboard | Holds it down for the next key (tap again to let go) |
| Grip on the keyboard | Move it; showing it again puts it back under the launcher |


On the desktop terminal running `ember-host`: `Enter` toggles the dashboard, `q Enter` or `Ctrl+C`
quits (`pkill -INT ember-host` from elsewhere).
Dev control without a headset: `target/host/release/emberctl` (`capture`, `reload`, `context`,
`stats`, `voice ...`; see `crates/ember-host/README.md`).


