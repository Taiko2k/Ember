#!/usr/bin/env python3
"""Undo tools/install-extension.sh, tools/install-kde.sh and tools/install-envision-host-plugin.sh.

  tools/uninstall.py             remove the GNOME extension, the KDE bridge, the Envision plugin and the SteamVR files
  tools/uninstall.py --purge     also delete Underworld's settings, speech models and logs (asks first)
  tools/uninstall.py --dry-run   only show what would be removed

Only removes files Underworld is known to create; anything else in its folders is left and listed.
Never touches the checkout, screenshots, or Monado's, SteamVR's and Envision's own files, apart
from taking Underworld out of Envision's plugin list.
"""
import argparse
import ast
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

UUID = "underworld@underworld.local"
# The current plugin, then the names earlier versions used.
PLUGINS = ["underworld.desktop", "underworld-host.desktop", "underworld-rewrite.desktop"]
RUN_SCRIPTS = ("/tools/underworld-host-run.sh", "/tools/underworld-rewrite-run.sh")
SETTINGS = [
    "settings.toml", "orb.json", "playspace.json", "patchbay-profiles.json", "underworld-host-token",
    "bridge-token", "approved-callers.json", "dashboard/ui-scale.json", "dashboard/window-scale.json",
]
STEAMVR = [
    "underworld.vrmanifest", "actions.json", "bindings_knuckles.json", "bindings_oculus_touch.json",
    "bindings_vive_controller.json", "bindings_holographic_controller.json", "bindings_generic.json",
]
AUDIO_RECOVERY = ("audio-session.json", "patchbay-recovery.json")


def base(var, fallback):
    p = os.environ.get(var, "")
    return Path(p) if os.path.isabs(p) else Path.home() / fallback


DATA = base("XDG_DATA_HOME", ".local/share")
CONFIG = base("XDG_CONFIG_HOME", ".config")
STATE = base("XDG_STATE_HOME", ".local/state")
CACHE = base("XDG_CACHE_HOME", ".cache")
RUNTIME = Path(os.environ.get("XDG_RUNTIME_DIR") or "/tmp")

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
        print(f"left {link}: it is a copy, not the link Underworld installs; delete it yourself")


def kde():
    files = [DATA / "applications/org.underworld.kde-bridge.desktop", DATA / "dbus-1/services/org.underworld.Bridge.service"]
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
            print(f"left {p}: it does not start Underworld from a checkout")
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
            print("note: Envision is running, so Underworld stays in its plugin list. "
                  "Quit Envision and run this again.", file=sys.stderr)
        else:
            print(f"{'would take' if dry else 'took'} Underworld out of the plugin list in {cfg}")
            if not dry:
                conf["xr_plugins"] = keep
                # Write through a link, and never leave a half-written file.
                real = cfg.resolve()
                tmp = real.with_name(f".{real.name}.underworld-{os.getpid()}")
                tmp.write_text(json.dumps(conf, indent=2, ensure_ascii=False))
                shutil.copymode(real, tmp)
                tmp.replace(real)

    for p in ours:
        remove(p)
    if len(ours) == len(PLUGINS):
        remove(DATA / "icons/hicolor/scalable/apps/underworld-envision.png")
        remove(DATA / "icons/hicolor/scalable/apps/underworld-vr.svg")
    if not dry and shutil.which("update-desktop-database") and apps.is_dir():
        subprocess.run(["update-desktop-database", str(apps)], stderr=subprocess.DEVNULL)


def steamvr():
    d = DATA / "underworld/openvr"
    for name in STEAMVR:
        remove(d / name)
    remove_empty(d)


def purge_list():
    files = [CONFIG / "underworld" / n for n in SETTINGS]
    files += [DATA / "underworld/models", DATA / "underworld/audio-session.json"]
    files += [STATE / "underworld/patchbay-recovery.json", STATE / "underworld/patchbay-desktop.json"]
    files += [CACHE / "underworld/env-preview"]
    files += [RUNTIME / n for n in ("underworld-host.log", "underworld-rewrite.log", "underworld-capture")]
    return [f for f in files if there(f)]


def purge(yes):
    files = purge_list()
    if files and not dry and not yes:
        print("\nThis permanently deletes:")
        for f in files:
            print(f"  {f}")
        if any(f.name in AUDIO_RECOVERY for f in files):
            print("The audio files hold the sound setup from before Underworld changed it. If your sound devices\n"
                  "look wrong, answer no, then start and quit Underworld once to put them back.")
        try:
            answer = input("Delete them? [y/N] ")
        except EOFError:
            answer = ""
        if answer.strip().lower() not in ("y", "yes"):
            print("kept Underworld's settings, models and logs")
            return
    for f in files:
        remove(f)
    remove_empty(CONFIG / "underworld/dashboard")
    for root in (CONFIG, DATA, STATE, CACHE):
        remove_empty(root / "underworld")


def leftovers():
    rest = [p for root in (CONFIG, DATA, STATE, CACHE) if (root / "underworld").is_dir() for p in sorted((root / "underworld").iterdir())]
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
    if running("underworld-host") and not dry:
        sys.exit("Underworld is running. Quit it first, then run this again.")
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
