//! Embedded defaults, installed atomically in the user's Halcyon data directory.
use super::api::Api;
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    env,
    ffi::CString,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const FILES: &[(&str, &str)] = &[
    ("actions.json", include_str!("../../openvr/actions.json")),
    (
        "bindings_knuckles.json",
        include_str!("../../openvr/bindings_knuckles.json"),
    ),
    (
        "bindings_oculus_touch.json",
        include_str!("../../openvr/bindings_oculus_touch.json"),
    ),
    (
        "bindings_vive_controller.json",
        include_str!("../../openvr/bindings_vive_controller.json"),
    ),
    (
        "bindings_holographic_controller.json",
        include_str!("../../openvr/bindings_holographic_controller.json"),
    ),
    (
        "bindings_generic.json",
        include_str!("../../openvr/bindings_generic.json"),
    ),
];
pub const APP_KEY: &str = "org.halcyon.host";

fn application(exe: &Path) -> Result<String> {
    ensure!(exe.is_absolute(), "OpenVR needs an absolute binary path");
    // Valve resolves the action manifest relative to the application manifest.
    Ok(serde_json::to_string_pretty(
        &json!({"source":"builtin","applications":[{
            "app_key":APP_KEY,"launch_type":"binary","binary_path_linux":exe.to_str().context("non-UTF8 executable path")?,
            "is_dashboard_overlay":true,"action_manifest_path":"actions.json","strings":{"en_us":{"name":"Halcyon"}}
        }]}),
    )?)
}

fn install(dir: &Path, name: &str, contents: &str) -> Result<()> {
    let dest = dir.join(name);
    if fs::read(&dest).is_ok_and(|data| data == contents.as_bytes()) {
        return Ok(());
    }
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let mut f = fs::File::create_new(&tmp)?;
    let result = f
        .write_all(contents.as_bytes())
        .and_then(|_| fs::rename(&tmp, &dest));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    Ok(result?)
}

pub fn register(api: &Api) -> Result<()> {
    let dir = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".local/share"))
        })
        .context("no absolute XDG data directory for OpenVR")?
        .join("halcyon/openvr");
    fs::create_dir_all(&dir)?;
    for &(name, content) in FILES {
        install(&dir, name, content)?;
    }
    install(
        &dir,
        "halcyon.vrmanifest",
        &application(&env::current_exe()?)?,
    )?;
    let path = |name: &str| CString::new(dir.join(name).as_os_str().as_encoded_bytes());
    let app = path("halcyon.vrmanifest")?;
    let actions = path("actions.json")?;
    let key = CString::new(APP_KEY)?;
    unsafe {
        // tools/install-steamvr.py may have registered it for good; don't put a temporary entry over that.
        if !api.apps.IsApplicationInstalled.unwrap()(key.as_ptr().cast_mut()) {
            let e = api.apps.AddApplicationManifest.unwrap()(app.as_ptr().cast_mut(), true);
            ensure!(
                e == 0,
                "temporary OpenVR manifest registration failed ({e})"
            );
        }
        let e = api.apps.IdentifyApplication.unwrap()(std::process::id(), key.as_ptr().cast_mut());
        ensure!(e == 0, "OpenVR IdentifyApplication failed ({e})");
        let e = api.input.SetActionManifestPath.unwrap()(actions.as_ptr().cast_mut());
        ensure!(e == 0, "OpenVR SetActionManifestPath failed ({e})");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    #[test]
    fn vrmanifest() {
        let app: Value =
            serde_json::from_str(&application(Path::new("/opt/halcyon/bin/host")).unwrap()).unwrap();
        let entry = &app["applications"][0];
        assert_eq!(entry["binary_path_linux"], "/opt/halcyon/bin/host");
        assert_eq!(entry["action_manifest_path"], "actions.json");
        assert_eq!(entry["app_key"], APP_KEY);
        assert_eq!(entry["is_dashboard_overlay"], true);
        assert!(!app.to_string().contains("/home/"));
        assert!(application(Path::new("relative")).is_err());
    }
    #[test]
    fn bindings_cover_actions() {
        let parse = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        let manifest = parse(FILES[0].1);
        let actions = manifest["actions"].as_array().unwrap();
        let defaults = manifest["default_bindings"].as_array().unwrap();
        assert_eq!(defaults.len(), FILES.len() - 1);
        for (name, kind) in super::super::input::ACTIONS {
            assert!(
                actions
                    .iter()
                    .any(|v| v["name"] == name && v["type"] == kind)
            );
            assert!(manifest["localization"][0][name].is_string());
        }
        for &(file, s) in &FILES[1..] {
            let v = parse(s);
            assert!(
                defaults
                    .iter()
                    .any(|d| d["binding_url"] == file
                        && d["controller_type"] == v["controller_type"])
            );
            assert_eq!(v["app_key"], APP_KEY);
            let b = &v["bindings"]["/actions/halcyon"];
            let mut outputs = vec![];
            for key in ["poses", "haptics"] {
                let a = b[key].as_array().unwrap();
                assert_eq!(a.len(), 2);
                for x in a {
                    let suffix = if key == "poses" {
                        "/pose/tip"
                    } else {
                        "/output/haptic"
                    };
                    assert!(x["path"].as_str().unwrap().ends_with(suffix));
                    outputs.push(x["output"].as_str().unwrap());
                }
            }
            // What SteamVR's own profiles call them. It ignores any other name without a word.
            let known: &[&str] = match v["controller_type"].as_str().unwrap() {
                "knuckles" => &["trigger", "grip", "thumbstick", "a", "b"],
                "oculus_touch" => &["trigger", "grip", "joystick", "a", "b", "x", "y"],
                "vive_controller" => &["trigger", "grip", "trackpad", "application_menu"],
                "holographic_controller" => &["trigger", "grip", "joystick", "application_menu"],
                _ => &["trigger", "grip", "joystick", "menu"],
            };
            for source in b["sources"].as_array().unwrap() {
                let name = source["path"].as_str().unwrap().rsplit('/').next().unwrap();
                assert!(known.contains(&name), "{file}: {name}");
                for x in source["inputs"].as_object().unwrap().values() {
                    let output = x["output"].as_str().unwrap();
                    if output == "/actions/halcyon/in/toggle" {
                        let (hand, input) = match v["controller_type"].as_str().unwrap() {
                            "knuckles" => ("right", "thumbstick"),
                            "oculus_touch" => ("right", "joystick"),
                            "vive_controller" | "holographic_controller" => {
                                ("left", "application_menu")
                            }
                            "generic" => ("left", "menu"),
                            _ => panic!("unexpected controller"),
                        };
                        assert_eq!(source["path"], format!("/user/hand/{hand}/input/{input}"));
                    }
                    outputs.push(output);
                }
            }
            if matches!(
                v["controller_type"].as_str(),
                Some("knuckles" | "oculus_touch")
            ) {
                for action in actions {
                    assert!(outputs.contains(&action["name"].as_str().unwrap()));
                }
            }
            assert!(outputs.contains(&"/actions/halcyon/in/toggle"));
            for output in outputs {
                assert!(
                    actions.iter().any(|a| a["name"] == output),
                    "{file}: {output}"
                );
            }
        }
    }
}
