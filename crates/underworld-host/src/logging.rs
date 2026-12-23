//! Logging to stderr AND (unless stderr already is that file, as under
//! tools/underworld-host-run.sh) `$XDG_RUNTIME_DIR/underworld-host.log` (append, timestamped).
//! The demo is often started from Envision or an external terminal whose output is lost,
//! so the file is the record to read afterwards.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub fn log_path() -> PathBuf {
    PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into())).join("underworld-host.log")
}

struct Tee {
    file: Option<Arc<Mutex<File>>>,
}

impl Write for Tee {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::stderr().write_all(buf);
        if let Some(f) = &self.file {
            if let Ok(mut f) = f.lock() {
                let _ = f.write_all(buf);
            }
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        let _ = std::io::stderr().flush();
        if let Some(f) = &self.file {
            if let Ok(mut f) = f.lock() {
                let _ = f.flush();
            }
        }
        Ok(())
    }
}

pub fn init() {
    let path = log_path();
    let file = if stderr_is(&path) { None } else { Some(()) };
    let file = file.and_then(|_| OpenOptions::new().create(true).append(true).open(&path).ok()).map(|f| Arc::new(Mutex::new(f)));
    let opened = file.is_some() || stderr_is(&path);
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,symphonia=off"))
        .format_timestamp_millis()
        .target(env_logger::Target::Pipe(Box::new(Tee { file })))
        .init();
    if opened {
        log::info!("==== underworld-host start (pid {}), log file {} ====", std::process::id(), path.display());
    } else {
        log::warn!("could not open the log file {}; logging to stderr only", path.display());
    }
    log::info!("argv: {:?}", std::env::args().collect::<Vec<_>>());
}

/// Is fd 2 the same file as `path` (same device and inode)?
fn stderr_is(path: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(m) = std::fs::metadata(path) else { return false };
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(2, &mut st) } != 0 {
        return false;
    }
    st.st_dev as u64 == m.dev() && st.st_ino as u64 == m.ino()
}
