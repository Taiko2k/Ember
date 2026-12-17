# ![Ember XR](data/branding/ember-xr-readme.png)

Ember is a VR dashboard overlay for the agentic era. It currently works on Linux with OpenXR and Monado in a GNOME session only.

This dashboard tiles your windows and allows you to send them to and from your VR space and desktop. 

This project is alpha quality. Run at your own risk.

## Build

From the repository root:

```sh
rustup target add wasm32-unknown-unknown
tools/build-host.sh     # host + emberctl + both WASM modules (the commands below), picks the voice backend
```

`tools/build-host.sh` uses ROCm/HIP when it is installed and Vulkan otherwise; force one with
`EMBER_VOICE_BACKEND=hip|vulkan|cpu`. It prints the backend it chose and says what to install if
the Vulkan build tools are missing. The same by hand:

```sh
# the host (and emberctl): feature voice-hip (default), voice-vulkan, or neither (CPU only)
PATH=/opt/rocm/bin:$PATH CARGO_TARGET_DIR=target/host cargo build --release -p ember-host
# without ROCm: ... cargo build --release -p ember-host --no-default-features --features voice-vulkan
# the WASM modules: dock + window placement, and the agent widgets
CARGO_TARGET_DIR=target/host cargo build --release --target wasm32-unknown-unknown \
  --manifest-path crates/ember-host/modules/dashboard/Cargo.toml
CARGO_TARGET_DIR=target/host cargo build --release --target wasm32-unknown-unknown \
  --manifest-path crates/ember-host/modules/agent/Cargo.toml
```

Outputs: `target/host/release/ember-host`, `target/host/release/emberctl` and
`target/host/wasm32-unknown-unknown/release/ember_mod_{dashboard,agent}.wasm`.

Enable at most one of `voice-hip` / `voice-vulkan`. If the GPU backend cannot start at run time, the
host retries on the CPU and shows a one-time note (`--voice-cpu` forces the CPU).

**Tests.** Crates run their tests with `cargo test -p <crate>` (e.g. `-p ember-host`, `-p ember-layout`,
`-p ember-ui`). The modules are separate workspaces; run their logic tests natively:
`cargo test --manifest-path crates/ember-host/modules/dashboard/Cargo.toml` (same for `agent`).
Without a headset, `target/host/release/ember-host --headless --fake-bridge --fake-aim` runs the host
with no XR and no GNOME; headset checklists are in `crates/ember-host/TESTING.md`.

## Install

1. **GNOME extension:** `tools/install-extension.sh` links it into
   `$XDG_DATA_HOME/gnome-shell/extensions/` and enables it. Log out and back in.
2. **Speech models (optional):** put `ggml-large-v3-turbo.bin` (final text) and
   `ggml-base.en.bin` (live partials) from whisper.cpp in `$XDG_DATA_HOME/ember/models`
   (default `~/.local/share/ember/models`). Other paths: `--voice-model`, `--voice-partial-model`.
3. **First run, from a terminal:** start Monado, then `tools/ember-host-run.sh`. Approve the
   extension's consent dialog on the desktop. The token is kept in `$XDG_CONFIG_HOME/ember`, so later
   starts don't ask until the binary changes. Log: `$XDG_RUNTIME_DIR/ember-host.log`.
4. **Envision plugin (optional):** `tools/install-envision-host-plugin.sh`, then enable "Ember" in
   Envision's plugin list.

Useful run options (`ember-host --help` lists all): `--direct` (Mutter virtual monitor, no extension,
no input), `--fake-bridge` (canned apps, no GNOME), `--no-voice`, `--no-agent`, `--agent codex|claude`.
The agent backend (`codex` or `claude`) must be on `PATH`.

## Controls

Point with the laser of either controller. The left X button acts like A; the B and Y gestures
differ per hand (from `crates/ember-host/src/input/gestures.rs`).

| Input | Action |
|---|---|
| Menu / system button (either hand) | Show / hide the dashboard (it reappears 1.2 m in front of you) |
| Trigger or A / X | Left click; hold to drag |
| Right B tap | Right click (sent 350 ms after release, so a double tap stays one click) |
| Right B hold (> 300 ms) | Dictation while held; text goes to the window or panel you point at when you release B |
| Right B double-tap and hold | Talk to the agent while held |
| A / X while recording | Cancel the recording |
| Left Y on a window | Right button down / up (held as long as Y is) |
| Left Y double-tap and hold (not on a window) | Grab and move the play space |
| Thumbstick over a window or panel | Scroll |
| Grip or trigger on the orb | Grab and move the agent orb |
| A / X on the orb | Stop the agent |
| Keyboard button (under the launcher's left end) | Show / hide the on-screen keyboard; it types into the focused dashboard window |
| Tap Shift, Ctrl, Alt or AltGr on the keyboard | Holds it down for the next key (tap again to let go) |
| Grip on the keyboard | Move it; showing it again puts it back under the launcher |


On the desktop terminal running `ember-host`: `Enter` toggles the dashboard, `q Enter` or `Ctrl+C`
quits (`pkill -INT ember-host` from elsewhere).
Dev control without a headset: `target/host/release/emberctl` (`capture`, `reload`, `context`,
`stats`, `voice ...`; see `crates/ember-host/README.md`).


