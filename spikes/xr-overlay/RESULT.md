# Spike: xr-overlay. One overlay session with a 3D scene and sharp panels on Monado

**Verdict: works.** A single `XR_EXTX_overlay` session on Monado can submit a full
multiview projection layer (with depth) and a quad layer on top of it at the native
refresh rate. It runs alone or on top of a main app (`hello_xr`), and it can disappear
and come back by submitting zero layers. Vulkan and OpenXR validation reported no
errors or warnings.

## Status per goal

| # | Goal | Result |
|---|------|--------|
| 1 | XrInstance with `XR_KHR_vulkan_enable2` + `XR_EXTX_overlay` + `XR_KHR_composition_layer_depth`, Vulkan created through `xrCreateVulkanInstanceKHR`/`xrCreateVulkanDeviceKHR`, overlay session (placement 0) | **PASS** |
| 2a | Projection layer: Vulkan 1.3 dynamic rendering + multiview (`viewMask=0b11`, 2-layer array swapchain), depth swapchain via `XrCompositionLayerDepthInfoKHR`, sky + floor grid + lit cube | **PASS**. Monado accepts it. The rendered output was checked with a readback (`captures/eye_*.png`). |
| 2b | Quad layer 1 m wide at 1.6 m, procedural "text"/checker/line texture, drawn after the projection layer | **PASS** for submission: the runtime accepts it, with no errors. The texture was checked (`captures/panel.png`). **Not checked by eye:** what the compositor actually showed on the HMD (see "Verification limits"). |
| 3 | Visibility toggle every 5 s, or with Enter on stdin (`q` quits). Hidden means `xrEndFrame` with 0 layers. | **PASS**. The session stays FOCUSED and keeps pacing at 75 Hz while hidden. |
| 4 | Per-frame CPU + GPU time and the predicted display period | **PASS**. `RUST_LOG=debug` prints one line per frame. `info` prints a 1 s min/avg/max summary. |
| 5 | Extension list, system properties and the extensions of interest | **PASS** (dump below) |

## How it was tested

- I started my own `monado-service` (Monado `v25.1.0-1265-g5654211ed`, monado-git) with
  `XRT_NO_STDIN=1 SIMULATED_ENABLE=1`. Without `XRT_NO_STDIN` the service fails at once
  when stdin is not a tty (`epoll_ctl(stdin) failed`). Only that PID was stopped afterwards.
- **Monado took the real Bigscreen Beyond display even with the simulated HMD.** It went
  into direct mode through a Wayland DRM lease (connector DP-2, 5088x2544, 75 Hz). So the
  test used real direct-mode compositing and real vblank pacing, with simulated tracking
  (static pose) and the simulated HMD's 896x1007 per-eye recommendation.
- No `active_runtime.json` is installed, so the app needs
  `XR_RUNTIME_JSON=/usr/share/openxr/1/openxr_monado.json`.
- Vulkan validation: there is no system package. I used Steam's
  `libVkLayer_khronos_validation.so` (1.3.284 headers) through a hand-written manifest and
  `VK_ADD_LAYER_PATH`. The app turns the layer on whenever it is present and counts what
  the debug-utils messenger reports. OpenXR validation: `XR_ENABLE_API_LAYERS=XR_APILAYER_LUNARG_core_validation`.
- Runs:
  1. 20 s alone, with both validation layers: **0 Vulkan errors, 0 warnings. OpenXR core
     validation printed only its init/destroy lines.**
  2. 12 s on top of `hello_xr -g Vulkan2` as the main session.
  3. stdin toggle + `--no-depth`.
  4. Release build timing.

Command used:
```sh
XR_RUNTIME_JSON=/usr/share/openxr/1/openxr_monado.json \
XR_ENABLE_API_LAYERS=XR_APILAYER_LUNARG_core_validation \
VK_ADD_LAYER_PATH=<dir with VkLayer_khronos_validation.json> \
CARGO_TARGET_DIR=target/xr cargo run -p xr-overlay -- --seconds 20 [--dump DIR] [--no-depth] [--no-toggle] [--toggle-every S]
```

### Verification limits (honest)
- I could not see the HMD output. GNOME on Wayland gave me no screenshot path, and the HMD
  panel is leased away from the desktop. Two things are confirmed: the runtime accepted
  every `xrEndFrame` with projection + depth + quad layers, and Monado logged no
  layer/compositor errors. Whether the quad really appears sharp and on top in the
  headset **still needs a human with the headset on**.
- `--dump DIR` reads back the app's own projection swapchain image (both eyes) and writes
  the panel texture. These checks show the multiview rendering is correct:
  `captures/eye_left.png`, `captures/eye_right.png`, `captures/panel.png`.
- Only a static simulated pose was tested, not real tracking. Running Monado against the
  Beyond with lighthouse tracking (`STEAMVR_LH_ENABLE` / `LH_DRIVER`) is left for phase 1.
- **Incident:** I tried `XRT_WINDOW_PEEK=both SDL_VIDEODRIVER=x11` to get a mirror window.
  That Monado instance hit an amdgpu **compute ring timeout** (`Illegal opcode in command
  stream`, `ring comp_1.0.0 reset succeeded`, guilty process = monado-service) *before* any
  client connected. My client's swapchain creation then failed with `VK_ERROR_DEVICE_LOST`
  inside the service. Only that one queue was reset, not the whole GPU. It did not happen
  again without peek. The kernel created a devcoredump. Avoid `XRT_WINDOW_PEEK` on this
  machine for now.

## Capability dump (Monado v25.1.0-1265, simulated HMD)

```
OpenXR runtime extensions (61):
XR_ANDROID_face_tracking v1, XR_BD_controller_interaction v2, XR_EXTX_overlay v5,
XR_EXT_active_action_set_priority v1, XR_EXT_debug_utils v5, XR_EXT_dpad_binding v1,
XR_EXT_enumerate_swapchain_formats2 v1, XR_EXT_eye_gaze_interaction v2, XR_EXT_future v2,
XR_EXT_hand_interaction v2, XR_EXT_hand_tracking v4, XR_EXT_hand_tracking_data_source v1,
XR_EXT_hp_mixed_reality_controller v1, XR_EXT_local_floor v1,
XR_EXT_samsung_odyssey_controller v1, XR_EXT_user_presence v1,
XR_EXT_view_configuration_views_change v1, XR_FB_display_refresh_rate v1,
XR_FB_face_tracking2 v1, XR_FB_haptic_pcm v1, XR_FB_touch_controller_pro v1,
XR_FB_touch_controller_proximity v1, XR_HTC_facial_tracking v3,
XR_HTC_vive_cosmos_controller_interaction v1, XR_HTC_vive_focus3_controller_interaction v2,
XR_KHR_binding_modification v1, XR_KHR_composition_layer_color_scale_bias v5,
XR_KHR_composition_layer_cylinder v4, XR_KHR_composition_layer_depth v6,
XR_KHR_composition_layer_equirect2 v1, XR_KHR_convert_timespec_time v1,
XR_KHR_extended_struct_name_lengths v2, XR_KHR_generic_controller v1,
XR_KHR_locate_spaces v1, XR_KHR_maintenance1 v1, XR_KHR_opengl_enable v12,
XR_KHR_opengl_es_enable v10, XR_KHR_swapchain_usage_input_attachment_bit v3,
XR_KHR_visibility_mask v2, XR_KHR_vulkan_enable v10, XR_KHR_vulkan_enable2 v4,
XR_KHR_vulkan_swapchain_format_list v5, XR_META_touch_controller_plus v1,
XR_ML_ml2_controller_interaction v1, XR_MNDX_ball_on_a_stick_controller v1,
XR_MNDX_blubur_s1 v1, XR_MNDX_egl_enable v2, XR_MNDX_flipvr v1,
XR_MNDX_force_feedback_curl v1, XR_MNDX_hydra v1, XR_MNDX_oculus_remote v1,
XR_MNDX_psvr2_interaction v1, XR_MNDX_system_buttons v1, XR_MNDX_xdev_space v3,
XR_MND_contactglove2_interaction v1, XR_MND_headless v3, XR_MND_query_egl_device v1,
XR_MND_swapchain_usage_input_attachment_bit v2, XR_MSFT_unbounded_reference_space v1,
XR_OPPO_controller_interaction v1, XR_VARJO_quad_views v2

Of interest:
  XR_EXTX_overlay                YES (v5)
  XR_KHR_composition_layer_depth YES (v6)
  XR_KHR_composition_layer_cylinder / equirect2 YES
  XR_FB_render_model             no
  XR_MSFT_controller_model       no
  XR_EXT_hand_tracking           YES (v4)
  XR_FB_composition_layer_alpha_blend, XR_FB_passthrough  no
  XR_MNDX_*: ball_on_a_stick_controller, blubur_s1, egl_enable, flipvr,
             force_feedback_curl, hydra, oculus_remote, psvr2_interaction,
             system_buttons, xdev_space v3

System: "Monado: Simulated HMD", vendor 0x10001
  maxLayerCount 128, max swapchain 16384 x 16384
  tracking orientation+position
  views: recommended 896x1007 (max 1280x1440), 1 sample max
  blend modes: [OPAQUE]
  reference spaces: VIEW, LOCAL, LOCAL_FLOOR, STAGE
  swapchain formats: R16G16B16A16_UNORM, R16G16B16A16_SFLOAT, R8G8B8A8_SRGB,
    B8G8R8A8_SRGB, R8G8B8A8_UNORM, B8G8R8A8_UNORM, R5G6B5_UNORM_PACK16, R32_SFLOAT,
    D32_SFLOAT, D16_UNORM, D32_SFLOAT_S8_UINT
  XR Vulkan requirements: min 1.0.0, max 1023.1023.1023
  Extensions the runtime adds to the VkInstance: external_{fence,memory,semaphore}_capabilities,
    get_physical_device_properties2 (+ our debug_utils)
  Extensions the runtime adds to the VkDevice: dedicated_allocation, external_{fence,memory,semaphore}(+_fd),
    get_memory_requirements2, image_format_list, timeline_semaphore
GPU: AMD Radeon RX 7900 XTX (RADV NAVI31), Vulkan 1.4.363, maxMultiviewViewCount 8
```

**No controller render models** (neither FB nor MSFT). Phase 1 must ship its own
controller/hand meshes, or skip them.

## Frame timings (75 Hz Beyond panel, 896x1007 x 2 eyes, 1 frame in flight)

| Build | display period | CPU (begin → submit) | GPU (timestamps) | xrWaitFrame block |
|-------|---------------:|---------------------:|-----------------:|------------------:|
| debug | 13.333 ms | avg 0.25 ms (max ~0.7) | 0.035 ms | ~12.8 ms |
| release | 13.333 ms | avg 0.16 ms (max ~0.6) | 0.035 ms | ~12.9 ms |

- These numbers are for a trivial scene. The point is the overhead: the OpenXR and
  swapchain calls are negligible, and pacing is locked at 75–76 fps with no missed frames
  on our side. Monado logged one "compositor probably missed frame" warning in a whole run.
- The first second after start shows a 26.7 ms period and long waits while the pacer
  settles. It is steady after that.
- Hidden frames (0 layers) keep the same pacing.

## Gotchas and findings

1. **Overlay sessions may submit projection layers and depth.** Monado accepted
   `XrCompositionLayerProjection` with `XrCompositionLayerDepthInfoKHR` on each view from
   an `XR_EXTX_overlay` session, with no errors. A single overlay process can therefore
   provide the full "home environment" when no main app runs.
2. **Overlay state machine:** IDLE → READY → SYNCHRONIZED → VISIBLE → **FOCUSED**, both
   alone and with `hello_xr` running. **The main app stays FOCUSED too.** Monado gives
   focus to both sessions, so input/action arbitration between the dashboard and a game is
   *not* handled by session focus. Phase 1 must design for this (e.g. only read actions
   while the dashboard is "open").
3. `XrEventDataMainSessionVisibilityChangedEXTX` arrives when a main session exists
   (we got `false` then `true` with flags 0). Alone, no such event arrives. Use it to know
   whether a game is running and so whether to draw our own environment.
4. **Layer ordering:** inside one `xrEndFrame`, layers are back-to-front in array order.
   Our quad is listed after the projection layer and deliberately overlaps the cube, which
   is *closer* (1.5 m vs 1.6 m). Layer order is supposed to win over depth, but this was
   not checked by eye. `session_layers_placement = 0` puts the overlay's layers directly
   above the main app's. The projection layer is opaque (no `BLEND_TEXTURE_SOURCE_ALPHA`),
   so **when shown it fully covers the main app.** Phase 1 should hide the environment
   (submit only quads/cylinders) while a game is running.
5. **Multiview just works**: `VkPipelineRenderingCreateInfo.viewMask = 0b11` plus
   `VkRenderingInfo.viewMask = 0b11` on a `2D_ARRAY` view of the 2-layer XR swapchain.
   `gl_ViewIndex` (GL_EXT_multiview) selects the per-eye matrices from a UBO. There is no
   render pass object at all.
6. **Swapchain layouts** (XR_KHR_vulkan_enable rules): release color images in
   `COLOR_ATTACHMENT_OPTIMAL` and depth in `DEPTH_STENCIL_ATTACHMENT_OPTIMAL`. This holds
   even for an image that was only written by a transfer (the quad's panel).
7. **Static quad content:** `XR_SWAPCHAIN_CREATE_STATIC_IMAGE_BIT` is accepted (1 image).
   We acquire, copy, release once, then reference that image every frame. No per-frame
   work for unchanged panels. Panels that change (window capture) need normal 3-image
   swapchains.
8. **Depth formats:** D32_SFLOAT, D16_UNORM and D32_SFLOAT_S8_UINT. There is no D24.
   Monado reports `max_swapchain_sample_count = 1`, so MSAA must resolve into the XR
   image ourselves.
9. **openxr crate 0.21:** it has no API for `next` chains on session-create or projection
   views. We call `xrCreateSession`, `xrEndFrame`, `xrAcquire/Wait/ReleaseSwapchainImage`
   through `instance.fp()` with raw `sys::` structs, then wrap with `Session::from_raw`.
   This is clean enough. `xr::Event::MainSessionVisibilityChangedEXTX` is supported.
   `ash` and openxr declare `PFN_vkGetInstanceProcAddr` as different Rust types, so the
   pointer needs a transmute.
10. **monado-service needs `XRT_NO_STDIN=1`** when started without a tty.
    `IPC_EXIT_WHEN_IDLE` and related variables exist for auto-shutdown.
11. Monado can run against a real display while using the simulated HMD. It drives the
    Beyond through a GNOME DRM lease. This is handy for display/pacing tests, but it means
    "simulated" still lights up the headset.

## Recommendations for phase 1

- Keep this architecture: **one overlay session, one Vulkan 1.3 device created through
  OpenXR, multiview dynamic rendering for the environment, quad (or cylinder) layers for
  every 2D panel.** Panels stay sharp because the compositor samples them directly. They
  are never resampled through our projection.
- Add **frames in flight** (2–3 command buffers/UBOs, release images right after submit;
  Monado synchronizes on the client queue). The spike waits on a fence before release to
  stay simple.
- Show or hide the environment projection layer based on main-session visibility events
  plus user mode. Never cover a running game with an opaque projection layer.
- Plan input arbitration explicitly, since both sessions are FOCUSED (finding 2).
- Use `XR_KHR_composition_layer_cylinder` for curved large panels. It is available.
- Build our own controller models. Neither render-model extension exists.
- Shaders: `build.rs` + `glslc` works. Consider `shaderc`/naga in-process to drop the tool
  dependency.
- Panel texture filtering: we use mip_count = 1. For panels viewed from far away, test
  generating mips, or use XR_FB-style supersampling if Monado adds it.
- Test on real lighthouse tracking with the Beyond before committing to panel resolution.
  At 1.6 m a 1 m panel spans ~35°, so 1280 px is roughly 36 px/°, a good match for the
  Beyond.

## Files

- `src/main.rs`: instance/session/swapchains, frame loop, layer submission, toggle, timing, `--dump`
- `src/vulkan.rs`: Vulkan instance/device through `XR_KHR_vulkan_enable2`, validation messenger
- `src/scene.rs`: single pipeline (sky/floor/cube via push-constant mode), multiview, projection math
- `src/panel.rs`: procedural panel texture
- `src/info.rs`: extension/system dump
- `shaders/`: GLSL (`common.glsl`, `scene.vert`, `scene.frag`), compiled by `build.rs` with `glslc`
- `captures/`: readback of one rendered frame (both eyes) and the panel texture
