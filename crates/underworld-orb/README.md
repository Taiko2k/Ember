# underworld-orb

The Underworld agent's 12 cm glass sphere. A conservative screen-space quad per eye limits shading to the orb's footprint. The fragment shader intersects the sphere analytically, writes its surface depth, and uses analytic edge coverage with premultiplied alpha. Three samples of gently curved light bands illuminate the interior. Thinking twists an advected 3D noise field into a spiral. The shell combines a biased Fresnel rim, a soft upper highlight, and a faint reflection from an equirectangular radiance image or a gradient.

## Host integration

Use Vulkan 1.3 with `dynamicRendering` and `multiview` enabled, at least 240 bytes of push constants, and single-sampled colour and depth attachments. Use the same depth convention as the projection layer. Render opaque scene geometry first so the orb's partially covered edge can blend over surfaces behind it. For translucent windows or lasers, use the host's depth-tested composition order.

```rust,ignore
use underworld_orb::{DeviceContext, Orb, OrbConfig, State, View};

let mut config = OrbConfig::new(color_format, depth_format);
config.view_count = 2;
config.reverse_z = reverse_z;
config.theme_path = Some("orb-theme.toml".into());
config.shader_dir = Some("shaders".into());
let view_mask = config.view_mask();
let ctx = DeviceContext { instance, physical_device, device };
let mut orb = unsafe { Orb::new(&ctx, config)? };
orb.set_pose(world_from_orb)?;

// Each frame, before dispatching activity and input events.
orb.set_time(monotonic_seconds);

// Dispatch events as they arrive. Send microphone levels while listening.
orb.set_state(State::Listening { level: rms });
orb.set_state(State::Working);
orb.pulse(); // once per tool call while Working

// In the projection layer's dynamic rendering pass with viewMask = view_mask.
// Stage-space perspective view projections use Vulkan clip coordinates.
let views = [View { view_proj: left_vp, eye: left_eye },
             View { view_proj: right_vp, eye: right_eye }];
unsafe { orb.record_draw(cmd, extent, &views) };

// Compare distance with other pointer targets to route A presses or begin a grab.
if let Some(hit) = orb.hit_test(laser_origin, laser_direction) {
    // hit.distance is in metres, independent of the length of laser_direction.
}
```

Place the orb using a stage-space `glam::Mat4` with rotation, translation, and optional positive uniform scale. Keep the pose relative to the dashboard in host state to move them together. Apply updates with `set_pose` during grabs and restore the saved transform on startup. The library defaults to stage position (0.32, 1.65, −1.10) m. The host owns persistence, button routing, and any tones.

Clear depth to 1 for normal Z or 0 for reverse Z. Supply the actual eye positions in the same space as the pose. Submit the orb in the same projection layer and depth attachment as the scene it should occlude. `record_draw` sets a viewport and scissor with origin (0, 0) and the given extent. For one eye set `view_count = 1`, use view mask `0b01`, and pass one view.

| State | Default treatment |
| --- | --- |
| Idle | Dim grey-blue drift with a 4.6 s breath |
| Listening | Cool blue radial ripples that follow the smoothed microphone level |
| Thinking | Slow lavender spiral through the cloud |
| Working | Faster mint flow with a short pulse per `pulse()`, including overlapping calls |
| WaitingApproval | Amber `#FFB86B` with a gentle pulse |
| Done | A single pale flash followed by a return to Idle |
| Error | A red flare settles into dim red until the host selects another state |

All state appearance parameters blend over 300 ms by default. A new state can interrupt an in-progress blend. Repeated updates to Listening change the level without restarting the blend. Repeated Done and Error requests stay idempotent until another state is requested. Call `set_state(State::Idle)` to clear an acknowledged error. `set_time` uses finite monotonic seconds from any host epoch and catches up across skipped frames.

### Environment reflection

For the optional reflection set `OrbConfig::radiance` to `Some(RadianceTexture { view, layout })`. Use a linearly filterable 2D image view with linear radiance and a shader-readable layout. UV (0.5, 0.5) points along world −Z and north is at the top, matching `underworld-env`. The orb provides a linear sampler and a `glass.reflection_lod` token for choosing a prefiltered mip. A blurred radiance texture gives a subdued reflection.

The host owns the texture and its synchronization. To replace it, prepare `unsafe { worker.set_radiance(Some(texture)) }` on the reload worker and apply the resulting job as below. Passing `None` restores the gradient. When using `Env::sky_image()`, retain the old environment build until the orb has switched to the new binding and all submissions sampling the old view have completed.

## Theme and shader reload

[orb-theme.toml](orb-theme.toml) is the complete set of embedded defaults. Override individual keys with a partial TOML file. Colours are `#RRGGBB` sRGB values, converted to linear internally. Strengths are linear gains and `_s` durations are seconds.

| Table | Controls |
| --- | --- |
| `glass` | Shell colour and opacity, Fresnel colour and power, state tint and directional bias, reflection gradient and strength/LOD, highlight |
| `cloud` | Cavity radius and falloff, band frequency and contrast, spiral noise scale, density thresholds and octave mix, spiral contrast and ripple frequency |
| `motion` | Blend, breathing, swirl and ripple periods, spiral advection in noise cells per second, voice smoothing, tool/Done/Error envelopes |
| `state.*` | Each state's colour, `glow`, `rim`, `swirl`, `ripple` and `flow_speed` multiplier |
| `response` | Gains for breathing, voice, tool activity, approval, Done and Error |

The `swirl` token sets how tightly the light bends and blends from bands at 0.45 into the full spiral at 1.0. The `flow_speed` token multiplies the rotation rate from `motion.swirl_period_s`. Band ripples are limited to 35% modulation to keep the light continuous.

The host watches the configured theme and shader paths for writes, renames and deletions. The directory can override [orb.vert](shaders/orb.vert) and [orb.frag](shaders/orb.frag). Keep their push-constant and descriptor interfaces when editing shaders. The optional texture binding must stay guarded by `ORB_RADIANCE`. GLSL compiles at runtime with shaderc for Vulkan 1.3 / SPIR-V 1.5. Missing overrides use the embedded version. A bad startup override is reported by `last_error()` while the built-ins are displayed. An invalid reload leaves the last good build active and returns an error for the host to surface.

Keep one worker job in flight and coalesce file events into the next request. Preparation reads the files, parses the theme and creates any replacement Vulkan resources on the worker. Theme-only and radiance-only edits reuse the pipeline when the shader variant stays the same. The worker does not access the render queue.

```rust,ignore
// Frame thread, in response to a watcher batch.
let worker = orb.reload_worker();
let tx = reload_tx.clone();
let reload_thread = std::thread::spawn(move || {
    let _ = tx.send(worker.prepare_reload());
});

// Between frames, after submitting all commands referencing the old build.
if let Ok(result) = reload_rx.try_recv() {
    match result.and_then(|job| orb.apply_reload(job, last_submitted_serial)) {
        Ok(changed) => show_reload_status(changed),
        Err(error) => show_reload_error(error),
    }
}
unsafe { orb.retire_completed(completed_serial) };
```

Use a fence or timeline semaphore to find the latest serial through which all submissions are complete. Never resubmit command buffers whose resources were retired. Stale jobs are rejected. Join workers and drop outstanding jobs before destroying the Vulkan device. Finish the orb's GPU work before dropping `Orb`.

## Headless preview

```sh
CARGO_TARGET_DIR=<repo>/target/orb cargo run --release -p underworld-orb --bin orb-preview -- \
  [--theme FILE] [--shaders DIR] [--out DIR] [--validation]
```

The preview draws stereo at 2560 × 2560 per eye, with a 100° field of view, 64 mm eye separation, and 12 cm orb diameter at 1.1 m. It composites a dark star field with the readback in linear light. It writes into `preview/` (not committed; regenerate it with the command above): full-resolution eye images and a center crop of the left eye, 2 × 2 state sheets made of native-resolution crops, and 24-frame animated PNGs for Listening and Thinking. `all-states.png` uses one tight crop per state enlarged 2×, in the order Idle, Listening, Thinking, Working, Waiting Approval, Done, and Error. Sheets read left to right, top to bottom.

| Sheet | Seconds after entering the state |
| --- | --- |
| Idle | 0.00, 1.15, 2.30, 3.45 |
| Listening | 0.36, 0.69, 1.14, 1.74 |
| Thinking | 0.42, 1.75, 3.10, 4.55 |
| Working | 0.37, 0.58, 1.12, 1.68 |
| Waiting approval | 0.34, 1.05, 1.94, 2.79 |
| Done | 0.15, 0.25, 0.56, 1.14 |
| Error | 0.18, 0.36, 0.98, 1.72 |

Pass `--test --validation` to exercise both eyes, both depth conventions, silhouette coverage, depth occlusion, texture binding, and successful and failed reloads under Khronos synchronization validation. Pass `--bench-only` for projection-pass timestamps. The benchmark compares the Thinking orb at its intended size with a control a few pixels wide and subtracts the median pass times. The sandbox measured 0.31–0.40 ms per stereo draw at 2 × 2560² on llvmpipe (LLVM 23.1.5, Ryzen 7 5800X3D).
