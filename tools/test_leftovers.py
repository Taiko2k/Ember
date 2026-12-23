"""Ends what a test run has left behind. Helpers that the desktop starts by itself, such as gvfs's
wsdd, outlive the session they were started for."""
import os
import select
import signal
import time


def of_run(pid, tmp):
    """All that a run starts inherits TEST_TMP, the run's own temporary folder."""
    try:
        with open(f"/proc/{pid}/environ", "rb") as f:
            return b"TEST_TMP=" + os.fsencode(tmp) in f.read().split(b"\0")
    except OSError:  # gone, or somebody else's
        return False


def end(tmp, patience=2.0):
    """Returns the names of those that were still there."""
    if not tmp or os.environ.get("TEST_TMP") == tmp:
        raise ValueError("only for the process that started the run")
    names = []
    for ask in (signal.SIGTERM, signal.SIGKILL):
        left = []
        for pid in filter(str.isdigit, os.listdir("/proc")):
            if not of_run(pid, tmp):
                continue
            try:
                fd = os.pidfd_open(int(pid))
                # The number may have gone to another process in between; the handle can't.
                if of_run(pid, tmp):
                    if ask == signal.SIGTERM:
                        names.append(open(f"/proc/{pid}/comm").read().strip())
                    signal.pidfd_send_signal(fd, ask)
                    left.append(fd)
                else:
                    os.close(fd)
            except OSError:
                pass
        until = time.monotonic() + patience
        for fd in left:
            select.select([fd], [], [], max(0, until - time.monotonic()))
            os.close(fd)
    return names
