#!/usr/bin/env python3
"""Put Halcyon in SteamVR's own list of apps for good, so SteamVR knows it when it isn't running.

Build with tools/build-host.sh and quit SteamVR first (it writes its list back when it quits).
Doesn't make Halcyon start with SteamVR: switch that on in SteamVR's settings, under
Startup / Shutdown > Choose Startup Overlay Apps. Undo with tools/uninstall.py.
"""
import json
import os
import sys
from pathlib import Path

sys.dont_write_bytecode = True  # no __pycache__ in the checkout
from uninstall import DATA, STEAMVR_KEY, STEAMVR_MANIFEST, running, steamvr_configs, write_json

ROOT = Path(__file__).resolve().parent.parent


def main():
    if len(sys.argv) > 1:
        print(__doc__.strip())
        sys.exit(0 if sys.argv[1] in ("-h", "--help") else 2)
    exe = ROOT / os.environ.get("CARGO_TARGET_DIR", "target/host") / "release/halcyon-host"
    if not os.access(exe, os.X_OK):
        sys.exit(f"{exe} is missing; run tools/build-host.sh first")
    configs = steamvr_configs()
    if not configs:
        sys.exit("SteamVR's settings were not found. Start SteamVR once, quit it, then run this again.")
    if running("vrserver"):
        sys.exit("SteamVR is running. Quit it first, then run this again.")

    # Read the list before anything is written: a file that can't be understood stays as it is.
    listing = configs[0] / "appconfig.json"
    try:
        conf = json.loads(listing.read_text())
        paths = conf.setdefault("manifest_paths", [])
        if not isinstance(paths, list):
            raise ValueError("manifest_paths is not a list")
    except FileNotFoundError:
        paths = []
        conf = {"manifest_paths": paths}
    except (OSError, ValueError, AttributeError) as e:
        sys.exit(f"could not read {listing}: {e}")

    # The same files the host writes when it starts on SteamVR (src/openvr/manifest.rs).
    STEAMVR_MANIFEST.parent.mkdir(parents=True, exist_ok=True)
    for src in sorted((ROOT / "crates/halcyon-host/openvr").glob("*.json")):
        (STEAMVR_MANIFEST.parent / src.name).write_bytes(src.read_bytes())
    write_json(STEAMVR_MANIFEST, {"source": "builtin", "applications": [{
        "app_key": STEAMVR_KEY,
        "launch_type": "binary",
        "binary_path_linux": str(exe),
        "is_dashboard_overlay": True,
        "action_manifest_path": "actions.json",
        "strings": {"en_us": {"name": "Halcyon"}},
    }]})

    if str(STEAMVR_MANIFEST) in paths:
        print(f"Halcyon is already in {listing}")
    else:
        paths.append(str(STEAMVR_MANIFEST))
        write_json(listing, conf)
        print(f"added Halcyon to {listing}")
    print("To start it with SteamVR, switch it on in SteamVR's settings: Startup / Shutdown > Choose Startup Overlay Apps.")


if __name__ == "__main__":
    main()
