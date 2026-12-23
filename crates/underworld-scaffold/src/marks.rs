//! Finding the processes a scaffold started, wherever they went, by a mark in their environment.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const NAME: &str = "UNDERWORLD_SCAFFOLD_RUN";

/// A new `NAME=value` that no other process has.
pub(crate) fn new_mark() -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    // Ends with a letter, so that no mark is the beginning of another.
    format!("{NAME}={}-{now}-{}x", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed))
}

/// Kills all processes with this mark. Looks again until there are none, because one may just have started
/// another, but not for long.
pub(crate) fn kill_marked(mark: &str) {
    for _ in 0..20 {
        let mut any = false;
        for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            if let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) {
                any |= has_mark(pid, mark) && kill(pid, mark);
            }
        }
        if !any {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A process that has ended has an empty environment here; those of other users can't be read.
fn has_mark(pid: i32, mark: &str) -> bool {
    std::fs::read(format!("/proc/{pid}/environ"))
        .is_ok_and(|environment| environment.split(|b| *b == 0).any(|v| v == mark.as_bytes()))
}

/// Kills through a handle, looking at the mark again once it is held, so that a process that took over the
/// number in between is never hit.
fn kill(pid: i32, mark: &str) -> bool {
    // SAFETY: plain system calls; the handle is ours and closed below.
    unsafe {
        let handle = libc::syscall(libc::SYS_pidfd_open, pid, 0) as i32;
        if handle < 0 {
            return false;
        }
        let ours = has_mark(pid, mark);
        if ours {
            libc::syscall(libc::SYS_pidfd_send_signal, handle, libc::SIGKILL, std::ptr::null::<libc::siginfo_t>(), 0);
        }
        libc::close(handle);
        ours
    }
}
