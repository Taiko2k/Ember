#!/bin/bash
# Link the Halcyon extension into the user's GNOME Shell extensions folder.
# A running GNOME session only notices a newly installed extension after you log out and back in.
set -euo pipefail
SRC="$(cd "$(dirname "$0")/.." && pwd)/gnome-extension/halcyon@halcyon.local"
DEST="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/halcyon@halcyon.local"
mkdir -p "$(dirname "$DEST")"
if [[ -L "$DEST" || ! -e "$DEST" ]]; then
    ln -sfn "$SRC" "$DEST"
    echo "linked $DEST -> $SRC"
else
    echo "$DEST exists and is not a symlink; leaving it alone" >&2
    exit 1
fi

# Turn the extension on (it takes effect after the next login).
if command -v gnome-extensions >/dev/null; then
    gnome-extensions enable halcyon@halcyon.local 2>/dev/null || echo "after logging back in, run: gnome-extensions enable halcyon@halcyon.local"
fi
