//! Logging to stderr AND `$XDG_RUNTIME_DIR/xr-dashboard.log` (append, timestamped).
//! The demo is often started from Envision or an external terminal whose output is lost,
//! so the file is the record to read afterwards.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub fn log_path() -> PathBuf {
    PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into())).join("xr-dashboard.log")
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
    let file = OpenOptions::new().create(true).append(true).open(&path).ok().map(|f| Arc::new(Mutex::new(f)));
    let opened = file.is_some();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp_millis()
        .target(env_logger::Target::Pipe(Box::new(Tee { file })))
        .init();
    if opened {
        log::info!("==== xr-dashboard start (pid {}), log file {} ====", std::process::id(), path.display());
    } else {
        log::warn!("could not open the log file {}; logging to stderr only", path.display());
    }
    log::info!("argv: {:?}", std::env::args().collect::<Vec<_>>());
}
