"""Runs ComfyUI for the scaffold and stops it when the scaffold ends.

Usage: keeper.py PROGRAM ARGUMENT...
Its stdin is a pipe that the scaffold holds open and never writes to. When that
closes, for whatever reason (also a crash), ComfyUI is stopped.
It is also the first to go if the computer runs out of memory.
"""

import os
import signal
import subprocess
import sys
import threading


def go_first():
    """If the memory runs out, the system is to end ComfyUI rather than something of the desktop."""
    try:
        with open("/proc/self/oom_score_adj", "r+", encoding="ascii") as file:
            if int(file.read()) < 500:
                file.seek(0)
                file.write("500")
    except (OSError, ValueError):
        pass


def main():
    go_first()
    child = subprocess.Popen(sys.argv[1:], stdin=subprocess.DEVNULL, start_new_session=True)

    def watch():
        while os.read(0, 4096):
            pass
        for sign, patience in ((signal.SIGTERM, 5), (signal.SIGKILL, 5)):
            if child.poll() is not None:
                return
            try:
                os.killpg(child.pid, sign)
                child.wait(patience)
            except (ProcessLookupError, subprocess.TimeoutExpired):
                pass

    threading.Thread(target=watch, daemon=True).start()
    code = child.wait()
    # 128 + n is how a shell reports a program ended by signal n.
    sys.exit(code if code >= 0 else 128 - code)


if __name__ == "__main__":
    main()
