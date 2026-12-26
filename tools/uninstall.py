#!/usr/bin/env python3
"""Undo tools/install-extension.sh, install-kde.sh, install-envision-host-plugin.sh and install-steamvr.py.

  tools/uninstall.py             remove the GNOME extension, the KDE bridge, the Envision plugin and the SteamVR entry
  tools/uninstall.py --purge     also delete Halcyon's settings, speech models and logs (asks first)
  tools/uninstall.py --dry-run   only show what would be removed

Only removes files Halcyon is known to create; anything else in its folders is left and listed.
Never touches the checkout, screenshots, or Monado's, SteamVR's and Envision's own files, apart
from taking Halcyon out of Envision's plugin list and SteamVR's app list.
"""
import argparse
import ast
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

UUID = "halcyon@halcyon.local"
# The current plugin, then the names earlier versions used.
PLUGINS = ["halcyon.desktop", "halcyon-host.desktop", "halcyon-rewrite.desktop"]
RUN_SCRIPTS = ("/tools/halcyon-host-run.sh", "/tools/halcyon-rewrite-run.sh")
SETTINGS = [
    "settings.toml", "orb.json", "playspace.json", "patchbay-profiles.json", "halcyon-host-token",
    "bridge-token", "approved-callers.json", "dashboard/ui-scale.json", "dashboard/window-scale.json",
]
STEAMVR = [
    "halcyon.vrmanifest", "actions.json", "bindings_knuckles.json", "bindings_oculus_touch.json",
    "bindings_vive_controller.json", "bindings_holographic_controller.json", "bindings_generic.json",
]
STEAMVR_KEY = "org.halcyon.host"
AUDIO_RECOVERY = ("audio-session.json", "patchbay-recovery.json")


def base(var, fallback):
    p = os.environ.get(var, "")
    return Path(p) if os.path.isabs(p) else Path.home() / fallback


DATA = base("XDG_DATA_HOME", ".local/share")
CONFIG = base("XDG_CONFIG_HOME", ".config")
STATE = base("XDG_STATE_HOME", ".local/state")
CACHE = base("XDG_CACHE_HOME", ".cache")
RUNTIME = Path(os.environ.get("XDG_RUNTIME_DIR") or "/tmp")
STEAMVR_MANIFEST = DATA / "halcyon/openvr/halcyon.vrmanifest"

dry = False


def running(name):
    for p in Path("/proc").glob("[0-9]*"):
        try:
            if p.stat().st_uid == os.getuid() and (p / "comm").read_text().strip() == name:
                return True
        except OSError:
            pass
    return False


def there(p):
    return p.is_symlink() or p.exists()


def remove(p):
    """Delete a file, a link (never what it points to) or a folder, if it exists."""
    if not there(p):
        return
    print(f"{'would remove' if dry else 'removed'} {p}")
    if dry:
        return
    if p.is_dir() and not p.is_symlink():
        shutil.rmtree(p)
    else:
        p.unlink()


def remove_empty(p):
    if not dry and p.is_dir() and not p.is_symlink() and not any(p.iterdir()):
        p.rmdir()
        print(f"removed {p}")


def write_json(p, value):
    """Write through a link, and never leave a half-written file."""
    real = p.resolve()
    tmp = real.with_name(f".{real.name}.halcyon-{os.getpid()}")
    tmp.write_text(json.dumps(value, indent=2, ensure_ascii=False))
    if real.exists():
        shutil.copymode(real, tmp)
    tmp.replace(real)


def steamvr_configs():
    """SteamVR's settings folders, the one in use first."""
    listing = CONFIG / "openvr/openvrpaths.vrpath"
    try:
        dirs = json.loads(listing.read_text()).get("config") or []
        return [Path(d) for d in dirs if Path(d).is_dir()]
    except FileNotFoundError:
        return []
    except (OSError, ValueError, AttributeError, TypeError) as e:
        print(f"note: could not read {listing}: {e}", file=sys.stderr)
        return []


def extension():
    # Taking it out of the list also switches it off in the running session.
    for key in ("enabled-extensions", "disabled-extensions"):
        try:
            out = subprocess.run(["gsettings", "get", "org.gnome.shell", key], capture_output=True, text=True, check=True)
            ids = ast.literal_eval(out.stdout.strip().removeprefix("@as "))
            if UUID in ids:
                print(f"{'would take' if dry else 'took'} {UUID} out of GNOME's {key}")
                if not dry:
                    subprocess.run(["gsettings", "set", "org.gnome.shell", key, str([i for i in ids if i != UUID])], check=True)
        except (OSError, subprocess.CalledProcessError, ValueError, SyntaxError) as e:
            print(f"note: could not update GNOME's {key}: {e}", file=sys.stderr)
    link = DATA / "gnome-shell/extensions" / UUID
    if link.is_symlink():
        remove(link)
    elif link.exists():
        print(f"left {link}: it is a copy, not the link Halcyon installs; delete it yourself")


def kde():
    files = [DATA / "applications/org.halcyon.kde-bridge.desktop", DATA / "dbus-1/services/org.halcyon.Bridge.service"]
    found = any(there(f) for f in files)
    for f in files:
        remove(f)
    if found and not dry and shutil.which("kbuildsycoca6"):
        subprocess.run(["kbuildsycoca6"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def envision():
    apps = DATA / "applications"
    ours = []
    for name in PLUGINS:
        p = apps / name
        if p.is_file() and not any(s in p.read_text(errors="replace") for s in RUN_SCRIPTS):
            print(f"left {p}: it does not start Halcyon from a checkout")
            continue
        ours.append(p)

    cfg = CONFIG / "envision/envision.json"
    try:
        conf = json.loads(cfg.read_text())
        plugins = conf.get("xr_plugins") or []
        keep = [p for p in plugins if Path(str(p)) not in ours]
    except FileNotFoundError:
        plugins = keep = []
    except (OSError, ValueError, AttributeError) as e:
        print(f"note: could not read {cfg}: {e}", file=sys.stderr)
        plugins = keep = []
    if keep != plugins:
        if running("envision"):
            print("note: Envision is running, so Halcyon stays in its plugin list. "
                  "Quit Envision and run this again.", file=sys.stderr)
        else:
            print(f"{'would take' if dry else 'took'} Halcyon out of the plugin list in {cfg}")
            if not dry:
                conf["xr_plugins"] = keep
                write_json(cfg, conf)

    for p in ours:
        remove(p)
    if len(ours) == len(PLUGINS):
        remove(DATA / "icons/hicolor/scalable/apps/halcyon-vr.svg")
    if not dry and shutil.which("update-desktop-database") and apps.is_dir():
        subprocess.run(["update-desktop-database", str(apps)], stderr=subprocess.DEVNULL)


def steamvr():
    for folder in steamvr_configs():
        listing = folder / "appconfig.json"
        own = folder / f"vrappconfig/{STEAMVR_KEY}.vrappconfig"  # whether SteamVR starts it
        try:
            conf = json.loads(listing.read_text())
            paths = conf.get("manifest_paths") or []
            keep = [p for p in paths if p != str(STEAMVR_MANIFEST)]
        except FileNotFoundError:
            paths = keep = []
        except (OSError, ValueError, AttributeError, TypeError) as e:
            print(f"note: could not read {listing}: {e}", file=sys.stderr)
            paths = keep = []
        if keep == paths and not there(own):
            continue
        # SteamVR writes its list back when it quits.
        if running("vrserver"):
            print("note: SteamVR is running, so Halcyon stays in its app list. "
                  "Quit SteamVR and run this again.", file=sys.stderr)
            continue
        if keep != paths:
            print(f"{'would take' if dry else 'took'} Halcyon out of the app list in {listing}")
            if not dry:
                conf["manifest_paths"] = keep
                write_json(listing, conf)
        remove(own)
    d = DATA / "halcyon/openvr"
    for name in STEAMVR:
        remove(d / name)
    remove_empty(d)


def purge_list():
    files = [CONFIG / "halcyon" / n for n in SETTINGS]
    files += [DATA / "halcyon/models", DATA / "halcyon/audio-session.json"]
    files += [STATE / "halcyon/patchbay-recovery.json", STATE / "halcyon/patchbay-desktop.json"]
    files += [CACHE / "halcyon/env-preview"]
    files += [RUNTIME / n for n in ("halcyon-host.log", "halcyon-rewrite.log", "halcyon-capture")]
    return [f for f in files if there(f)]


def purge(yes):
    files = purge_list()
    if files and not dry and not yes:
        print("\nThis permanently deletes:")
        for f in files:
            print(f"  {f}")
        if any(f.name in AUDIO_RECOVERY for f in files):
            print("The audio files hold the sound setup from before Halcyon changed it. If your sound devices\n"
                  "look wrong, answer no, then start and quit Halcyon once to put them back.")
        try:
            answer = input("Delete them? [y/N] ")
        except EOFError:
            answer = ""
        if answer.strip().lower() not in ("y", "yes"):
            print("kept Halcyon's settings, models and logs")
            return
    for f in files:
        remove(f)
    remove_empty(CONFIG / "halcyon/dashboard")
    for root in (CONFIG, DATA, STATE, CACHE):
        remove_empty(root / "halcyon")


def leftovers():
    rest = [p for root in (CONFIG, DATA, STATE, CACHE) if (root / "halcyon").is_dir() for p in sorted((root / "halcyon").iterdir())]
    if rest:
        print("\nStill there:")
        for p in rest:
            print(f"  {p}")


def main():
    global dry
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--purge", action="store_true", help="also delete settings, speech models and logs")
    ap.add_argument("--dry-run", action="store_true", help="only show what would be removed")
    ap.add_argument("--yes", action="store_true", help="do not ask before --purge deletes")
    args = ap.parse_args()
    dry = args.dry_run
    if running("halcyon-host") and not dry:
        sys.exit("Halcyon is running. Quit it first, then run this again.")
    had_extension = there(DATA / "gnome-shell/extensions" / UUID)
    extension()
    kde()
    envision()
    steamvr()
    if args.purge:
        purge(args.yes)
    if not dry:
        leftovers()
        print("\nDone." + (" Log out and back in to finish unloading the GNOME extension." if had_extension else ""))


if __name__ == "__main__":
    main()
