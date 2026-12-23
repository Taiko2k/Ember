# Spike: pw-dmabuf — Mutter virtual monitor → PipeWire DMA-BUF → Vulkan (zero-copy)

**Verdict: works.** A headless Mutter virtual monitor can be captured zero-copy into a `VkImage`
with explicit sync. Live resize works. Cleanup is reliable.

Tested on: GNOME Shell / Mutter 51.2, PipeWire 1.6.12, RADV NAVI31 (RX 7900 XTX), Vulkan 1.4,
Linux 7.3. `org.gnome.Mutter.ScreenCast` Version = 4.

```
cargo build -p pw-dmabuf          # CARGO_TARGET_DIR=target/pw
RUST_LOG=info target/pw/debug/pw-dmabuf [WxH]      # default 2560x1440
# env knobs: NO_EXPLICIT_SYNC=1  FORCE_SHM=1  MAX_FPS=120  CURSOR_MODE=hidden|embedded|metadata
```
The run takes about 25 s: startup (first frame → `frame.png`), 6 s idle, 2 s warmup + 6 s active, where
`damage_window.py` (our own animated GTK4 window, fullscreened on the virtual monitor only) is shown,
a live resize to 1920x1080 (→ `frame_resized.png`), then cleanup and a connector check.

## Code map (reference for the real capture module)
- `src/mutter.rs`: D-Bus (zbus blocking). Calls CreateSession, RecordVirtual, Start and waits for PipeWireStreamAdded. Also has the Stop call, the `org.underworld.Bridge1.OpenDashboard` fallback and a DisplayConfig connector check.
- `src/capture.rs`: the PipeWire consumer. Builds the pods (EnumFormat, Buffers, Meta), handles `param_changed`, `process` (keeps the newest buffer and requeues the rest), the per-fd import cache invalidated in `remove_buffer`, the damage, header and sync-timeline metas, and the stats.
- `src/gpu.rs`: ash code. Queries modifiers, imports the dmabuf (multi-plane and disjoint aware), handles acquire/release via `QUEUE_FAMILY_FOREIGN_EXT`, does implicit sync (sync_file) and explicit sync (syncobj timeline), and the readback.
- `src/main.rs`: the phase driver, measurements and PNG writing.

## Results per item

| # | Item | Result |
|---|------|--------|
| 1 | Virtual monitor via Mutter D-Bus | **PASS**. Direct access is allowed (see *Permissions*). |
| 2 | PipeWire DmaBuf + modifiers + MemFd fallback | **PASS**. DmaBuf is negotiated by default. `FORCE_SHM=1` gives MemFd, which also works. |
| 3 | Zero-copy import, cache, sync | **PASS**. The import is cached per buffer. Explicit sync (SyncTimeline) is negotiated. The implicit fallback also works. |
| 4 | PNG proof | **PASS**. `frame.png` is the wallpaper at 2560x1440 with correct BGR order. `frame_active.png` and `frame_resized.png` (1920x1080) were also written. |
| 5 | Measurements | **PASS**. See *Timings*. |
| 6 | Live resize | **PASS**. Done via `pw_stream_update_params` with a new fixed size. |
| 7 | Cleanup | **PASS**. `Session.Stop` runs, and the connector list before and after is the same (`DP-1`, `HDMI-1`). |

## Negotiated format / modifiers
- Importable modifiers that Vulkan reports for B8G8R8A8 and R8G8B8A8 (transfer src + sampled + dma-buf importable, up to 4096²). There are 7:
  GFX11 `256K_R_X`+DCC (3 planes), `256K_R_X` (1), `64K_R_X`+DCC (3), `64K_R_X` (1), `4K_D_X` (1), `64K_D` (1), and LINEAR.
- We offered all 4 formats (BGRx, BGRA, RGBx, RGBA). Each was offered with the modifier enum (DCC modifiers first) and also without a modifier (shm).
- **Mutter chose: `BGRx` (DRM XRGB8888), modifier `0x0200000028a01f04`.** That is AMD GFX11 `256K_R_X` **without DCC**, 1 plane, stride 10240 at 2560 px.
  Mutter skipped the DCC modifiers even though they came first.
- Buffer: `n_datas=3` = 1 DmaBuf plane + 2 SyncObj (acquire, release). Metas: Busy, Header, SyncTimeline, VideoDamage (256 B = 16 rects).
  Mutter allocated 7 or 8 buffers per format.
- Framerate: `framerate=0/1` (variable, damage-driven). `maxFramerate` is **whatever the consumer's default is**, and it becomes the virtual monitor's refresh rate.
  The default of 60 gave `2560x1440@60.000`. `MAX_FPS=120` gave `2560x1440@120.000`, and the active phase then delivered 108.9 fps.

## Timings (debug build, the consumer waits on a fence for each frame)

| | idle (6 s) | active, 60 Hz (6 s) | active, `MAX_FPS=120` |
|---|---|---|---|
| frames with content | **0** | 333 to 335 (**about 54.7 fps**) | 664 (108.9 fps) |
| empty buffers (chunk.size=0) | 22 to 228 | 0 | 0 |
| damage rects | 0 | 1 per frame (full screen, because of a fullscreen animated window) | same |

- **Capture is fully damage-driven.** An idle monitor sends exactly one frame at startup and then nothing with content.
  It does send a variable stream of *empty* buffers (`chunk.size == 0`). The count varied a lot between runs: 22 to 228 per 6 s.
  This is probably cursor/pointer related and was not investigated further. These buffers have to be recognised and requeued.
- **Import (cache miss): 0.045 to 0.12 ms** per buffer. This happens once per PipeWire buffer, so about 8 imports per (re)negotiation. After that it is 0 per frame (hits only).
- **Per-frame sync cost (CPU):** explicit sync takes about 1 µs (a cached semaphore lookup). Implicit sync takes about 11 µs (`DMA_BUF_IOCTL_EXPORT_SYNC_FILE` plus a SYNC_FD import).
- **Per-frame GPU acquire/release submit to fence: about 0.15 to 0.3 ms on average, 1.3 to 2.5 ms at most.** This includes waiting for Mutter's acquire point.
  In phase 2 this time is hidden because the barrier goes into the real render submit instead of a blocking fence.
- Resize: the first frame at the new size arrived **about 95 ms** after `update_params`.

## Sync model
- **Mutter 51 supports explicit sync.** Ask for it with:
  - `SPA_PARAM_Meta` of type `SPA_META_SyncTimeline` (24 B), and
  - a Buffers param with `SPA_PARAM_BUFFERS_metaType = CHOICE_FLAGS(1<<SPA_META_SyncTimeline)`, with a second Buffers param without it as the fallback.

  Mutter then appends 2 `SPA_DATA_SyncObj` datas after the dmabuf plane(s), in the order acquire, release.
- Consumer side, as implemented:
  - Import each syncobj fd as a **timeline semaphore via `OPAQUE_FD`**. On RADV the opaque fd is a DRM syncobj. This is not portable, so query support first (done in `Gpu::new`).
  - Cache the semaphore per fd and drop it in `remove_buffer`.
  - Wait on `acquire_point` and signal `release_point` in the same submit.
  - Clear `SPA_META_SYNC_TIMELINE_UNSCHEDULED_RELEASE` in the meta to promise the release.
  - For empty buffers the flag stays set and Mutter releases them itself. No stalls were seen.
- **Implicit fallback** (`NO_EXPLICIT_SYNC=1`): use `DMA_BUF_IOCTL_EXPORT_SYNC_FILE(READ)` on the plane fd and import it as a temporary `SYNC_FD` binary semaphore to wait on. This works, at about 11 µs per frame.
  Requeueing is only safe once our GPU read is done. The spike waits on a fence; phase 2 should hold the buffer until the frame fence signals, or use `DMA_BUF_IOCTL_IMPORT_SYNC_FILE` to attach the read fence.
- Ownership: acquire from `VK_QUEUE_FAMILY_FOREIGN_EXT` with **`oldLayout = GENERAL`**. Do not use UNDEFINED, because it may discard contents and compression metadata. Release back to FOREIGN in GENERAL.

## Resize findings
- RecordVirtual has **no size argument**. The size is the fixed `VideoSize` in the consumer's EnumFormat, and the refresh rate is the `VideoMaxFramerate` default.
- **Live resize:** call `pw_stream_update_params` with the EnumFormat pods rebuilt at the new size. Mutter then:
  - resizes the monitor (`Meta-0` mode changed to `1920x1080@60` and stayed at logical (4480,0), scale 1.0),
  - renegotiates the Format, and
  - re-allocates **all** buffers (`remove_buffer` for each old one).

  The stream goes Streaming → Paused → Streaming in under 100 ms.
- **fd numbers are reused** after re-allocation (`fd=26` again). The import cache **must** be invalidated in `remove_buffer`/on Format, not only looked up by fd number.
- Scale: RecordVirtual has no scale option. Mutter gave the monitor scale 1.0. If a scale is wanted, the extension's `OpenDashboard(w,h,scale)` or the monitor config would have to set it (not attempted: it touches the user's display config).

## Permission findings
- Calling `org.gnome.Mutter.ScreenCast.CreateSession`, `RecordVirtual` and `Start` from a plain unsandboxed user process **succeeds on GNOME 51.2**. There is no portal, no prompt and no unsafe-mode.
  The `org.underworld.Bridge1.OpenDashboard` fallback is implemented, but it was not exercised because it was not needed. Its bus name exists.
- Mutter ties the session to the D-Bus sender. If the process dies, the virtual monitor disappears (an extra safety net on top of `Stop`).
- `Stream.Parameters` is **empty** for virtual streams (no position). The monitor shows up in `DisplayConfig.GetCurrentState` as connector `Meta-N` (here `Meta-0` at logical 4480,0, to the right of the real monitors).

## Gotchas
1. **Two Format events per negotiation:** first the intersection with `SPA_VIDEO_FLAG_MODIFIER_FIXATION_REQUIRED` (the "modifier" value is just the first enum entry), then the one Mutter fixated.
   Ignore the first. Mutter allocates, so Mutter fixates. Only answer with Buffers/Meta once the modifier is fixed.
2. Use **damage-driven expectations**. Grab the first frame immediately, because an idle desktop may never send another. The VR renderer must keep showing the last imported image.
3. Filter empty buffers (`chunk.size == 0`) and header/chunk `CORRUPTED` flags before importing or syncing.
4. Mutter chose a non-DCC modifier. Do not assume a multi-plane layout, but keep the plane-count, disjoint and offset/stride handling. That path (DCC, 3 planes) is implemented but **untested** here.
5. The content is sRGB-encoded but imported as `*_UNORM`. For correct sampling in VR, use an `_SRGB` view (needs `MUTABLE_FORMAT` + `VkImageFormatListCreateInfo`), and re-check that the modifier list is still importable with those flags.
6. Opening a window on the virtual monitor means `fullscreen_on_monitor` with the `Meta-N` monitor. A new window may take keyboard focus.
7. pipewire-rs 0.10 has no safe raw-buffer access that fits this use (`dequeue_buffer` + per-data chunk + metas). The spike uses `pw_sys` directly inside `process`.

## Recommendations for phase 2
- Keep this structure: one capture object per virtual monitor, with the imported-image cache keyed by buffer and invalidated in `remove_buffer`.
- Do not block on fences. Record acquire barriers in the frame's command buffer, hold the `pw_buffer` until that frame's fence/timeline value retires, then requeue. With explicit sync, signal `release_point` from the render submit.
- Prefer explicit sync (Mutter 51 has it). Keep the sync_file fallback for older Mutter.
- Set `MAX_FPS` (the maxFramerate default) to the headset refresh rate (90 or 120). Mutter honours it as the virtual mode refresh rate.
- Resize the dashboard by renegotiating (`update_params`), not by recreating the session. It takes about 100 ms and the monitor keeps its position.
- Decide the cursor mode. `embedded` was used here. `metadata` would allow drawing the laser/cursor ourselves, but it needs a Cursor meta param (not tested).
- Run the PipeWire loop on its own thread (`ThreadLoop`) and hand images to the renderer through a small mailbox (latest frame wins).
