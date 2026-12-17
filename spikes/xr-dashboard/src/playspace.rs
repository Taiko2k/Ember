//! Play-space move through libmonado (the C API in monado.h), loaded with dlopen so the demo
//! still runs without it.
//!
//! The offset used is the TRACKING ORIGIN offset (`mnd_root_{get,set}_tracking_origin_offset`):
//! it moves every device relative to the world root, so all apps and the floor move together.
//! The same translation is written to every tracking origin; each origin's rotation is kept.
//! The final translation is saved to ~/.config/ember/playspace.json and re-applied at startup.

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
}

struct Grab {
    hand_world: [f32; 3],
    start_t: Vec<[f32; 3]>,
    start_cur: [f32; 3],
}

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("ember").join("playspace.json")
}

fn dl<T: Copy>(h: *mut c_void, name: &str) -> Result<T> {
    let c = CString::new(name)?;
    let p = unsafe { libc::dlsym(h, c.as_ptr()) };
    if p.is_null() {
        bail!("libmonado lacks {name}");
    }
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&p) })
}

impl PlaySpace {
    /// Loads libmonado and connects to the running Monado.
    pub fn connect() -> Result<Self> {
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
        let mut h = std::ptr::null_mut();
        let mut used = String::new();
        for c in &candidates {
            let cs = CString::new(c.as_str())?;
            h = unsafe { libc::dlopen(cs.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if !h.is_null() {
                used = c.clone();
                break;
            }
        }
        if h.is_null() {
            bail!("libmonado not found (tried {candidates:?}); set LIBMONADO_PATH");
        }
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
        let mut ps = Self { root, destroy, get, set, origins: n, grab: None, current: [0.0; 3] };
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
        unsafe { (self.destroy)(&mut self.root) };
    }
}
