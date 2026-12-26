"""Recognises a ComfyUI on this machine and runs it. Never installs or changes anything in it."""

import collections
import os
import shutil
import socket
import subprocess
import sys
import threading
import time

# ComfyUI's own default. The tests use another one, to stay away from a real ComfyUI.
DEFAULT_PORT = int(os.environ.get("HALCYON_COMFY_PORT", "8188"))
TAIL_LINES = 60
FILES = ("main.py", "nodes.py", "server.py", "execution.py")
MAX_FOLDERS = 400        # how many are looked at below the one that was pointed at
# What ComfyUI can't start without, as seen by the Python that is to run it.
PROBE = ("import importlib.util as u, sys; "
         "sys.exit(any(u.find_spec(m) is None for m in ('torch', 'aiohttp', 'safetensors')))")


class InstallError(Exception):
    """The text is for the user."""


def missing(folder):
    """What a ComfyUI folder has that this one hasn't."""
    lacking = [name for name in FILES if not os.path.isfile(os.path.join(folder, name))]
    return lacking + ([] if os.path.isdir(os.path.join(folder, "comfy")) else ["the folder comfy"])


def _below(folder):
    try:
        with os.scandir(folder) as entries:
            return sorted(e.path for e in entries
                          if not e.name.startswith(".") and e.is_dir())[:MAX_FOLDERS]
    except OSError:
        return []


def find(path):
    """The ComfyUI folder at, around or in the folder the user pointed at."""
    path = os.path.abspath(path)
    if not os.path.isdir(path):
        raise InstallError("That folder can't be opened.")
    up = os.path.dirname(path)
    for folder in (path, up, os.path.dirname(up)):
        if not missing(folder):
            return folder
    level = [path]
    for _ in range(2):
        level = [f for parent in level for f in _below(parent)][:MAX_FOLDERS]
        found = [folder for folder in level if not missing(folder)]
        if len(found) > 1:
            raise InstallError("There are several ComfyUI installations in this folder. Choose one of them.")
        if found:
            return found[0]
    lacking = missing(path)
    if len(lacking) <= 2:
        raise InstallError(f"This ComfyUI is not complete: {' and '.join(lacking)} missing.")
    raise InstallError("This is not a ComfyUI folder: it has no " + ", ".join(lacking) + ".")


def python_for(folder):
    """The installation's own Python if it has one, else one that has what it needs."""
    parent = os.path.dirname(folder)
    for place in (folder, parent):
        for name in (".venv", "venv", "env"):
            python = os.path.join(place, name, "bin", "python")
            if os.access(python, os.X_OK):
                return python
    for name in ("python_embeded", "python_embedded", "python"):   # portable layouts
        python = os.path.join(parent, name, "bin", "python3")
        if os.access(python, os.X_OK):
            return python
    for python in dict.fromkeys(filter(None, (shutil.which("python3"), shutil.which("python")))):
        try:
            if subprocess.run([python, "-c", PROBE], cwd="/", timeout=20, env=_environment(),
                              stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL).returncode == 0:
                return python
        except (OSError, subprocess.TimeoutExpired):
            pass
    raise InstallError("There is no Python with the packages ComfyUI needs, such as PyTorch.")


def _environment():
    drop = ("PYTHONHOME", "PYTHONPATH", "VIRTUAL_ENV", "PYTHONDONTWRITEBYTECODE")
    return {k: v for k, v in os.environ.items() if k not in drop} | {"PYTHONUNBUFFERED": "1"}


def free_port(wanted=DEFAULT_PORT):
    """`wanted` if nothing uses it, else one the system picks."""
    for port in (wanted, 0):
        with socket.socket() as sock:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            try:
                sock.bind(("127.0.0.1", port))
                return sock.getsockname()[1]
            except OSError:
                continue
    raise InstallError("There is no free port for ComfyUI.")


def listeners(port):
    """The programs that listen on this port of this machine, by the system's own records
    (proc(5)). Only those of the same user are found."""
    sockets = set()
    for table in ("/proc/net/tcp", "/proc/net/tcp6"):
        try:
            with open(table, encoding="ascii") as file:
                rows = [line.split() for line in file][1:]
        except OSError:
            continue
        sockets |= {f"socket:[{row[9]}]" for row in rows
                    if row[3] == "0A" and int(row[1].rpartition(":")[2], 16) == port}   # 0A: listening
    for pid in filter(str.isdigit, os.listdir("/proc")) if sockets else ():
        try:
            with os.scandir(f"/proc/{pid}/fd") as handles:
                if not any(os.readlink(handle.path) in sockets for handle in handles):
                    continue
        except OSError:
            continue   # it has ended, or belongs to someone else
        yield pid


def bytes_read(pid):
    """What a program has read from the disk since it started, or None."""
    try:
        with open(f"/proc/{pid}/io", encoding="ascii") as file:
            return next(int(line.split()[1]) for line in file if line.startswith("read_bytes:"))
    except (OSError, ValueError, StopIteration):
        return None


def serving(port):
    """The ComfyUI folder of the program that listens on this port of this machine,
    or None if that isn't certain. Works for programs of the same user.

    It doesn't go by what the server says: behind a tunnel or in a container, its paths
    would be those of another system.
    """
    folders = set()
    for pid in listeners(port):
        here = f"/proc/{pid}/"
        try:
            if not os.path.samefile(here + "root", "/"):
                return None
            with open(here + "cmdline", "rb") as file:
                arguments = file.read(65536).split(b"\0")
            script = next((a for a in arguments if os.path.basename(a) == b"main.py"), None)
            if script is None:
                return None
            folders.add(os.path.realpath(os.path.dirname(
                os.path.join(os.readlink(here + "cwd"), os.fsdecode(script)))))
        except OSError:
            continue   # it has ended, or belongs to someone else
    folder = folders.pop() if len(folders) == 1 else None
    return folder if folder and not missing(folder) else None


def apart():
    """What to put before a command so that systemd counts it as an app of its own, or nothing.

    When the computer's memory runs out and something is killed, systemd ends the rest of that app
    with it. ComfyUI is the likeliest one, and would take the whole VR session along.
    """
    words = ["systemd-run", "--user", "--scope", "--quiet", "--collect", "--description=ComfyUI for Halcyon", "--"]
    try:
        done = subprocess.run([*words, "true"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL, timeout=3)
    except (OSError, subprocess.TimeoutExpired):
        return []
    return words if done.returncode == 0 else []


class Child:
    """A ComfyUI that this scaffold started, reachable from this machine only."""

    def __init__(self, folder):
        self.folder = folder
        self.port = free_port()
        self.lines = collections.deque(maxlen=TAIL_LINES)
        self.last_sign = time.monotonic()
        self.command = [python_for(folder), "main.py", "--listen", "127.0.0.1",
                        "--port", str(self.port), "--disable-auto-launch"]
        keeper = os.path.join(os.path.dirname(os.path.abspath(__file__)), "keeper.py")
        try:
            self.process = subprocess.Popen(
                [*apart(), sys.executable, "-B", keeper, *self.command],
                cwd=folder, env=_environment(), start_new_session=True,
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            )
        except OSError as error:
            raise InstallError("ComfyUI could not be started.") from error
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self):
        # In pieces, so that a program writing one endless line can't fill the memory.
        while piece := self.process.stdout.read1(4096):
            self.last_sign = time.monotonic()
            for line in piece.decode("utf-8", "replace").splitlines():
                if line.strip():
                    self.lines.append(line.strip()[:500])

    def running(self):
        return self.process.poll() is None

    def output(self):
        """The last things it said, for the agent."""
        self.reader.join(0.5 if not self.running() else 0)
        return "\n".join(list(self.lines))

    def reason(self):
        """One short line on why it ended."""
        lines = self.output().splitlines()
        return lines[-1][:160] if lines else "it ended without saying why"

    def stop(self):
        """Returns at once; the keeper ends the whole process group."""
        try:
            self.process.stdin.close()
        except OSError:
            pass


def part(folder, which, words):
    """The folder of the "models" or the "outputs" of an installation that was
    started with `words`. These can be moved elsewhere with an option."""
    def option(name):
        for at, word in enumerate(words):
            if word == name and at + 1 < len(words):
                return words[at + 1]
            if word.startswith(name + "="):
                return word[len(name) + 1:]
        return None

    if which == "outputs" and (moved := option("--output-directory")):
        return os.path.normpath(os.path.join(folder, moved))
    base = os.path.join(folder, option("--base-directory") or "")
    return os.path.normpath(os.path.join(base, "output" if which == "outputs" else "models"))
