#!/bin/bash
# Registers Underworld (crates/underworld-host + its modules) as the Envision plugin "Underworld". Only writes a
# .desktop file; enable the plugin in Envision's plugin list.
# Before the first start from Envision, run tools/underworld-host-run.sh once from a terminal so the
# GNOME extension's consent dialog for the host binary can be approved (crates/underworld-host/TESTING.md).
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
mkdir -p "$data/applications"
install -Dm644 "$root/data/branding/underworld-mascot-front.png" "$data/icons/hicolor/scalable/apps/underworld-envision.png"
cat > "$data/applications/underworld.desktop" <<ENTRY
[Desktop Entry]
Type=Application
Name=Underworld
Comment=App-centric VR dashboard for GNOME on Monado
Exec="$root/tools/underworld-host-run.sh"
Icon=underworld-envision
NoDisplay=true
X-XR-Plugin=true
X-XR-Plugin-Exec=$root/tools/underworld-host-run.sh
ENTRY
update-desktop-database "$data/applications" 2>/dev/null || true
echo "Installed $data/applications/underworld.desktop"
