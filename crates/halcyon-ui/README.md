# Halcyon UI

The module owns the widget tree, flex and grid layout, hit testing, and text shaping.
`Ui::update()` returns a display list only when its visible contents change. Build the tree
from application state and keep widget IDs for local updates. Use `Ui::advance_motion(dt_ms)`
before an update to animate hover and press fills. Its return value indicates whether the
transition needs another frame.

Halcyon Float is built in: flat slate sheets (`Div::surface`, `sheet.*` tokens) with soft
shadows, and glass kept as an opt-in material (`[glass.clear]` for the keyboard and menus).
Frosted Light changes the palette, typography, spacing, silhouettes, elevation, and glass
lighting. `Ui::reload_theme(toml)` validates a fresh
override over the built-in defaults. On a successful change it clears the widget tree so
the module can rebuild it from its application state. An invalid edit leaves the live
theme and tree intact. The theme can set font families from the shared font table.
Panel content and arrangement, built-in SVG paths, and the glass shader's optical model
are controlled by module layout, assets, and shaders respectively.

## Font

The bundled [AdwaitaSans-Regular.ttf](fonts/AdwaitaSans-Regular.ttf) is the variable-weight
upright face from Arch Linux's `adwaita-fonts 51.0-2`, installed at
`/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf`. Its SHA-256 is
`8381c33b9a44f066f2b99dba3d416a2342891e28c956a35dfd8d16ee2987e6d4`.
The font is distributed under the [SIL Open Font License 1.1](fonts/LICENSE).
The default `embed-font` feature makes the build independent of system fonts.
`Fonts::embedded()` supplies the same bytes on native and Wasm. For additional scripts,
construct an identical ordered `Fonts::new` table on both sides. The renderer checks the
ordered table fingerprint before reading glyph IDs.

The embedded font table starts with Adwaita Sans and falls back to
[Noto Sans CJK JP Regular 2.004](https://github.com/notofonts/noto-cjk/releases/tag/Sans2.004)
for Japanese text in every UI language. The bundled OpenType file contains the Japanese
face from the upstream Regular collection. See [the OFL](fonts/NotoSansCJK-LICENSE).
Rebuild the host and Wasm modules together after changing the table so that glyph IDs
and the font-table fingerprint agree.

## Headless preview and Wasm sample

From the workspace root, with a Vulkan 1.3 driver available for the preview:

```sh
export CARGO_TARGET_DIR=<repo>/target/ui
cargo test -p halcyon-ui -p halcyon-proto --features halcyon-ui/render
cargo run --release -p halcyon-ui --features render --bin ui-preview
cargo build -p halcyon-ui --target wasm32-unknown-unknown
CARGO_PROFILE_RELEASE_STRIP=symbols CARGO_PROFILE_RELEASE_INCREMENTAL=true \
  cargo build --release -p halcyon-ui --target wasm32-unknown-unknown --example wasm-panel
```

`ui-preview` writes four PNGs under `preview/` (not committed). It resolves the sample apps through
their desktop entry and the installed icon themes, with a text initial for a missing icon.
The launcher is composited over a synthetic backdrop at the reference canvas size.
The timings separate CPU instance/atlas work from Vulkan timestamps and exclude PNG encoding.
The first draw includes driver first-use costs. Set `HALCYON_UI_REQUIRE_VULKAN=1` to require
the Vulkan readback test to run even on a machine with no driver.

## Native host integration

1. Add `halcyon-ui` with `render` to `halcyon-host` and update the workspace lockfile.
   Display-list version 2 changes postcard layout. Bump `halcyon_proto::ABI_VERSION` in
   `halcyon-proto/src/lib.rs`, then rebuild the host and every guest together, including the
   host's hello module. Route invalid lists through the host's existing error handling.
2. Replace the first-rectangle stand-in in `halcyon-host/src/panels/module_panels.rs`.
   Retain the complete `PanelDesc.display` per module/panel. Use `Renderer::target_size`
   in place of the current rounded allocation and recreate the swapchain when the extent
   changes. On a graphics queue with timestamps, initialize the renderer with
   the live Vulkan 1.3 device, dynamic rendering, the agreed font bytes, and an
   `ImageSource`. Resolve app and symbolic icons and namespace other image IDs by module.
3. Acquire/wait for the XR image and call `Renderer::wrap_target` with its current layout,
   `R8G8B8A8_SRGB` view, exact extent, and XR's required release layout
   (`COLOR_ATTACHMENT_OPTIMAL` in the current host). For a footprint-sized surface, use
   `Renderer::scaled_target_size` to allocate and `set_next_raster` to pass the output scale
   and transparent border. Glyphs, shapes, and icons render at that scale while input stays
   in logical panel pixels. Render before releasing the image.
   The current renderer submits synchronously, so serialize its queue access with your other
   submissions. Submit the quad with `BLEND_TEXTURE_SOURCE_ALPHA` and premultiplied alpha.
4. Send input in logical panel pixels, including leave and release for the captured pointer.
   Keep the last successful panel image while the module is busy. Redraw on a changed
   display list, a new target, or a relevant glass lighting/pose change. Pass the common
   headset-centre `GlassView` and a synchronized, prefiltered environment view via
   `render_with_radiance`, or use an uploaded or neutral radiance map with `render`.
   Uploaded maps (`create_environment`) live until `destroy_environment`; when the lighting
   changes (e.g. an environment reload) use `replace_environment(old, ..)`, which frees the
   old map only after the new upload succeeded. Rendering is synchronous, so a map is free
   to destroy whenever `render` has returned.
   Feed overlay mode to the module so it can select a less transmissive glass preset.
5. Watch theme files in the host and add a theme-data event to the guest protocol so
   running guests get fresh TOML, including on init/reload. Rebuild the guest UI only after
   a successful `Ui::reload_theme`. For development shader edits call `reload_shaders`
   and mark retained panels dirty after a successful pipeline swap.
