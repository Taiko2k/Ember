# ![Halcyon XR](data/branding/halcyon-xr-banner-dark-3x1.png)

Halcyon is a VR dashboard overlay. (Think [WayVR](https://github.com/wayvr-org/wayvr) but its different.)

It works on Linux (GNOME or KDE Plasma) with Monado (OpenXR) or SteamVR (OpenVR).

Windows can be placed from your desktop into the VR environment and back again. This is achieved using a bridge extension to your desktop.

Created with the assistance of Astra and Opus. You are the tester.

![Halcyon’s dashboard in Aurora with Files open in dark mode showing sample folders and files](data/branding/halcyon-xr-files.webp)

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

1. Connect Halcyon to your desktop.
   On GNOME, install the extension, then log out and back in:
   ```sh
   tools/install-extension.sh
   ```
   On KDE Plasma, install the bridge (no need to log out):
   ```sh
   tools/install-kde.sh
   ```
2. Start Monado, then run Halcyon from a terminal:
   ```sh
   tools/halcyon-host-run.sh
   ```
   The first time, approve Halcyon on your desktop: in the dialog on GNOME, in the notification on KDE.
3. Optional: add Halcyon to Envision with `tools/install-envision-host-plugin.sh`, then enable "Halcyon" in Envision's plugin list.

Speech models are offered for download in the headset the first time you use dictation.

## Controls

Point at a window with either controller's laser.

| Input | Action |
|---|---|
| System button | Show or hide the dashboard |
| Grip | Drag target |
| Tap and hold left `B` | Move the playspace |
| Tap `B` on window | Right click |
| Hold right `B` | Dictate to target |
| Right `A` while dictating | Cancel the dictation |
| Tap and hold right `B` | Dictate to agent |
| `B` on object | Dismiss object |
| Trigger, or `A` while holding object | Activate/Preview object |

### Other actions

| Input | Action |
|---|---|
| Drag a file off its window and let go | The file becomes an object |
| Hold the trigger on a running app in the dock | Context menu |
| Thumbstick up / down on gripped object | Push away or pull closer |
| Thumbstick up while holding a file and aiming at the file manager, a folder or a window (gray laser) | Send the file there; let go to drop it |
| Thumbstick down while dragging a file with the laser | Take the file into your hand |


On SteamVR, click the right thumbstick to show or hide the dashboard (Index controllers; [others use a menu button](crates/halcyon-host/README.md#steamvr-openvr-overlay)). Moving the playspace isn't available there.

### Display language

Halcyon follows the desktop session’s message language by default. On a Japanese
session, the launcher, Settings and status date appear in Japanese. Use
**Settings → Language** to choose **System language**, **English** or **日本語**.
The choice applies immediately and is saved in the Halcyon settings file. Japanese
filenames and window titles can display in either language.

## Uninstall

Quit Halcyon and Envision, then run:

```sh
tools/uninstall.py
```

On GNOME, log out and back in to finish. This removes:

- **GNOME:** the extension.
- **KDE Plasma:** the bridge's two files (its permission to use KWin, and how D-Bus starts it).
- **Envision:** the Halcyon plugin and its entry in the plugin list.
- **SteamVR:** the files Halcyon wrote for it. Halcyon only registers with SteamVR while it runs, so there is no entry to remove. If you changed Halcyon's bindings in SteamVR, SteamVR keeps those itself.
- **Monado:** nothing to remove. If the playspace is still shifted, restart Monado.

To also delete Halcyon's settings, speech models and logs, add `--purge`. Use `--dry-run` to see what would be removed first. Screenshots in `Pictures/Halcyon` are kept.

Afterwards you can delete this folder. Run the script first: the extension is a link into it. Don't use **Remove** in GNOME's Extensions app, because it deletes the extension's source files from this folder.
