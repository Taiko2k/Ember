#!/bin/bash
# Starts xr-dashboard against an ALREADY RUNNING Monado (start Monado yourself, e.g. in Envision).
# Arguments are passed through: ./run.sh [--direct] [--show APP_ID] [--size WxH] [--scale S] ...
# Logs go to stdout/stderr. <Enter> toggles the overlay, "q<Enter>" or Ctrl+C quits cleanly.
set -u
ROOT="$(cd "$(dirname "$(readlink -f "$0")")/../.." && pwd)"
export CARGO_TARGET_DIR="$ROOT/target/xr-dash"

# No active_runtime.json is installed on this machine, so the loader needs the manifest.
# Keep one that is already set (Envision sets its own).
: "${XR_RUNTIME_JSON:=/usr/share/openxr/1/openxr_monado.json}"
export XR_RUNTIME_JSON
export RUST_LOG="${RUST_LOG:-info}"
# Never set XRT_WINDOW_PEEK here: it caused an amdgpu queue reset on this machine.

if ! pgrep -x monado-service > /dev/null; then
    echo "run.sh: no monado-service is running. Start Monado first (Envision), then run this again." >&2
    exit 1
fi

BIN="$CARGO_TARGET_DIR/release/xr-dashboard"
if [ ! -x "$BIN" ]; then
    echo "run.sh: building the release binary ..." >&2
    (cd "$ROOT" && cargo build --release -p xr-dashboard) || exit 1
fi
echo "run.sh: XR_RUNTIME_JSON=$XR_RUNTIME_JSON  binary=$BIN" >&2
exec "$BIN" "$@"
