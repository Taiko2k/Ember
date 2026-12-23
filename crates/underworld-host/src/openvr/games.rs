//! Only the frame thread touches IVRApplications. The worker receives owned snapshots.
use super::{api::Api, manifest::APP_KEY};
use crate::games::{Games, SessionSource, SourceSession};
use underworld_openvr_sys as vr;
use std::{
    ffi::CStr,
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(Clone)]
struct Scene {
    pid: u32,
    key: String,
    name: String,
    focused: bool,
}
impl Scene {
    fn session(&self) -> Option<SourceSession> {
        let pid = i32::try_from(self.pid).ok()?;
        if pid <= 1
            || self.key.is_empty()
            || self.key == APP_KEY
            || self.key.starts_with("openvr.")
            || self.key.starts_with("system.")
            || self.key == "steam.app.250820"
            || self.name.eq_ignore_ascii_case("SteamVR Home")
        {
            return None;
        }
        Some(SourceSession {
            id: self.pid,
            pid: Some(pid),
            name: if self.name.is_empty() {
                self.key.clone()
            } else {
                self.name.clone()
            },
            state: if self.focused { "focused" } else { "visible" },
        })
    }
}

fn scene(api: &Api) -> Option<Scene> {
    let apps = &api.apps;
    let pid = unsafe { apps.GetCurrentSceneProcessId.unwrap()() };
    if pid == 0 || pid == std::process::id() {
        return None;
    }
    let running =
        unsafe { apps.GetSceneApplicationState.unwrap()() } == vr::EVRSceneApplicationState_Running;
    let focused = running && !unsafe { api.overlay.IsDashboardVisible.unwrap()() };
    let mut key = [0u8; vr::k_unMaxApplicationKeyLength as usize];
    let e = unsafe {
        apps.GetApplicationKeyByProcessId.unwrap()(pid, key.as_mut_ptr().cast(), key.len() as u32)
    };
    if e != 0 {
        return None;
    }
    let mut name = [0u8; 4096];
    let mut error = 0;
    unsafe {
        apps.GetApplicationPropertyString.unwrap()(
            key.as_mut_ptr().cast(),
            vr::EVRApplicationProperty_VRApplicationProperty_Name_String,
            name.as_mut_ptr().cast(),
            name.len() as u32,
            &mut error,
        );
    }
    let key = CStr::from_bytes_until_nul(&key)
        .ok()?
        .to_string_lossy()
        .into_owned();
    let name = if error == 0 {
        CStr::from_bytes_until_nul(&name)
            .ok()?
            .to_string_lossy()
            .into_owned()
    } else {
        String::new()
    };
    Some(Scene {
        pid,
        key,
        name,
        focused,
    })
}

pub fn current_game(api: &Api) -> u32 {
    scene(api).and_then(|s| s.session()).map_or(0, |s| s.id)
}

struct ChannelSource {
    rx: mpsc::Receiver<Option<Scene>>,
    last: Option<Scene>,
}
impl SessionSource for ChannelSource {
    fn poll(&mut self) -> anyhow::Result<Vec<SourceSession>> {
        for item in self.rx.try_iter() {
            self.last = item;
        }
        Ok(self
            .last
            .as_ref()
            .and_then(Scene::session)
            .into_iter()
            .collect())
    }
}
pub struct Watch {
    tx: mpsc::Sender<Option<Scene>>,
    next: Instant,
}
impl Watch {
    pub fn start() -> (Self, Games) {
        let (tx, rx) = mpsc::channel();
        let games = Games::start_with(Box::new(ChannelSource { rx, last: None }));
        (
            Self {
                tx,
                next: Instant::now(),
            },
            games,
        )
    }
    pub fn tick(&mut self, api: &Api) {
        if Instant::now() >= self.next {
            self.next = Instant::now() + Duration::from_secs(1);
            let _ = self.tx.send(scene(api));
        }
    }
}

#[test]
fn channel_maps_latest_scene_and_filters_system_apps() {
    let (tx, rx) = mpsc::channel();
    let mut source = ChannelSource { rx, last: None };
    let mut s = Scene {
        pid: 42,
        key: "steam.app.123".into(),
        name: "Game".into(),
        focused: true,
    };
    tx.send(Some(s.clone())).unwrap();
    let result = source.poll().unwrap();
    assert_eq!(
        result,
        [SourceSession {
            id: 42,
            pid: Some(42),
            name: "Game".into(),
            state: "focused"
        }]
    );
    assert_eq!(source.poll().unwrap(), result);
    s.focused = false;
    tx.send(Some(s.clone())).unwrap();
    assert_eq!(source.poll().unwrap()[0].state, "visible");
    for key in [
        APP_KEY,
        "openvr.home",
        "system.dashboard",
        "steam.app.250820",
        "",
    ] {
        tx.send(Some(Scene {
            key: key.into(),
            ..s.clone()
        }))
        .unwrap();
        assert!(source.poll().unwrap().is_empty());
    }
    s.name = "SteamVR Home".into();
    assert!(s.session().is_none());
    tx.send(None).unwrap();
    assert!(source.poll().unwrap().is_empty());
}
