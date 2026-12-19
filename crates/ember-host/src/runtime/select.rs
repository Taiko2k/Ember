//! Discovery is read-only. In particular, never probe for SteamVR by initializing it.
use anyhow::{Result, bail};
use std::{fs, os::unix::fs::MetadataExt, path::PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeKind {
    OpenXr,
    OpenVr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Auto,
    OpenXr,
    OpenVr,
}

impl std::str::FromStr for Request {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s {
            "auto" => Self::Auto,
            "openxr" => Self::OpenXr,
            "openvr" => Self::OpenVr,
            _ => bail!("expected runtime auto, openxr or openvr"),
        })
    }
}

struct Facts {
    requested: Request,
    feature_openvr: bool,
    monado_socket: bool,
    vrserver_running: bool,
}

fn decide(f: Facts) -> Result<RuntimeKind> {
    match f.requested {
        Request::OpenXr => return Ok(RuntimeKind::OpenXr),
        Request::Auto if f.monado_socket || !f.vrserver_running => return Ok(RuntimeKind::OpenXr),
        _ => {}
    }
    if !f.feature_openvr {
        bail!("built without SteamVR support (--no-openvr); rebuild with tools/build-host.sh");
    }
    if !f.vrserver_running {
        bail!("SteamVR is not running; start it first");
    }
    Ok(RuntimeKind::OpenVr)
}

// As in games::procs, restrict /proc to this uid. Only comm is needed for detection.
pub fn vrserver_running() -> bool {
    let uid = unsafe { libc::getuid() };
    fs::read_dir("/proc").is_ok_and(|dir| {
        dir.flatten().any(|e| {
            e.file_name()
                .as_encoded_bytes()
                .iter()
                .all(u8::is_ascii_digit)
                && e.metadata().is_ok_and(|m| m.uid() == uid)
                && fs::read(e.path().join("comm")).is_ok_and(|n| n == b"vrserver\n")
        })
    })
}

pub fn detect(requested: Request) -> Result<RuntimeKind> {
    let monado_socket = std::env::var_os("XDG_RUNTIME_DIR")
        .is_some_and(|d| PathBuf::from(d).join("monado_comp_ipc").exists());
    let vrserver_running = vrserver_running();
    if requested == Request::Auto && monado_socket && vrserver_running {
        log::info!("both runtimes detected, preferring Monado (use --runtime openvr for SteamVR)");
    }
    decide(Facts {
        requested,
        feature_openvr: cfg!(feature = "openvr"),
        monado_socket,
        vrserver_running,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_matrix() {
        for requested in [Request::Auto, Request::OpenXr, Request::OpenVr] {
            for feature_openvr in [false, true] {
                for monado_socket in [false, true] {
                    for vrserver_running in [false, true] {
                        let result = decide(Facts {
                            requested,
                            feature_openvr,
                            monado_socket,
                            vrserver_running,
                        });
                        let wants_vr = requested == Request::OpenVr
                            || (requested == Request::Auto && !monado_socket && vrserver_running);
                        if !wants_vr {
                            assert_eq!(result.unwrap(), RuntimeKind::OpenXr);
                        } else if !feature_openvr {
                            assert!(result.unwrap_err().to_string().contains("built without"));
                        } else if !vrserver_running {
                            assert!(result.unwrap_err().to_string().contains("start it first"));
                        } else {
                            assert_eq!(result.unwrap(), RuntimeKind::OpenVr);
                        }
                    }
                }
            }
        }
    }
}
