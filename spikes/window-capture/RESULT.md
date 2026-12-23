# Spike: window-capture — one stream per window instead of crops of one monitor

**Verdict: works, and is worth moving to.** (Since built into Underworld; `tools/window-test.py` checks it there.) Mutter's `RecordWindow` gives a zero-copy stream of each
window at full VR sharpness. Windows can all sit in the same place on a monitor that never changes
size. Two things need care: the number of buffers per stream, and menus of X11 apps.

Tested on GNOME Shell / Mutter 51.2, PipeWire, RADV (RX 7900 XTX), in a private headless GNOME with
GTK 4 test windows. **Not tested:** the headset, the real desktop with its monitors, real apps
(browsers, Electron), other GPUs.

```
CARGO_TARGET_DIR=target/pw cargo build --release -p window-capture
TOOL=target/pw/release/window-capture python3 spikes/window-capture/run.py behaviour
TOOL=... DESIGN=windows|crops COUNT=2 BUFFERS=3 python3 spikes/window-capture/run.py cost
```

## Behaviour (19 of 20 checks pass)

| Situation | Result |
|---|---|
| Three windows stacked in exactly the same place | each stream shows its own window, complete |
| Activities overview open (GNOME unmaps the windows) | streams carry on |
| Window resized | the crop changes; no new format, no monitor change |
| Time from request to first frame | 17–51 ms |
| Click | reaches the window once it is raised, as today |
| Menu of a Wayland app | not in the window's stream; its own stream works (first frame after about 28 ms) |
| Menu of an X11 app | **`RecordWindow` answers "Window not found"**; it is in the monitor's stream |
| The monitor's own stream paused | the monitor stays, the window streams carry on, it resumes |

What a consumer has to know:
- The buffer has a fixed size (here 4608x2592 for a 3840x2160 monitor). The `VideoCrop` metadata
  says which part is the window. Request it, or the picture has empty space around it.
- The crop includes the window's shadow. The frame's place inside it follows from GNOME's frame and
  buffer rectangles.
- The resolution is the client's own: 2.5 px per unit for Wayland windows at 250%, 3 for X11.
- A window that stands still sends one frame and then nothing: keep the last one.

## Cost (all windows redrawing completely at 60 Hz, 6 s each)

| Design | Windows | Buffers each | Frame rate | GPU use of GNOME | Stream buffers |
|---|---|---|---|---|---|
| Crops of one 7680x2160 monitor | 2 | 8 | 60 | 0.9% | 531 MB |
| Crops of one 7680x2160 monitor | 2 | 3 | 60 | 1.2% | 199 MB |
| Per window | 1 | 8 | 60 | 4.8% | 449 MB |
| Per window | 2 | 8 | 60 | 6.2% | 864 MB |
| Per window | 4 | 8 | 60 | 7.5% | 1695 MB |
| Per window | 2 | 2 | 60 | 6.0% | 224 MB |
| Per window | 2 | 3 | 60 | 5.9% | 353 MB |
| Per window | 4 | 3 | 60 | 5.8% | 673 MB |

- Mutter allocates the *maximum* number of buffers offered (up to 8), not the default. Cap it at 3.
  About 143 MB per window then. `underworld-host` offers up to 16 today, so its one stream can be capped too.
- "GPU use" is the driver's busy time for the GNOME process. GPU clocks vary, so read it as an order
  of magnitude. The buffer totals include the monitor's own stream.

## What it would change in Underworld

Goes away: resizing the monitor, packing and cropping, the 16384 px limit in practice, windows
blocked because another covers them, icons while the overview is open.

Stays: the hidden monitor joins and leaves the desktop (flicker at open and close, X11 scale
changes), windows move to it and back, the pointer has to be fenced, one window at a time gets input.

Suggested order: (1) window streams behind a setting, with the present path as the fallback;
(2) Wayland menus as their own streams, X11 menus cropped from the monitor's stream; (3) try keeping
the monitor from login to logout, which this spike did not cover.

## Code map
- `src/stream.rs`: one stream: negotiation, crop metadata, import, sync. `src/main.rs`: several of them, driven from stdin.
- `run.py`: the private GNOME, the ScreenCast calls and the checks. `test_window.py`: the test windows.
- The Vulkan code is `../pw-dmabuf/src/gpu.rs`.
