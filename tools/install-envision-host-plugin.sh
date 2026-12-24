#!/bin/bash
# Registers Halcyon (crates/halcyon-host + its modules) as the Envision plugin "Halcyon". Only writes a
# .desktop file; enable the plugin in Envision's plugin list.
# Before the first start from Envision, run tools/halcyon-host-run.sh once from a terminal so the
# GNOME extension's consent dialog for the host binary can be approved (crates/halcyon-host/TESTING.md).
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
mkdir -p "$data/applications"
install -Dm644 "$root/data/icons/hicolor/scalable/apps/halcyon-vr.svg" "$data/icons/hicolor/scalable/apps/halcyon-vr.svg"
cat > "$data/applications/halcyon.desktop" <<ENTRY
[Desktop Entry]
Type=Application
Name=Halcyon
Comment=App-centric VR dashboard for GNOME on Monado
Exec="$root/tools/halcyon-host-run.sh"
Icon=halcyon-vr
NoDisplay=true
X-XR-Plugin=true
X-XR-Plugin-Exec=$root/tools/halcyon-host-run.sh
ENTRY
update-desktop-database "$data/applications" 2>/dev/null || true
echo "Installed $data/applications/halcyon.desktop"
