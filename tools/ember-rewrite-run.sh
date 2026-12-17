#!/bin/bash
# Entry point for the Envision "Ember (rewrite)" plugin. Envision starts it after Monado is up
# and passes the runtime environment. Log: $XDG_RUNTIME_DIR/ember-rewrite.log
ROOT="$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)"
LOG="${XDG_RUNTIME_DIR:-/tmp}/ember-rewrite.log"
BIN=""
for b in "$ROOT/target/xr-dash/release/xr-dashboard" "$ROOT/target/xr-dash/debug/xr-dashboard"; do
    [ -x "$b" ] && { BIN="$b"; break; }
done
if [ -z "$BIN" ]; then
    echo "xr-dashboard is not built; run: CARGO_TARGET_DIR=$ROOT/target/xr-dash cargo build --release -p xr-dashboard" > "$LOG"
    exit 1
fi
# Only fall back to the system Monado manifest when Envision didn't set one.
: "${XR_RUNTIME_JSON:=/usr/share/openxr/1/openxr_monado.json}"
export XR_RUNTIME_JSON
exec "$BIN" "$@" < /dev/null > "$LOG" 2>&1
