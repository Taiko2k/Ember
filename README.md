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

## Controls

Point at a window with either controller's laser.

| Input | Action |
|---|---|
| Menu / system button | Show or hide the dashboard |
| Trigger or `A` / `X` | Click; hold to drag |
| Thumbstick | Scroll |
| Tap right `B`, or left `Y` on a window | Right click |
| Hold right `B` | Dictate; release to type the text where you're pointing |
| `A` / `X` while dictating | Cancel the dictation |
| Double-tap and hold left `Y`, away from windows | Move the playspace |

On SteamVR, click the right thumbstick to show or hide the dashboard (Index controllers; [others use a menu button](crates/ember-host/README.md#steamvr-openvr-overlay)). Moving the playspace isn't available there.

## Uninstall

Quit Ember and Envision, then run:

```sh
tools/uninstall.py
```

Log out and back in to finish. This removes:

- **GNOME:** the extension.
- **Envision:** the Ember plugin and its entry in the plugin list.
- **SteamVR:** the files Ember wrote for it. Ember only registers with SteamVR while it runs, so there is no entry to remove. If you changed Ember's bindings in SteamVR, SteamVR keeps those itself.
- **Monado:** nothing to remove. If the playspace is still shifted, restart Monado.

To also delete Ember's settings, speech models and logs, add `--purge`. Use `--dry-run` to see what would be removed first. Screenshots in `Pictures/Ember` are kept.

Afterwards you can delete this folder. Run the script first: the extension is a link into it. Don't use **Remove** in GNOME's Extensions app, because it deletes the extension's source files from this folder.
