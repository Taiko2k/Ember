//! Who may use the bridge. The same rules and the same file of approvals as the GNOME extension:
//! a program the user allowed holds a token, of which only the hash is stored.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub fn config_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("underworld")
}

pub fn xdg(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(fallback))
}

/// Written by tools/kde-test.py into its private config; only honoured on KWin's virtual outputs.
pub fn test_trust() -> bool {
    config_dir().join("trust-all-callers-in-headless-test-shell").exists()
}

pub fn hex_sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn random_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The program behind a process. Its path only means something in our own mount namespace: a
/// Flatpak, Snap or container can put anything at any path inside its own.
pub fn exe_of(pid: u32) -> Result<String> {
    let ns = |p: &str| fs::read_link(format!("/proc/{p}/ns/mnt"));
    if ns(&pid.to_string())? != ns("self")? {
        bail!("programs in another mount namespace (Flatpak, Snap, containers) cannot use the bridge");
    }
    let exe = fs::read_link(format!("/proc/{pid}/exe"))?.to_string_lossy().into_owned();
    Ok(exe.strip_suffix(" (deleted)").unwrap_or(&exe).to_string())
}

pub struct Approvals(PathBuf);

impl Approvals {
    pub fn new(dir: &Path) -> Self {
        Self(dir.join("approved-callers.json"))
    }

    fn load(&self) -> Vec<Value> {
        fs::read(&self.0).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn holds(&self, exe: &str, token: &str) -> bool {
        !token.is_empty() && self.load().iter().any(|a| a["exe"] == exe && a["token_sha256"] == hex_sha256(token))
    }

    /// Approves `exe`, replacing its earlier approval; the token it has to keep.
    pub fn approve(&self, exe: &str) -> Result<String> {
        let token = random_token()?;
        let mut list = self.load();
        list.retain(|a| a["exe"] != exe);
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        list.push(json!({"exe": exe, "token_sha256": hex_sha256(&token), "approved": format!("@{now}")}));
        if let Some(dir) = self.0.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.0.with_extension(format!("tmp{}", std::process::id()));
        let _ = fs::remove_file(&tmp);
        let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(serde_json::to_string_pretty(&list)?.as_bytes())?;
        fs::rename(&tmp, &self.0).with_context(|| format!("saving {}", self.0.display()))?;
        Ok(token)
    }

    pub fn forget(&self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_only_works_for_the_program_it_was_given_to() {
        let dir = std::env::temp_dir().join(format!("underworld-kde-access-{}", std::process::id()));
        let a = Approvals::new(&dir);
        assert!(!a.holds("/bin/a", ""));
        let token = a.approve("/bin/a").unwrap();
        assert!(a.holds("/bin/a", &token) && !a.holds("/bin/b", &token) && !a.holds("/bin/a", "x"));
        let newer = a.approve("/bin/a").unwrap();
        assert!(a.holds("/bin/a", &newer) && !a.holds("/bin/a", &token));
        assert!(!fs::read_to_string(dir.join("approved-callers.json")).unwrap().contains(&newer));
        a.forget();
        assert!(!a.holds("/bin/a", &newer));
        fs::remove_dir_all(dir).unwrap();
    }
}
