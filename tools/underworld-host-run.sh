#!/bin/bash
# Runs the host (crates/underworld-host) with the dashboard module. Registered in Envision as
# "Underworld" by tools/install-envision-host-plugin.sh; also fine by hand once Monado is up.
# Arguments are passed through (e.g. --fake-bridge, --direct, --headless, --seconds N).
# The in-VR agent is Codex by default (`codex app-server`, uses the Codex ChatGPT login; PATH must
# have `codex`); `--agent claude` runs Claude Code instead, `--fake-agent` replays a recording.
# UNDERWORLD_AGENT_RECORD=FILE records the agent process's raw output lines.
# Log: $XDG_RUNTIME_DIR/underworld-host.log (appended; the host sees stderr is that file and does
# not open it a second time). Dev control: target/host/release/underworldctl.
ROOT="$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)"
LOG="${XDG_RUNTIME_DIR:-/tmp}/underworld-host.log"
BIN="$ROOT/target/host/release/underworld-host"
if [ ! -x "$BIN" ]; then
    echo "underworld-host is not built; run: CARGO_TARGET_DIR=$ROOT/target/host cargo build --release -p underworld-host" >> "$LOG"
    exit 1
fi
DASH="$ROOT/target/host/wasm32-unknown-unknown/release/underworld_mod_dashboard.wasm"
if [ ! -f "$DASH" ]; then
    echo "note: the dashboard module is not built, so there is no dock (cd crates/underworld-host/modules/dashboard && CARGO_TARGET_DIR=$ROOT/target/host cargo build --release --target wasm32-unknown-unknown)" >> "$LOG"
fi
AGENT="$ROOT/target/host/wasm32-unknown-unknown/release/underworld_mod_agent.wasm"
if [ ! -f "$AGENT" ]; then
    echo "note: the agent module is not built, so no transcript widget or bubbles (cd crates/underworld-host/modules/agent && CARGO_TARGET_DIR=$ROOT/target/host cargo build --release --target wasm32-unknown-unknown)" >> "$LOG"
fi
# Only fall back to the system Monado manifest when the caller didn't set one.
: "${XR_RUNTIME_JSON:=/usr/share/openxr/1/openxr_monado.json}"
export XR_RUNTIME_JSON
exec "$BIN" "$@" < /dev/null >> "$LOG" 2>&1
