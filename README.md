# ![Halcyon XR](data/branding/halcyon-xr-banner-dark-3x1.png)

Welcome to Halcyon, a VR dashboard overlay.

Halcyon acts as a shell and window manager to use your computer in VR. It works on Linux (GNOME or KDE Plasma) with Monado (OpenXR) or SteamVR (OpenVR).

Window management is achieved via a bridge extension to your GNOME or KDE desktop.

![Halcyon’s dashboard in Aurora with Files open in dark mode showing sample folders and files](data/branding/halcyon-xr-files.webp)

## Features

 - View your apps in high resolution with proper UI scaling
 - Launch apps and move windows in your VR environment. They go back to your desktop when you close VR.
 - Drag and drop files between windows and place them in 3D space.
 - Preview and manage files and folders with the built in file manager.
 - Organise files with the help of your local LLM
 - Playspace mover
 - Dictation support
 - Audio device patchbay with auto switching

Note: This is an experimental vibe-code project.

## Requirements

- GNOME Shell 49–51, or KDE Plasma 6.8 or newer
- [Monado](https://monado.freedesktop.org/) (for example through Envision) or SteamVR
- Rust with the WASM target: `rustup target add wasm32-unknown-unknown`
- For dictation (optional): ROCm on AMD, or otherwise `cmake`, `clang`, `glslc` and the Vulkan headers
- For local LLM (optional): Ollama and a GPU with lots of VRAM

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

4. Optional, for SteamVR: quit SteamVR and run `tools/install-steamvr.py` to add Halcyon to SteamVR's app list. To start it with SteamVR, switch it on in SteamVR's settings, under **Startup / Shutdown > Choose Startup Overlay Apps**. After moving this folder, run the script again.

Speech models are offered for download in the headset the first time you use dictation.

## Known issues

 - XWayland windows can bug out once sent back to the desktop

## Controls

Point at a window with either controller's laser.

| Input | Action |
|---|---|
| System button (right thumbstick on SteamVR) | Show or hide the dashboard |
| `B` on object | Dismiss object |
| Tap and hold left `B` | Move the playspace (Monado only) |
| Hold right `B` | Dictate to target |
| Grip | Drag target |
| Tap and hold right `B` | Dictate to the chosen agent |
| Double-tap right `B` on an orb | Choose that agent |


### File 3D drag tutorial

 - Open the file manager from the main system tab
 - Hover over a file and pull trigger and move the pointer to initiate drag
 - Pull thumb stick ⬇ to pull file to your hand
 - Release to free object in 3D space (it is a reference to a file location)
 - Grab object again using grip
 - Push thumb stick ⬆ to move file another surface
 - **OR** drag copy node to target location to copy


## Uninstall

Quit Halcyon, Envision and SteamVR, then run:

```sh
tools/uninstall.py
```

On GNOME, log out and back in to finish. This removes:

- **GNOME:** the extension.
- **KDE Plasma:** the bridge's two files (its permission to use KWin, and how D-Bus starts it).
- **Envision:** the Halcyon plugin and its entry in the plugin list.
- **SteamVR:** the files Halcyon wrote for it, its entry in SteamVR's app list and its autostart setting. If you changed Halcyon's bindings in SteamVR, SteamVR keeps those itself.
- **Monado:** nothing to remove. If the playspace is still shifted, restart Monado.

To also delete Halcyon's settings, speech models and logs, add `--purge`. Use `--dry-run` to see what would be removed first. Screenshots in `Pictures/Halcyon` are kept.

Afterwards you can delete this folder. Run the script first: the extension is a link into it. Don't use **Remove** in GNOME's Extensions app, because it deletes the extension's source files from this folder.
