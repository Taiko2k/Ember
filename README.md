# ![Halcyon XR](data/branding/halcyon-xr-banner-dark-3x1.png)

Welcome to Halcyon. What is this you ask? Its three things:

 1. A VR overlay dashboard (Think [WayVR](https://github.com/wayvr-org/wayvr) or SteamVR)
 2. A general purpose shell to use your computer in VR (Like GNOME)
 3. An agentic harness (For running cloud or local AI agents)

It works on Linux (GNOME or KDE Plasma) with Monado (OpenXR) or SteamVR (OpenVR).

Windows can be placed from your desktop into the VR environment and back again. You can manage, move and drag and drop files in 3D space.

So, Halcyon is a like an AI VR OS overlay for Linux. Its very in DEV atm so may blow up your computer. Running models can be very VRAM intensive, but its still intended to be a useful dashboard by itself.


![Halcyon’s dashboard in Aurora with Files open in dark mode showing sample folders and files](data/branding/halcyon-xr-files.webp)

## Features

 - View your apps in high resolution with proper UI scaling
 - Launch apps and move windows between your VR environment and your desktop
 - Manage your files, move them in 3D space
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

4. Optional, for SteamVR: quit SteamVR and run `tools/install-steamvr.py` to add Halcyon to SteamVR's app list. To start it with SteamVR, switch it on in SteamVR's settings, under **Startup / Shutdown > Choose Startup Overlay Apps**. After moving this folder, run the script again.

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
| Tap and hold right `B` | Dictate to the chosen agent |
| Double-tap right `B` on an orb | Choose that agent |
| `B` on object | Dismiss object |
| Trigger, or `A` while holding object | Activate/Preview object |

The **Local** agent runs on your own computer, with [Ollama](https://ollama.com) and a model that can see pictures. Point at a window, a file or a folder in the file manager and ask about it. Choose its model on the settings page, which also suggests models to download. It can search your files and show a folder in the file manager, make temporary notes and folders, move objects and use gizmos. It writes a real file only after you press **Allow**. What it sees and hears stays on your computer.

Point at a browser window while you ask any agent, and it gets the page's address; the bubbles show which one. Only the Local agent also reads the page's text. For this, Halcyon switches on the desktop's accessibility service while an agent is on. A browser that was already open has to be restarted once. Firefox is tested; Chrome is not yet.

### File tutorial

 - Open the file manager from the main system tab
 - Hover over a file and pull trigger initiate drag
 - Pull thumb stick ⬇ to pull file to your hand
 - Release to free object in 3D space (it is a reference to a file location)
 - Grab object using grip
 - Push thumb stick ⬆ to send to another surface
 - **OR** drag copy or move nodes to target location
 - For a folder, **Place only the files** in its menu makes the nodes take all that is in it, without the folder. **Undo move** is in the same menu
 - For floating objects you want to dismiss, aim pointer and press **Y**


On SteamVR, click the right thumbstick to show or hide the dashboard (Index and Touch controllers; [others use a menu button](crates/halcyon-host/README.md#steamvr-openvr-overlay)). Moving the playspace isn't available there.


### Comfy printer

A gizmo that prints pictures with [ComfyUI](https://github.com/comfyanonymous/ComfyUI) on your own computer.
 - Take it out of the gizmo drawer. While it shows "?", drag your ComfyUI folder onto it, or press **Ask the agent** to get help
 - Each input is a cartridge on top. Press one to see or change what is in it, or drop a file on it
 - Write a prompt or connect a text file, and press **Print**. Without a prompt, the model makes something up. Or hold it and speak with `A`
 - The picture develops behind the window and is shot out to the right as a file. Press the number for the queue
 - Drop a picture made with ComfyUI on **Graph** to use its workflow again with a new seed

More in [its own README](scaffolds/comfy-printer/README.md).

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
