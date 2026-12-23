//! `text/uri-list` (RFC 2483) and `file://` URIs.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// The local files of a `text/uri-list`. Comments and other schemes are left out.
pub fn parse(list: &[u8]) -> Vec<PathBuf> {
    list.split(|b| *b == b'\n').filter_map(|line| path_of(line.trim_ascii())).collect()
}

/// `file:///path`, `file://localhost/path` or `file:/path`.
fn path_of(uri: &[u8]) -> Option<PathBuf> {
    let rest = uri.get(..5).filter(|s| s.eq_ignore_ascii_case(b"file:")).map(|_| &uri[5..])?;
    let path = match rest.strip_prefix(b"//") {
        Some(r) => r.strip_prefix(b"localhost").unwrap_or(r),
        None => rest,
    };
    if path.first() != Some(&b'/') {
        return None;
    }
    let mut out = Vec::with_capacity(path.len());
    let mut i = 0;
    while i < path.len() {
        let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16));
        match (path[i], hex(path.get(i + 1)), hex(path.get(i + 2))) {
            (b'%', Some(a), Some(b)) => {
                out.push((a * 16 + b) as u8);
                i += 3;
            }
            (b, ..) => {
                out.push(b);
                i += 1;
            }
        }
    }
    (!out.contains(&0)).then(|| PathBuf::from(OsString::from_vec(out)))
}

pub fn uri(path: &Path) -> String {
    let mut s = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~!$&'()*+,;=:@".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

pub fn list(paths: &[PathBuf]) -> String {
    paths.iter().map(|p| uri(p) + "\r\n").collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_round_trips() {
        let paths: Vec<PathBuf> = ["/a/b c.png", "/ü/100%#?.txt", "/new\nline"].iter().map(PathBuf::from).collect();
        assert_eq!(parse(list(&paths).as_bytes()), paths);
    }

    #[test]
    fn only_local_files_are_taken() {
        let l = b"# comment\r\nfile:///a%20b\r\nhttps://example.org/x\r\nfile://localhost/c\r\nfile:/d\nfile://server/share\r\nfile:///bad%00\r\n\r\n";
        assert_eq!(parse(l), ["/a b", "/c", "/d"].map(PathBuf::from));
    }

    #[test]
    fn a_stray_percent_is_kept() {
        assert_eq!(parse(b"file:///50%"), [PathBuf::from("/50%")]);
    }
}
