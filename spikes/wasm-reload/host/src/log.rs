//! Tiny line logger: `<epoch_ns> TAG key=value ...`. Epoch ns so reload-test.sh can compare
//! host timestamps with `date +%s%N` from the shell.

use std::time::{SystemTime, UNIX_EPOCH};

pub fn epoch_ns() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
}

#[macro_export]
macro_rules! log {
    ($tag:expr, $($arg:tt)*) => {
        println!("{} {} {}", $crate::log::epoch_ns(), $tag, format!($($arg)*))
    };
}

/// Resident set size in KiB (from /proc), for the leak check.
pub fn rss_kb() -> u64 {
    std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
        .map(|pages| pages * 4)
        .unwrap_or(0)
}
