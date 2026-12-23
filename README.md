# ![Ember XR](data/branding/ember-xr-readme.png)

Ember is a VR dashboard overlay. (Think [WayVR](https://github.com/wayvr-org/wayvr) but its different.)

It works on Linux (GNOME or KDE Plasma) with Monado (OpenXR) or SteamVR (OpenVR).

Windows can be placed from your desktop into the VR environment and back again. This is achieved using a bridge extension to your desktop.

This project is a vibe-coded research concept. It has undergone little testing and may blow up your computer. If you do decide to run this, tell me how it went :)

![The Ember dashboard with the Files app open above the dock, over the Afterglow sky](data/branding/ember-xr-files.webp)

## Features

 - View your apps in high resolution with proper UI scaling.
 - Launch apps and move windows between your VR environment and your desktop.
 - Drag files out of a window into VR, keep them as objects, and drop them into other windows
 - Playspace mover (tap and hold `B`, Monado only)
 - Dictation support (hold `Y`)
 - Audio device patchbay with auto switching
 - Speed dial your AI agent for help

## Requirements

- GNOME Shell 49–51, or KDE Plasma 6.8 or newer
- [Monado](https://monado.freedesktop.org/) (for example through Envision) or SteamVR
- Rust with the WASM target: `rustup target add wasm32-unknown-unknown`
- For voice (optional): ROCm on AMD, or otherwise `cmake`, `clang`, `glslc` and the Vulkan headers
- A GPU with lots of VRAM (Suggested)

## Build

```sh
tools/build-host.sh
```

It picks the voice backend for you (ROCm if installed, else Vulkan) and tells you what to install if anything is missing.

## Install and run

1. Connect Ember to your desktop.
   On GNOME, install the extension, then log out and back in:
   ```sh
   tools/install-extension.sh
   ```
   On KDE Plasma, install the bridge (no need to log out):
   ```sh
   tools/install-kde.sh
   ```
2. Start Monado, then run Ember from a terminal:
   ```sh
   tools/ember-host-run.sh
   ```
   The first time, approve Ember on your desktop: in the dialog on GNOME, in the notification on KDE.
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
| Hold right `B` | Dictate; release to type the text where you're pointing (or, if that's not a window, into the one you started on) |
| `A` / `X` while dictating | Cancel the dictation |
| Drag a file off its window and let go | The file becomes an object at your hand |
| Grip near a file object, or point at it and grip | Hold it; let go in a swing to throw it away (the file itself is never touched) |
| Thumbstick forward / back while holding it | Push it away or pull it back, 75 cm per flick |
| Trigger, or `A` / `X`, while holding it | Show the full picture, or open a folder; again to close |
| Thumbstick left / right on an open folder | Turn its pages |
| Trigger on its left ring, or on a file in an open folder | Drag the file to a window to copy it |
| Hold the thumbstick back while holding it | The same with one hand: starts a copy; tap right for a move, left for a copy, forward to cancel. Point at a window and click the trigger to drop. You can let go of the object meanwhile |
| Trigger on its red ring | Drag the file to a window to move it (if the app can move files) |
| Double-tap and hold left `Y`, away from windows | Move the playspace |

On SteamVR, click the right thumbstick to show or hide the dashboard (Index controllers; [others use a menu button](crates/ember-host/README.md#steamvr-openvr-overlay)). Moving the playspace isn't available there.

## Uninstall

Quit Ember and Envision, then run:

```sh
tools/uninstall.py
```

On GNOME, log out and back in to finish. This removes:

- **GNOME:** the extension.
- **KDE Plasma:** the bridge's two files (its permission to use KWin, and how D-Bus starts it).
- **Envision:** the Ember plugin and its entry in the plugin list.
- **SteamVR:** the files Ember wrote for it. Ember only registers with SteamVR while it runs, so there is no entry to remove. If you changed Ember's bindings in SteamVR, SteamVR keeps those itself.
- **Monado:** nothing to remove. If the playspace is still shifted, restart Monado.

To also delete Ember's settings, speech models and logs, add `--purge`. Use `--dry-run` to see what would be removed first. Screenshots in `Pictures/Ember` are kept.

Afterwards you can delete this folder. Run the script first: the extension is a link into it. Don't use **Remove** in GNOME's Extensions app, because it deletes the extension's source files from this folder.
