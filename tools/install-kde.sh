#!/bin/bash
# Let KDE Plasma start Underworld's bridge (crates/underworld-kde) and let the bridge use KWin.
# Writes two small files into the user's data folder; build with tools/build-host.sh first.
# Nothing to turn on and no need to log out: Underworld starts the bridge when it needs it.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TARGET="${CARGO_TARGET_DIR:-target/host}"
[[ "$TARGET" = /* ]] || TARGET="$ROOT/$TARGET"
BIN="$TARGET/release/underworld-kde-bridge"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
if [[ ! -x "$BIN" ]]; then
    echo "$BIN is missing; run tools/build-host.sh first" >&2
    exit 1
fi
if [[ "$BIN" =~ [^[:alnum:]/._+-] ]]; then
    echo "the path of the checkout has a space or a special character, which KWin's permission check can't match: $BIN" >&2
    exit 1
fi

# KWin offers these interfaces only to programs whose desktop file asks for them.
mkdir -p "$DATA/applications" "$DATA/dbus-1/services"
cat >"$DATA/applications/org.underworld.kde-bridge.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Underworld VR bridge
Comment=Shows windows in VR and passes on input from there
Exec=$BIN
Icon=video-display
NoDisplay=true
X-KDE-Wayland-Interfaces=zkde_screencast_unstable_v1,org_kde_kwin_fake_input,kde_output_management_v2,kde_output_device_registry_v2
EOF
cat >"$DATA/dbus-1/services/org.underworld.Bridge.service" <<EOF
[D-BUS Service]
Name=org.underworld.Bridge
Exec=$BIN
EOF
echo "installed $DATA/applications/org.underworld.kde-bridge.desktop"
echo "installed $DATA/dbus-1/services/org.underworld.Bridge.service"

if [[ -z "${UNDERWORLD_KDE_NO_REFRESH:-}" ]]; then
    # A bridge from before an update would keep running until it is unused for a minute.
    if command -v kbuildsycoca6 >/dev/null; then
        kbuildsycoca6 >/dev/null 2>&1 || true
    fi
    dbus-send --session --type=method_call --dest=org.freedesktop.DBus / org.freedesktop.DBus.ReloadConfig 2>/dev/null || true
    if [[ ":${XDG_CURRENT_DESKTOP:-}:" != *:KDE:* ]]; then
        echo "this session is not KDE Plasma; Underworld uses the bridge once you log into Plasma"
    fi
fi
