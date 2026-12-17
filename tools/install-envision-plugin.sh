#!/bin/bash
# Registers the rewrite as an Envision plugin, next to the old Ember (ember.desktop), which is left alone.
# Enable it in Envision's plugin list.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
mkdir -p "$data/applications"
install -Dm644 "$root/data/icons/hicolor/scalable/apps/ember-vr.svg" "$data/icons/hicolor/scalable/apps/ember-vr.svg"
cat > "$data/applications/ember-rewrite.desktop" <<ENTRY
[Desktop Entry]
Type=Application
Name=Ember (rewrite)
Comment=VR dashboard for GNOME and Monado, rewrite prototype
Exec="$root/tools/ember-rewrite-run.sh"
Icon=ember-vr
NoDisplay=true
X-XR-Plugin=true
X-XR-Plugin-Exec=$root/tools/ember-rewrite-run.sh
ENTRY
update-desktop-database "$data/applications" 2>/dev/null || true
echo "Installed $data/applications/ember-rewrite.desktop"
