#!/bin/bash
# Runs the host (crates/halcyon-host) with the dashboard module. Registered in Envision as
# "Halcyon" by tools/install-envision-host-plugin.sh; also fine by hand once Monado is up.
# Arguments are passed through (e.g. --fake-bridge, --direct, --headless, --seconds N).
# The in-VR agent is Codex by default (`codex app-server`, uses the Codex ChatGPT login; PATH must
# have `codex`); `--agent claude` runs Claude Code instead, `--fake-agent` replays a recording.
# HALCYON_AGENT_RECORD=FILE records the agent process's raw output lines.
# Log: $XDG_RUNTIME_DIR/halcyon-host.log (appended; the host sees stderr is that file and does
# not open it a second time). Dev control: target/host/release/halcyonctl.
ROOT="$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)"
LOG="${XDG_RUNTIME_DIR:-/tmp}/halcyon-host.log"
BIN="$ROOT/target/host/release/halcyon-host"
if [ ! -x "$BIN" ]; then
    echo "halcyon-host is not built; run: CARGO_TARGET_DIR=$ROOT/target/host cargo build --release -p halcyon-host" >> "$LOG"
    exit 1
fi
DASH="$ROOT/target/host/wasm32-unknown-unknown/release/halcyon_mod_dashboard.wasm"
if [ ! -f "$DASH" ]; then
    echo "note: the dashboard module is not built, so there is no dock (cd crates/halcyon-host/modules/dashboard && CARGO_TARGET_DIR=$ROOT/target/host cargo build --release --target wasm32-unknown-unknown)" >> "$LOG"
fi
AGENT="$ROOT/target/host/wasm32-unknown-unknown/release/halcyon_mod_agent.wasm"
if [ ! -f "$AGENT" ]; then
    echo "note: the agent module is not built, so no transcript widget or bubbles (cd crates/halcyon-host/modules/agent && CARGO_TARGET_DIR=$ROOT/target/host cargo build --release --target wasm32-unknown-unknown)" >> "$LOG"
fi
# Only fall back to the system Monado manifest when the caller didn't set one.
: "${XR_RUNTIME_JSON:=/usr/share/openxr/1/openxr_monado.json}"
export XR_RUNTIME_JSON
exec "$BIN" "$@" < /dev/null >> "$LOG" 2>&1
