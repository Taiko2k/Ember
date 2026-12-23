#!/bin/bash
# Link the Underworld extension into the user's GNOME Shell extensions folder.
# A running GNOME session only notices a newly installed extension after you log out and back in.
set -euo pipefail
SRC="$(cd "$(dirname "$0")/.." && pwd)/gnome-extension/underworld@underworld.local"
DEST="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/underworld@underworld.local"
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
    gnome-extensions enable underworld@underworld.local 2>/dev/null || echo "after logging back in, run: gnome-extensions enable underworld@underworld.local"
fi
