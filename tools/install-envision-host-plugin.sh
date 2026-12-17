#!/bin/bash
# Registers Ember (crates/ember-host + its modules) as the Envision plugin "Ember". Only writes a
# .desktop file; enable the plugin in Envision's plugin list.
# Before the first start from Envision, run tools/ember-host-run.sh once from a terminal so the
# GNOME extension's consent dialog for the host binary can be approved (crates/ember-host/TESTING.md).
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
mkdir -p "$data/applications"
install -Dm644 "$root/data/icons/hicolor/scalable/apps/ember-vr.svg" "$data/icons/hicolor/scalable/apps/ember-vr.svg"
cat > "$data/applications/ember.desktop" <<ENTRY
[Desktop Entry]
Type=Application
Name=Ember
Comment=App-centric VR dashboard for GNOME on Monado
Exec="$root/tools/ember-host-run.sh"
Icon=ember-vr
NoDisplay=true
X-XR-Plugin=true
X-XR-Plugin-Exec=$root/tools/ember-host-run.sh
ENTRY
update-desktop-database "$data/applications" 2>/dev/null || true
echo "Installed $data/applications/ember.desktop"
