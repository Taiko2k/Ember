//! Files for and from sandboxed apps: the FileTransfer portal (org.freedesktop.portal.Documents).
//! Such an app can't open a plain path; it gets a key that it trades for paths it may read.

use std::collections::HashMap;
use std::fs::File;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use anyhow::{Context, Result};
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{Fd, Value};

pub const MIME: &str = "application/vnd.portal.filetransfer";

fn proxy(conn: &Connection) -> zbus::Result<Proxy<'_>> {
    Proxy::new(conn, "org.freedesktop.portal.Documents", "/org/freedesktop/portal/documents", "org.freedesktop.portal.FileTransfer")
}

/// Offers the files (read only) and returns the key. The transfer lives as long as `conn`.
pub fn offer(conn: &Connection, paths: &[PathBuf]) -> Result<String> {
    let p = proxy(conn)?;
    let options = HashMap::from([("writable", Value::from(false)), ("autostop", Value::from(true))]);
    let key: String = p.call("StartTransfer", &(options,)).context("StartTransfer")?;
    let files: Vec<File> = paths
        .iter()
        .map(|f| File::options().read(true).custom_flags(libc::O_PATH | libc::O_CLOEXEC).open(f))
        .collect::<Result<_, _>>()?;
    // The portal takes at most 16 files a call.
    for some in files.chunks(16) {
        let fds: Vec<Fd> = some.iter().map(Fd::from).collect();
        let _: () = p.call("AddFiles", &(key.as_str(), fds, HashMap::<&str, Value>::new())).context("AddFiles")?;
    }
    Ok(key)
}

pub fn retrieve(key: &str) -> Result<Vec<PathBuf>> {
    let conn = Connection::session()?;
    let files: Vec<String> = proxy(&conn)?.call("RetrieveFiles", &(key, HashMap::<&str, Value>::new())).context("RetrieveFiles")?;
    Ok(files.into_iter().map(PathBuf::from).collect())
}
