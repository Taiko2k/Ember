# halcyon-env

Halcyon's home environment (FEATURES.md section 10) includes the Aurora night sky, the
Afterglow sunset and a shared floor grid. The host bakes both skies and their glass lighting
maps at startup. Each sky uses 288 MiB at 12288 × 6144 in B10G11R11 (128 MiB at 8192 × 4096,
used on GPUs with less than 6 GiB of memory). Switching selects
the matching texture and grid tint without rebaking. Each frame draws one
fullscreen equirect lookup per view plus one transparent 32 × 32 m quad, drawn into the
multiview projection layer.

## API

```rust
use halcyon_env::{DeviceContext, Env, EnvConfig, EnvMode, View};

let mut cfg = EnvConfig::new(vk::Format::R8G8B8A8_SRGB, vk::Format::D32_SFLOAT);
cfg.view_count = 2;                         // multiview, view mask 0b11
cfg.reverse_z = false;                      // depth compare of the grid
cfg.shader_dir = Some("…/shaders".into());  // optional overrides (hot reload)
cfg.params_path = Some("…/env-params.toml".into()); // optional look parameters
cfg.prepare_afterglow = true;               // optional second sky, off by default in the library
let mut env = Env::new(&DeviceContext { instance, physical_device, device, queue, queue_family_index }, cfg)?;

env.set_afterglow(true);         // returns false if unavailable, keeps the primary sky
env.set_mode(EnvMode::Home);      // Halcyon alone: sky + grid
env.set_mode(EnvMode::OverGame);  // another XR app in front: draws nothing (PLAN 3.6)

env.record_draw(cmd, extent, &[View { view_proj, eye }, View { view_proj, eye }]);

env.params();        // currently applied Params
env.sky_image();     // baked equirect (GPU image), None while freed
env.lighting_map(256, 128); // soft CPU equirect for the glass lighting map (~5 ms, no GPU)
```

Device requirements: Vulkan 1.3 with `dynamicRendering` and `multiview` enabled,
push constants ≥ 160 bytes.
`new` bakes synchronously before rendering starts. The compatibility methods
`poll_reload()` and `reload_shaders()` still reload synchronously and report errors through
`last_error()`. Use them only with workers stopped and exclusive access to the device queues.

`lighting_map(w, h)` (also the free function `halcyon_env::lighting_map(&SkyParams, w, h)`)
evaluates the sky's terms from the parameters with stars and noise replaced by their averages:
about 5 ms at 256x128 in release, within a few percent of the box-filtered bake per elevation
band (`env-preview --lighting` measures both). It touches no Vulkan objects, so it can run on
any thread; a `sky_bake.frag` override is not reflected. `read_sky` stays for dev tooling
(it reads the whole bake back: several seconds at full size).

`View::view_proj` maps the caller's stage space (y up, floor at `grid.floor_y`) to Vulkan clip
space (y down, depth 0..1, or 1..0 with `reverse_z`); infinite far planes are fine. `eye` is the
eye position in the same space (grid fade distance, sky ray origin).

## One sky at a time

Only the selected sky is in graphics memory. `Env::new` bakes the first one (`start_afterglow`
chooses which), or none with `bake_at_start = false`. After `set_afterglow` call
`free_other_sky(last_old_frame)`; `free_skies(last_old_frame)` gives back every sky, such as while a
game is in front. Until the selected sky is baked the view is black: `record_draw` records nothing
and `sky_image()` is `None`.

`rebake_sky(time)` bakes the selected sky on the render queue for about that long and waits for it,
so call it once per frame until it returns true. A reload bakes no sky that wasn't there.

## Frame-loop integration

In the projection-layer pass (one `vkCmdBeginRendering` with `viewMask = 0b11` over the
2-layer colour and depth swapchain images):

1. Clear colour to (0, 0, 0, 0) and depth to "far" (1.0, or 0.0 with reverse-Z).
2. `env.record_draw(...)` — sky first (no depth test/write, opaque, alpha 1), then the grid
   (premultiplied alpha, depth-tested, writes depth where a line is drawn).
3. The caller's 3D objects (controllers, lasers, …), depth-tested against the same depth.
4. End rendering, submit the projection layer with `XR_KHR_composition_layer_depth`; quad
   layers go on top.

Over a game (`EnvMode::OverGame`) step 2 records nothing, so the layer stays transparent
except for the caller's own objects.

Dithering: the sky pass dithers against banding in the output format's domain (sRGB 8-bit,
UNORM 8/10-bit; none for float formats). The baked texture is B10G11R11 float.

## Worker reloads

Keep `Env` on the frame thread. The host watches `shader_dir` and `params_path` for writes,
renames and removals. Pass the configured paths, either absolute or relative to the process
working directory. Paths are matched lexically, so use the same path spelling for symlinks.
Capture a fresh snapshot with `Env::reload_worker` for each batch, then move it to a worker.
The worker reads and compiles affected shader stages, parses changed TOML, and builds
replacement Vulkan objects. Deleted overrides fall back to built-ins. If startup fell back
to built-ins, include all configured override paths in the first retry.

Edits to the sky bake shader or `fullscreen.vert` re-bake the sky. Each draw shader affects
its own pipeline. Unchanged shader stages are reused from the last good build. `Params` implements serde
`Serialize`/`Deserialize`, `Clone`, and `PartialEq`. With Aurora selected, clone `env.params()` on the frame thread,
edit the clone, and call `worker.set_params(params)` on the worker. This uses the same
transaction as a file reload and leaves the TOML file untouched.

The worker owns a transient command pool and a fence. With a single graphics queue, pass
`None` for the bake queue and supply an `Arc<Mutex<()>>` shared with the host. Lock it around
every host call that requires external synchronization on the render queue, including
submits, presents, and queue-idle calls. Release it immediately after the queue call and
wait for fences outside the lock. A second queue can be passed if it belongs to the same
graphics family and is reserved for that worker. The worker hands baked images to the
render queue via a semaphore and the same render-queue mutex. Submit environment draws
and any sampling of the baked sky on the render queue. With a shared queue, bake batches
still take GPU time alongside rendering. [Vulkan queue submission](https://docs.vulkan.org/refpages/latest/refpages/source/vkQueueSubmit.html)

`prepare_reload` and `set_params` return a ready job only after their GPU submissions have
completed. Surface a failed prepare's returned error in the host UI and retain that batch's
paths for the next retry. The active build is unchanged. Keep a single preparation in flight
and accumulate new changes until it returns. `apply_reload` rejects a stale job if a different
build has since been installed. Call it between frames, after submitting all commands that
refer to the old build. Use the last submission serial that could reference it, including
the host's consumers of `sky_image()`. Call `retire_completed` with the latest serial through
which all uses are known complete from frame fences or a timeline semaphore. Submissions
retired this way must never be replayed. Join the worker before readback, synchronous reload
or shutdown. Drop unused jobs before destroying the Vulkan device.

A host loop using a single graphics queue can wire it up as follows. Here `result_tx` and
`result_rx` are the ends of a channel carrying `Result<ReloadJob, String>`.

```rust,ignore
// Keep this Arc for the lifetime of the host queue.
let queue_lock = Arc::new(Mutex::new(()));

// Frame thread, when the host watcher delivers a batch and no job is pending.
let worker = unsafe { env.reload_worker(None, queue_lock.clone()) };
let result_tx = result_tx.clone();
let reload_thread = std::thread::spawn(move || {
    let result = worker.prepare_reload(&changed_paths);
    // For a programmatic edit, use worker.set_params(edited_params) instead.
    let _ = result_tx.send(result);
});

// Between frames. Record draws as usual using the currently applied build.
if let Ok(result) = result_rx.try_recv() {
    match result.and_then(|job| env.apply_reload(job, last_submitted_serial)) {
        Ok(report) => show_reload_report(report),
        Err(error) => show_reload_error(error),
    }
}
unsafe { env.retire_completed(completed_serial) };

// Frame submission. Keep frame-fence waits outside the lock.
{
    let _queue_guard = queue_lock.lock().unwrap();
    unsafe { device.queue_submit(queue, &submits, frame_fence)? };
}
// Join reload_thread at shutdown (or reap it once it is finished).
```

## Look parameters (hot reloadable)

`env-params.toml` in this crate is the full list with the built-in defaults (also available via
`env-preview --write-params FILE`). Every key is optional; unknown keys are an error. Sky keys
re-bake the sky. Grid keys only replace the draw uniform and its descriptor set
(`grid.resolution` is accepted but ignored).

The built-in Afterglow preset in `afterglow.toml` enables volumetric clouds and four
mountain ranges. It inherits the primary sky resolution and all grid parameters except
colour. Rebuild to embed edits to the preset, or preview them directly with
`env-preview --params crates/halcyon-env/afterglow.toml`.

## Shaders (hot reloadable)

`shaders/` holds the GLSL; it is embedded as the built-in default and compiled at runtime with
shaderc (system `libshaderc_shared`) for Vulkan 1.3 and SPIR-V 1.5. A file of the same name in `EnvConfig::shader_dir`
overrides the built-in. On a compile, params or bake error the previous version stays in use
and the error text is returned. A broken file at startup falls back to the built-ins.

| file | role |
|---|---|
| `fullscreen.vert` | bake passes |
| `sky_bake.frag` | Aurora or Afterglow sky → 12288×6144 equirect (fallback 8192×4096, 4096×4096), black point and saturation |
| `sky_draw.vert/.frag` | per-view ray from inverse view-projection, equirect lookup, dither |
| `grid_draw.vert/.frag` | floor quad, analytic pixel-filtered line coverage, fade 1→13 m |

## env-preview

Headless (no OpenXR) bake + render:

```
CARGO_TARGET_DIR=<repo>/target/env cargo run --release -p halcyon-env --bin env-preview -- \
    [--afterglow] [--params FILE] [--shaders DIR] [--out DIR] [--low] [--validation] [--test-reload]
```

Outputs default to `$XDG_CACHE_HOME/halcyon/env-preview` (or `~/.cache/halcyon/env-preview`).
Writes `sky-equirect.png` (2048×1024), `view-horizon.png`, `view-floor.png`,
`view-aurora.png` (or `view-afterglow.png` with `--afterglow`) (2048², 100° FOV, through the real multiview draw pass), and prints bake
times and the GPU cost of the projection pass at 2 × 2560² with and without the environment.


`--low --test-reload` runs only the reload checks, using scratch overrides and a small
render target. It submits draws during a worker bake, checks readback before and after the
swap, and exercises failed prepares, programmatic parameters and draw-only changes.
It automatically enables Khronos Vulkan and synchronization validation when the layer
is available and fails on validation errors.
