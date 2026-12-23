//! Play-space move through libmonado (the C API in monado.h), loaded with dlopen so the demo
//! still runs without it.
//!
//! The offset used is the TRACKING ORIGIN offset (`mnd_root_{get,set}_tracking_origin_offset`):
//! it moves every device relative to the world root, so all apps and the floor move together.
//! The same translation is written to every tracking origin; each origin's rotation is kept.
//! The final translation is saved to ~/.config/underworld/playspace.json and re-applied at startup.

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::PathBuf;

use anyhow::{Result, bail};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MndPose {
    pub q: [f32; 4], // x y z w
    pub p: [f32; 3],
}

type Create = unsafe extern "C" fn(*mut *mut c_void) -> i32;
type Destroy = unsafe extern "C" fn(*mut *mut c_void);
type Count = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type Name = unsafe extern "C" fn(*mut c_void, u32, *mut *const c_char) -> i32;
type GetOff = unsafe extern "C" fn(*mut c_void, u32, *mut MndPose) -> i32;
type SetOff = unsafe extern "C" fn(*mut c_void, u32, *const MndPose) -> i32;

pub struct PlaySpace {
    root: *mut c_void,
    destroy: Destroy,
    get: GetOff,
    set: SetOff,
    pub origins: u32,
    /// Start of the current grab: located hand position (world), applied translation, per origin.
    grab: Option<Grab>,
    /// Translation currently applied (what we last wrote).
    pub current: [f32; 3],
    lib: *mut c_void,
    /// Clients whose inputs we blocked (undone on drop / unblock).
    blocked: Vec<u32>,
}

struct Grab {
    hand_world: [f32; 3],
    start_t: Vec<[f32; 3]>,
    start_cur: [f32; 3],
}

type UpdateClients = unsafe extern "C" fn(*mut c_void) -> i32;
type ClientCount = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type ClientAt = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type ClientName = unsafe extern "C" fn(*mut c_void, u32, *mut *const c_char) -> i32;
type ClientState = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type SetIoBlocks = unsafe extern "C" fn(*mut c_void, u32, u32) -> i32;

/// monado.h `mnd_client_flags` / `mnd_io_block_flags`.
const MND_CLIENT_PRIMARY_APP: u32 = 1 << 0;
const MND_CLIENT_SESSION_OVERLAY: u32 = 1 << 4;
const MND_IO_BLOCK_INPUTS: u32 = 1 << 2;

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("underworld").join("playspace.json")
}

fn dl<T: Copy>(h: *mut c_void, name: &str) -> Result<T> {
    let c = CString::new(name)?;
    let p = unsafe { libc::dlsym(h, c.as_ptr()) };
    if p.is_null() {
        bail!("libmonado lacks {name}");
    }
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&p) })
}

/// dlopens libmonado (`LIBMONADO_PATH`, the system library, Envision prefixes); returns the
/// handle and the path that worked. The handle is never closed (dlopen refcounts it).
fn open_libmonado() -> Result<(*mut c_void, String)> {
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(p) = std::env::var("LIBMONADO_PATH") {
        candidates.push(p);
    }
    candidates.extend(["libmonado.so.25", "libmonado.so", "/usr/lib/libmonado.so"].map(String::from));
    if let Some(home) = std::env::var_os("HOME") {
        // Envision-built prefixes: ~/.local/share/envision/prefixes/*/lib{,64}/libmonado.so
        let base = PathBuf::from(home).join(".local/share/envision/prefixes");
        if let Ok(rd) = std::fs::read_dir(base) {
            for e in rd.flatten() {
                for lib in ["lib", "lib64"] {
                    let p = e.path().join(lib).join("libmonado.so");
                    if p.exists() {
                        candidates.insert(0, p.display().to_string());
                    }
                }
            }
        }
    }
    for c in &candidates {
        let cs = CString::new(c.as_str())?;
        let h = unsafe { libc::dlopen(cs.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if !h.is_null() {
            return Ok((h, c.clone()));
        }
    }
    bail!("libmonado not found (tried {candidates:?}); set LIBMONADO_PATH")
}

impl PlaySpace {
    /// Loads libmonado and connects to the running Monado.
    pub fn connect() -> Result<Self> {
        let (h, used) = open_libmonado()?;
        let create: Create = dl(h, "mnd_root_create")?;
        let destroy: Destroy = dl(h, "mnd_root_destroy")?;
        let count: Count = dl(h, "mnd_root_get_tracking_origin_count")?;
        let name: Name = dl(h, "mnd_root_get_tracking_origin_name")?;
        let get: GetOff = dl(h, "mnd_root_get_tracking_origin_offset")?;
        let set: SetOff = dl(h, "mnd_root_set_tracking_origin_offset")?;
        let mut root = std::ptr::null_mut();
        let r = unsafe { create(&mut root) };
        if r != 0 {
            bail!("mnd_root_create failed ({r}; -3 = cannot connect: is Monado running?)");
        }
        let mut n = 0u32;
        let r = unsafe { count(root, &mut n) };
        if r != 0 {
            bail!("mnd_root_get_tracking_origin_count failed ({r})");
        }
        let mut names = Vec::new();
        for i in 0..n {
            let mut p: *const c_char = std::ptr::null();
            if unsafe { name(root, i, &mut p) } == 0 && !p.is_null() {
                names.push(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned());
            }
        }
        log::info!("[playspace] libmonado loaded from {used}; {n} tracking origin(s): {names:?}");
        let mut ps = Self { root, destroy, get, set, origins: n, grab: None, current: [0.0; 3], lib: h, blocked: Vec::new() };
        if n > 0 {
            if let Ok(o) = ps.offsets() {
                ps.current = o[0].p;
                log::info!("[playspace] current tracking-origin offsets: {:?}", o.iter().map(|p| (p.p, p.q)).collect::<Vec<_>>());
            }
        } else {
            bail!("Monado reports no tracking origins");
        }
        Ok(ps)
    }

    /// Blocks (or unblocks) controller inputs of the primary app while the dashboard is shown
    /// over it (PLAN 3.6), through `mnd_root_set_client_io_blocks`. Overlay clients (us) are
    /// never blocked. Untested on hardware; off unless `--block-game-input`.
    pub fn block_game_inputs(&mut self, on: bool) -> Result<()> {
        let upd: UpdateClients = dl(self.lib, "mnd_root_update_client_list")?;
        let count: ClientCount = dl(self.lib, "mnd_root_get_number_clients")?;
        let at: ClientAt = dl(self.lib, "mnd_root_get_client_id_at_index")?;
        let name: ClientName = dl(self.lib, "mnd_root_get_client_name")?;
        let state: ClientState = dl(self.lib, "mnd_root_get_client_state")?;
        let set: SetIoBlocks = dl(self.lib, "mnd_root_set_client_io_blocks")?;
        if !on {
            for id in std::mem::take(&mut self.blocked) {
                let r = unsafe { set(self.root, id, 0) };
                log::info!("[input-block] client {id}: inputs unblocked ({r})");
            }
            return Ok(());
        }
        unsafe {
            if upd(self.root) != 0 {
                bail!("mnd_root_update_client_list failed");
            }
            let mut n = 0;
            count(self.root, &mut n);
            for i in 0..n {
                let mut id = 0;
                if at(self.root, i, &mut id) != 0 {
                    continue;
                }
                let mut flags = 0;
                state(self.root, id, &mut flags);
                let mut p: *const c_char = std::ptr::null();
                let nm = if name(self.root, id, &mut p) == 0 && !p.is_null() { CStr::from_ptr(p).to_string_lossy().into_owned() } else { String::new() };
                if flags & MND_CLIENT_PRIMARY_APP != 0 && flags & MND_CLIENT_SESSION_OVERLAY == 0 && !self.blocked.contains(&id) {
                    let r = set(self.root, id, MND_IO_BLOCK_INPUTS);
                    log::info!("[input-block] client {id} '{nm}' (flags {flags:#x}): inputs blocked ({r})");
                    if r == 0 {
                        self.blocked.push(id);
                    }
                }
            }
        }
        Ok(())
    }

    pub fn offsets(&self) -> Result<Vec<MndPose>> {
        let mut v = Vec::new();
        for i in 0..self.origins {
            let mut p = MndPose::default();
            let r = unsafe { (self.get)(self.root, i, &mut p) };
            if r != 0 {
                bail!("mnd_root_get_tracking_origin_offset({i}) failed ({r})");
            }
            v.push(p);
        }
        Ok(v)
    }

    /// Sets this translation on every origin (rotation kept).
    pub fn set_translation(&mut self, t: [f32; 3]) -> Result<()> {
        let cur = self.offsets()?;
        for (i, mut p) in cur.into_iter().enumerate() {
            p.p = t;
            let r = unsafe { (self.set)(self.root, i as u32, &p) };
            if r != 0 {
                bail!("mnd_root_set_tracking_origin_offset({i}) failed ({r})");
            }
        }
        self.current = t;
        Ok(())
    }

    pub fn begin_grab(&mut self, hand_world: [f32; 3]) -> Result<()> {
        let start_t = self.offsets()?.iter().map(|p| p.p).collect();
        self.grab = Some(Grab { hand_world, start_t, start_cur: self.current });
        log::info!("[playspace] grab start: hand at {:?}, offset {:?}", hand_world, self.current);
        Ok(())
    }

    /// The hand is at `hand_world` (located in the app's reference space, which includes the
    /// offset we applied). Physical hand delta = (now - now_offset) - (start - start_offset);
    /// the world follows the hand, so the origin offset moves by minus that delta.
    pub fn update_grab(&mut self, hand_world: [f32; 3]) -> Result<[f32; 3]> {
        let Some(g) = &self.grab else { bail!("no grab") };
        let mut t = [0.0f32; 3];
        for k in 0..3 {
            let phys = (hand_world[k] - self.current[k]) - (g.hand_world[k] - g.start_cur[k]);
            t[k] = g.start_t[0][k] - phys;
        }
        let moved = (0..3).any(|k| (t[k] - self.current[k]).abs() > 0.0005);
        if moved {
            self.set_translation(t)?;
        }
        Ok(t)
    }

    pub fn end_grab(&mut self) -> Option<[f32; 3]> {
        self.grab.take().map(|_| self.current)
    }

    /// Re-applies the saved offset (call at startup).
    pub fn apply_saved(&mut self) {
        let path = config_path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            log::info!("[playspace] no saved offset at {}", path.display());
            return;
        };
        match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(v) => {
                let a: Vec<f32> = v["translation"].as_array().map(|a| a.iter().filter_map(|x| x.as_f64()).map(|x| x as f32).collect()).unwrap_or_default();
                if a.len() != 3 {
                    log::error!("[playspace] {} has no 3-element \"translation\"", path.display());
                    return;
                }
                match self.set_translation([a[0], a[1], a[2]]) {
                    Ok(()) => log::info!("[playspace] reapplied saved offset {:?} from {}", [a[0], a[1], a[2]], path.display()),
                    Err(e) => log::error!("[playspace] reapplying the saved offset FAILED: {e:#}"),
                }
            }
            Err(e) => log::error!("[playspace] {} is not valid JSON: {e}", path.display()),
        }
    }

    pub fn save(&self, t: [f32; 3]) {
        let path = config_path();
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let json = format!("{{\n  \"translation\": [{}, {}, {}]\n}}\n", t[0], t[1], t[2]);
        match std::fs::write(&path, json) {
            Ok(()) => log::info!("[playspace] saved offset {t:?} to {}", path.display()),
            Err(e) => log::error!("[playspace] saving {} FAILED: {e}", path.display()),
        }
    }
}

impl Drop for PlaySpace {
    fn drop(&mut self) {
        if !self.blocked.is_empty() {
            let _ = self.block_game_inputs(false);
        }
        unsafe { (self.destroy)(&mut self.root) };
    }
}

// ---------------------------------------------------------------- client list (games sub-dock)

/// `mnd_client_flags` bits the games sub-dock reads.
pub const MND_CLIENT_SESSION_ACTIVE: u32 = 1 << 1;
pub const MND_CLIENT_SESSION_VISIBLE: u32 = 1 << 2;
pub const MND_CLIENT_SESSION_FOCUSED: u32 = 1 << 3;
pub const MND_CLIENT_OVERLAY: u32 = MND_CLIENT_SESSION_OVERLAY;

/// One Monado client as libmonado reports it: its id, the OpenXR application name and the
/// `mnd_client_flags`. monado.h (API 1.8) has no getter for the client's process id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonadoClient {
    pub id: u32,
    pub name: String,
    pub flags: u32,
}

/// A read-only libmonado connection of its own (for the games poller thread: a `mnd_root_t`
/// is not shared between threads). Only lists clients, never changes anything.
pub struct MonadoClients {
    root: *mut c_void,
    destroy: Destroy,
    upd: UpdateClients,
    count: ClientCount,
    at: ClientAt,
    name: ClientName,
    state: ClientState,
}

// The root is only used by the thread that owns this value; libmonado itself has no thread
// affinity, so moving it to the poller thread once is fine.
unsafe impl Send for MonadoClients {}

impl MonadoClients {
    pub fn connect() -> Result<Self> {
        let (h, _) = open_libmonado()?;
        let create: Create = dl(h, "mnd_root_create")?;
        let destroy: Destroy = dl(h, "mnd_root_destroy")?;
        let upd: UpdateClients = dl(h, "mnd_root_update_client_list")?;
        let count: ClientCount = dl(h, "mnd_root_get_number_clients")?;
        let at: ClientAt = dl(h, "mnd_root_get_client_id_at_index")?;
        let name: ClientName = dl(h, "mnd_root_get_client_name")?;
        let state: ClientState = dl(h, "mnd_root_get_client_state")?;
        let mut root = std::ptr::null_mut();
        let r = unsafe { create(&mut root) };
        if r != 0 {
            bail!("mnd_root_create failed ({r}; -3 = cannot connect: is Monado running?)");
        }
        Ok(MonadoClients { root, destroy, upd, count, at, name, state })
    }

    /// Every connected client (Underworld, overlays, libmonado connections, apps).
    pub fn list(&mut self) -> Result<Vec<MonadoClient>> {
        let mut v = Vec::new();
        unsafe {
            let r = (self.upd)(self.root);
            if r != 0 {
                bail!("mnd_root_update_client_list failed ({r})");
            }
            let mut n = 0u32;
            if (self.count)(self.root, &mut n) != 0 {
                bail!("mnd_root_get_number_clients failed");
            }
            for i in 0..n {
                let mut id = 0u32;
                if (self.at)(self.root, i, &mut id) != 0 {
                    continue;
                }
                let mut flags = 0u32;
                if (self.state)(self.root, id, &mut flags) != 0 {
                    continue;
                }
                let mut p: *const c_char = std::ptr::null();
                let name = if (self.name)(self.root, id, &mut p) == 0 && !p.is_null() { CStr::from_ptr(p).to_string_lossy().into_owned() } else { String::new() };
                v.push(MonadoClient { id, name, flags });
            }
        }
        Ok(v)
    }
}

impl Drop for MonadoClients {
    fn drop(&mut self) {
        if !self.root.is_null() {
            unsafe { (self.destroy)(&mut self.root) };
        }
    }
}

// ---- device batteries (concept2 status row) ----------------------------------------------

type DeviceCount = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type DeviceFromRole = unsafe extern "C" fn(*mut c_void, *const c_char, *mut i32) -> i32;
type Battery = unsafe extern "C" fn(*mut c_void, u32, *mut bool, *mut bool, *mut f32) -> i32;

/// One device's battery as the status row shows it.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct DeviceBattery {
    /// "head", "left", "right" or "tracker".
    pub role: &'static str,
    /// 0..=100.
    pub percent: u8,
    pub charging: bool,
}

/// The role a device index plays, from the indices of the head and hand roles (-1: none).
pub fn battery_role(index: u32, head: i32, left: i32, right: i32) -> &'static str {
    let i = index as i32;
    if i == head {
        "head"
    } else if i == left {
        "left"
    } else if i == right {
        "right"
    } else {
        "tracker"
    }
}

/// Sorted for display: headset, left, right, then trackers in device order.
pub fn sort_batteries(v: &mut [DeviceBattery]) {
    let rank = |r: &str| match r {
        "head" => 0,
        "left" => 1,
        "right" => 2,
        _ => 3,
    };
    v.sort_by_key(|b| rank(b.role));
}

/// Polls device batteries on a thread of its own with its own read-only libmonado connection
/// (reconnects every 30 s while Monado is not reachable). Only reads; never changes anything.
pub struct Batteries {
    latest: std::sync::Arc<std::sync::Mutex<Vec<DeviceBattery>>>,
}

impl Batteries {
    pub fn start() -> Self {
        let latest = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let shared = latest.clone();
        let spawned = std::thread::Builder::new().name("batteries".into()).spawn(move || {
            let mut logged = false;
            loop {
                match Self::poll_once() {
                    Ok(v) => {
                        if !logged {
                            log::info!("[batteries] {} device(s) report a battery", v.len());
                            logged = true;
                        }
                        *shared.lock().unwrap() = v;
                        std::thread::sleep(std::time::Duration::from_secs(20));
                    }
                    Err(e) => {
                        if logged || shared.lock().unwrap().is_empty() {
                            log::debug!("[batteries] {e:#}");
                        }
                        shared.lock().unwrap().clear();
                        std::thread::sleep(std::time::Duration::from_secs(30));
                    }
                }
            }
        });
        if let Err(e) = spawned {
            log::warn!("[batteries] no poller thread: {e}");
        }
        Batteries { latest }
    }

    pub fn latest(&self) -> Vec<DeviceBattery> {
        self.latest.lock().unwrap().clone()
    }

    fn poll_once() -> Result<Vec<DeviceBattery>> {
        let (h, _) = open_libmonado()?;
        let create: Create = dl(h, "mnd_root_create")?;
        let destroy: Destroy = dl(h, "mnd_root_destroy")?;
        let count: DeviceCount = dl(h, "mnd_root_get_device_count")?;
        let from_role: DeviceFromRole = dl(h, "mnd_root_get_device_from_role")?;
        let battery: Battery = dl(h, "mnd_root_get_device_battery_status")?;
        let mut root = std::ptr::null_mut();
        if unsafe { create(&mut root) } != 0 {
            bail!("cannot connect to Monado");
        }
        let mut out = Vec::new();
        unsafe {
            let role = |name: &str| {
                let c = CString::new(name).unwrap();
                let mut i = -1i32;
                if from_role(root, c.as_ptr(), &mut i) != 0 { -1 } else { i }
            };
            let (head, left, right) = (role("head"), role("left"), role("right"));
            let mut n = 0u32;
            if count(root, &mut n) == 0 {
                for i in 0..n {
                    let (mut present, mut charging, mut charge) = (false, false, 0.0f32);
                    if battery(root, i, &mut present, &mut charging, &mut charge) == 0 && present && charge.is_finite() {
                        out.push(DeviceBattery {
                            role: battery_role(i, head, left, right),
                            percent: (charge.clamp(0.0, 1.0) * 100.0).round() as u8,
                            charging,
                        });
                    }
                }
            }
            destroy(&mut root);
        }
        sort_batteries(&mut out);
        Ok(out)
    }
}

#[cfg(test)]
mod battery_tests {
    use super::*;

    #[test]
    fn roles_and_order() {
        assert_eq!(battery_role(0, 0, 1, 2), "head");
        assert_eq!(battery_role(2, 0, 1, 2), "right");
        assert_eq!(battery_role(5, 0, -1, -1), "tracker");
        let b = |role, percent| DeviceBattery { role, percent, charging: false };
        let mut v = vec![b("tracker", 52), b("right", 14), b("head", 68), b("left", 90)];
        sort_batteries(&mut v);
        assert_eq!(v.iter().map(|b| b.role).collect::<Vec<_>>(), ["head", "left", "right", "tracker"]);
    }
}
