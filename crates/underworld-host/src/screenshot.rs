//! Screenshot of Underworld's own view (hold the system button, or `underworldctl screenshot`).
//!
//! What is in the image: the scene Underworld draws, re-rendered once from the head pose as one mono
//! 1920x1080 picture with a 90 degree horizontal field of view: sky and floor, the window
//! panels, module panels and docks, the lasers and rings, the window borders and buttons and the
//! orb. NOT in it: a game or desktop under the overlay. An OpenXR overlay can never read back
//! the runtime's final image, so only Underworld's own layers can be drawn; the background is the sky,
//! or black over a game.
//!
//! This file holds the parts without GPU access: the press / hold state machine of the system
//! button, the Pictures folder and file name, and the PNG writer thread. The GPU part (the
//! offscreen rig) is [`Rig`].

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use anyhow::Result;
use ash::vk;

use crate::input::hints::{Button, Hints, Way};
use crate::gfx::composite::EyeCompositor;
use crate::gfx::device::VkContext;
use crate::gfx::image::{image_barrier, write_png};
use crate::gfx::shaders::ShaderSet;
use crate::panels::notice::Notice;
use crate::xr::swapchain::{Chain, Factory};

/// How long the system button is held before the screenshot is taken.
pub const HOLD: Duration = Duration::from_millis(800);
/// The image size and horizontal field of view (degrees).
pub const WIDTH: u32 = 1920;
pub const HEIGHT: u32 = 1080;
pub const HFOV_DEG: f32 = 90.0;
/// The notice's key (one at a time).
pub const NOTICE_KEY: &str = "screenshot";

// ---------------------------------------------------------------- press / hold

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Out {
    /// Toggle the overlay (a short press released, or any press when the shortcut is off).
    Toggle(usize),
    /// The hold reached [`HOLD`]: light haptic, take the screenshot. No toggle follows.
    HoldReached(usize),
}

#[derive(Clone, Copy)]
struct Press {
    at: Instant,
    /// The shortcut was on when the button went down.
    shortcut: bool,
    fired: bool,
}

/// The system button of both hands. With the shortcut on, the toggle moves from the press to the
/// release (so a hold can be told from a tap); with it off, the press toggles at once as before.
#[derive(Default)]
pub struct Hold {
    down: [Option<Press>; 2],
}

impl Hold {
    pub fn hints(shortcut: bool, out: &mut Hints) {
        out.add(Button::Menu, Way::Press, "Hide");
        if shortcut {
            out.add(Button::Menu, Way::Hold, "Screenshot");
        }
    }

    pub fn press(&mut self, hand: usize, now: Instant, shortcut: bool) -> Option<Out> {
        let slot = self.down.get_mut(hand)?;
        *slot = Some(Press { at: now, shortcut, fired: false });
        (!shortcut).then_some(Out::Toggle(hand))
    }

    pub fn release(&mut self, hand: usize) -> Option<Out> {
        let p = self.down.get_mut(hand)?.take()?;
        (p.shortcut && !p.fired).then_some(Out::Toggle(hand))
    }

    /// Once per frame: holds that reached the threshold (each reports once).
    pub fn update(&mut self, now: Instant) -> Vec<Out> {
        let mut v = Vec::new();
        for (hand, p) in self.down.iter_mut().enumerate() {
            if let Some(p) = p
                && p.shortcut
                && !p.fired
                && now.duration_since(p.at) >= HOLD
            {
                p.fired = true;
                v.push(Out::HoldReached(hand));
            }
        }
        v
    }

    /// Input focus lost: the release will never arrive, so forget the presses (no toggle).
    pub fn cancel(&mut self) {
        self.down = [None, None];
    }
}

// ---------------------------------------------------------------- where it goes

pub fn pictures_dir(env: &dyn Fn(&str) -> Option<String>) -> Result<PathBuf, String> {
    user_dir(env, "XDG_PICTURES_DIR", "Pictures")
}

/// `$XDG_PICTURES_DIR` for that `key`, else the `XDG_PICTURES_DIR` of `$XDG_CONFIG_HOME/user-dirs.dirs`
/// (what `xdg-user-dir PICTURES` reads), else `$HOME/Pictures` for that `name`. `env` looks
/// variables up.
pub fn user_dir(env: &dyn Fn(&str) -> Option<String>, key: &str, name: &str) -> Result<PathBuf, String> {
    let get = |k: &str| env(k).filter(|v| !v.is_empty());
    let home = get("HOME");
    let expand = |v: &str| -> Option<PathBuf> {
        let v = match (v.strip_prefix("$HOME"), &home) {
            (Some(rest), Some(h)) => format!("{h}{rest}"),
            (Some(_), None) => return None,
            (None, _) => v.to_string(),
        };
        let p = PathBuf::from(v);
        p.is_absolute().then_some(p)
    };
    if let Some(p) = get(key).and_then(|v| expand(&v)) {
        return Ok(p);
    }
    let cfg = get("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| home.as_ref().map(|h| PathBuf::from(h).join(".config")));
    if let Some(text) = cfg.and_then(|c| std::fs::read_to_string(c.join("user-dirs.dirs")).ok())
        && let Some(v) = parse_user_dirs(&text, key)
        && let Some(p) = expand(&v)
        // xdg-user-dir semantics: the home folder itself means "no such folder".
        && Some(p.as_path()) != home.as_deref().map(Path::new)
    {
        return Ok(p);
    }
    home.map(|h| PathBuf::from(h).join(name)).ok_or_else(|| format!("no HOME to find the {name} folder"))
}

/// The value of `KEY="..."` in a user-dirs.dirs file.
fn parse_user_dirs(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let l = l.trim();
        let v = l.strip_prefix(key)?.trim_start().strip_prefix('=')?.trim();
        Some(v.trim_matches('"').to_string())
    })
}

/// The folder screenshots go to.
pub fn shot_dir(pictures: &Path) -> PathBuf {
    pictures.join("Underworld")
}

/// `Underworld YYYY-MM-DD HH-MM-SS.png`.
pub fn file_name(t: &LocalTime) -> String {
    format!("Underworld {:04}-{:02}-{:02} {:02}-{:02}-{:02}.png", t.year, t.month, t.day, t.hour, t.min, t.sec)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub min: u32,
    pub sec: u32,
}

impl LocalTime {
    pub fn now() -> Self {
        // SAFETY: plain libc calls on locals.
        unsafe {
            let t = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            libc::localtime_r(&t, &mut tm);
            Self { year: tm.tm_year + 1900, month: tm.tm_mon as u32 + 1, day: tm.tm_mday as u32, hour: tm.tm_hour as u32, min: tm.tm_min as u32, sec: tm.tm_sec as u32 }
        }
    }
}

/// `name` in `dir`, or `name (2)`, `name (3)`... if a file of that name exists (two shots in one
/// second must not overwrite each other).
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let stem = name.strip_suffix(".png").unwrap_or(name);
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}).png")))
        .find(|p| !p.exists())
        .unwrap()
}

// ---------------------------------------------------------------- saving

/// The result of one save, from the writer thread.
pub struct Saved {
    pub result: Result<PathBuf, String>,
    /// "Pictures/Underworld/<file>" for the notice.
    pub shown: String,
}

/// Encodes and writes the PNG on a worker thread (the frame thread never waits for it).
pub fn save_async(rgba: Vec<u8>, w: u32, h: u32, pictures: PathBuf, tx: Sender<Saved>) {
    std::thread::Builder::new()
        .name("screenshot-png".into())
        .spawn(move || {
            let dir = shot_dir(&pictures);
            let folder = pictures.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Pictures".into());
            let res = (|| -> Result<PathBuf> {
                std::fs::create_dir_all(&dir)?;
                let path = unique_path(&dir, &file_name(&LocalTime::now()));
                // Written under a temporary name and renamed, so a half-written file never shows up.
                let tmp = path.with_extension("png.part");
                if let Err(e) = write_png(&tmp, w, h, false, &rgba) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
                std::fs::rename(&tmp, &path)?;
                Ok(path)
            })();
            let shown = match &res {
                Ok(p) => format!("{folder}/Underworld/{}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
                Err(_) => String::new(),
            };
            let _ = tx.send(Saved { result: res.map_err(|e| format!("{e:#}")), shown });
        })
        .ok();
}

pub fn saved_notice(shown: &str) -> Notice {
    Notice::new("Screenshot saved", shown)
}

pub fn failed_notice(reason: &str) -> Notice {
    Notice::new("Screenshot failed", reason)
}

/// How long a screenshot notice stays.
pub const NOTICE_FOR: Duration = Duration::from_secs(3);

// ---------------------------------------------------------------- the offscreen rig

/// Everything the one-off render needs: its own sky and laser images (2-layer, as the main
/// passes are multiview) and a compositor of the screenshot's size. Created for one screenshot
/// and dropped after it, so the ~100 MB it takes is not held between shots.
pub struct Rig {
    pub env_color: Chain,
    pub env_depth: Chain,
    pub laser_color: Chain,
    pub laser_depth: Chain,
    pub compositor: EyeCompositor,
    pub extent: vk::Extent2D,
}

impl Rig {
    pub fn new(vkc: &VkContext, shaders: &ShaderSet, color: vk::Format, depth: vk::Format) -> Result<Self> {
        let extent = vk::Extent2D { width: WIDTH, height: HEIGHT };
        let f = Factory::Local;
        let mut r = Self {
            env_color: Chain::new(&f, vkc, color, extent, 2, true)?,
            env_depth: Chain::new(&f, vkc, depth, extent, 2, false)?,
            laser_color: Chain::new(&f, vkc, color, extent, 2, true)?,
            laser_depth: Chain::new(&f, vkc, depth, extent, 2, false)?,
            compositor: EyeCompositor::new(vkc, shaders, extent)?,
            extent,
        };
        for c in [&mut r.env_color, &mut r.env_depth, &mut r.laser_color, &mut r.laser_depth] {
            c.acquire()?;
        }
        Ok(r)
    }

    /// Records the two projection passes (sky, then lasers with their depth) with the callbacks
    /// doing the drawing, and leaves both colour images ready for the compositor.
    pub fn record_passes(&self, d: &ash::Device, cmd: vk::CommandBuffer, env: &dyn Fn(), lasers: &dyn Fn()) {
        let depth_b = |img| {
            image_barrier(
                img,
                vk::ImageAspectFlags::DEPTH,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
                vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
            )
        };
        let color_b = |img| {
            image_barrier(
                img,
                vk::ImageAspectFlags::COLOR,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            )
        };
        let b = [color_b(self.env_color.image()), depth_b(self.env_depth.image()), color_b(self.laser_color.image()), depth_b(self.laser_depth.image())];
        let pass = |color: &Chain, depth: &Chain, f: &dyn Fn()| unsafe {
            let ca = [vk::RenderingAttachmentInfo::default()
                .image_view(color.view())
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: [0.0; 4] } })];
            let da = vk::RenderingAttachmentInfo::default()
                .image_view(depth.view())
                .image_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::DONT_CARE)
                .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 } });
            let ri = vk::RenderingInfo::default()
                .render_area(vk::Rect2D { offset: vk::Offset2D::default(), extent: self.extent })
                .layer_count(1)
                .view_mask(0b11)
                .color_attachments(&ca)
                .depth_attachment(&da);
            d.cmd_begin_rendering(cmd, &ri);
            f();
            d.cmd_end_rendering(cmd);
        };
        unsafe { d.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&b)) };
        pass(&self.env_color, &self.env_depth, env);
        pass(&self.laser_color, &self.laser_depth, lasers);
    }

    /// The left-eye (= only) image as RGBA8, after the commands have finished.
    pub fn pixels(&self) -> Vec<u8> {
        self.compositor.readback.bytes()[..(WIDTH * HEIGHT * 4) as usize].to_vec()
    }

    pub fn destroy(self, d: &ash::Device) {
        self.env_color.destroy(d);
        self.env_depth.destroy(d);
        self.laser_color.destroy(d);
        self.laser_depth.destroy(d);
        drop(self.compositor);
    }
}

/// Stage -> clip for the screenshot camera: the head pose, 90 degrees across, 16:9.
pub fn view_proj(pos: glam::Vec3, rot: glam::Quat) -> glam::Mat4 {
    let half = (HFOV_DEG.to_radians() * 0.5).tan();
    let v = (half * HEIGHT as f32 / WIDTH as f32).atan();
    let h = HFOV_DEG.to_radians() * 0.5;
    let fov = openxr::Fovf { angle_left: -h, angle_right: h, angle_up: v, angle_down: -v };
    crate::xr::math::projection(fov, crate::xr::math::NEAR, crate::xr::math::FAR) * glam::Mat4::from_rotation_translation(rot, pos).inverse()
}

/// A request waiting for the shaders (compiled on a thread) and for a frame to render in.
pub struct Job {
    /// The hand that held the button (haptics), or the right hand for `underworldctl`.
    pub hand: usize,
    pub reply: Option<crate::dev::ReplyTx<Result<String, String>>>,
    pub shaders: Receiver<Result<ShaderSet, String>>,
    pub set: Option<ShaderSet>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let m: Vec<(String, String)> = pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        move |k: &str| m.iter().find(|(a, _)| a == k).map(|(_, b)| b.clone())
    }

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn short_press_toggles_on_release() {
        let (mut h, t0) = (Hold::default(), Instant::now());
        assert_eq!(h.press(1, t0, true), None, "no toggle on press with the shortcut on");
        assert!(h.update(at(t0, 300)).is_empty());
        assert_eq!(h.release(1), Some(Out::Toggle(1)));
        assert_eq!(h.release(1), None);
    }

    #[test]
    fn hold_takes_the_screenshot_once_and_does_not_toggle() {
        let (mut h, t0) = (Hold::default(), Instant::now());
        h.press(0, t0, true);
        assert!(h.update(at(t0, 799)).is_empty());
        assert_eq!(h.update(at(t0, 800)), vec![Out::HoldReached(0)]);
        assert!(h.update(at(t0, 1500)).is_empty(), "the haptic fires once");
        assert_eq!(h.release(0), None, "no toggle after a hold");
        // Both hands are independent.
        h.press(0, t0, true);
        h.press(1, at(t0, 100), true);
        assert_eq!(h.update(at(t0, 850)), vec![Out::HoldReached(0)]);
        assert_eq!(h.release(1), Some(Out::Toggle(1)));
    }

    #[test]
    fn shortcut_off_toggles_on_press_as_before() {
        let (mut h, t0) = (Hold::default(), Instant::now());
        assert_eq!(h.press(1, t0, false), Some(Out::Toggle(1)));
        assert!(h.update(at(t0, 2000)).is_empty(), "no screenshot when off");
        assert_eq!(h.release(1), None, "and no second toggle on release");
    }

    #[test]
    fn switching_the_shortcut_mid_press_keeps_that_press_consistent() {
        let (mut h, t0) = (Hold::default(), Instant::now());
        h.press(1, t0, true);
        // The setting changing later does not matter: the press carries its own mode.
        assert_eq!(h.release(1), Some(Out::Toggle(1)));
        h.press(1, t0, true);
        h.cancel();
        assert_eq!(h.release(1), None);
        assert!(h.update(at(t0, 5000)).is_empty());
    }

    #[test]
    fn names_are_stamped_and_never_overwrite() {
        let t = LocalTime { year: 2026, month: 3, day: 7, hour: 9, min: 5, sec: 1 };
        assert_eq!(file_name(&t), "Underworld 2026-03-07 09-05-01.png");
        let d = std::env::temp_dir().join(format!("underworld-shot-names-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let first = unique_path(&d, &file_name(&t));
        assert_eq!(first, d.join("Underworld 2026-03-07 09-05-01.png"));
        std::fs::write(&first, b"x").unwrap();
        assert_eq!(unique_path(&d, &file_name(&t)), d.join("Underworld 2026-03-07 09-05-01 (2).png"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pictures_dir_resolution() {
        // The environment override wins; $HOME is expanded.
        let e = env_of(&[("XDG_PICTURES_DIR", "/srv/pics"), ("HOME", "/home/u")]);
        assert_eq!(pictures_dir(&e), Ok(PathBuf::from("/srv/pics")));
        let e = env_of(&[("XDG_PICTURES_DIR", "$HOME/Bilder"), ("HOME", "/home/u")]);
        assert_eq!(pictures_dir(&e), Ok(PathBuf::from("/home/u/Bilder")));
        // user-dirs.dirs in XDG_CONFIG_HOME.
        let d = std::env::temp_dir().join(format!("underworld-shot-dirs-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("user-dirs.dirs"), "# c\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_PICTURES_DIR=\"$HOME/Fotos\"\n").unwrap();
        let cfg = d.display().to_string();
        let e = env_of(&[("XDG_CONFIG_HOME", &cfg), ("HOME", "/home/u")]);
        assert_eq!(pictures_dir(&e), Ok(PathBuf::from("/home/u/Fotos")));
        // The home folder itself means "none": fall back.
        std::fs::write(d.join("user-dirs.dirs"), "XDG_PICTURES_DIR=\"$HOME\"\n").unwrap();
        assert_eq!(pictures_dir(&e), Ok(PathBuf::from("/home/u/Pictures")));
        // No file, no override.
        let e = env_of(&[("XDG_CONFIG_HOME", "/nonexistent-underworld-test"), ("HOME", "/home/u")]);
        assert_eq!(pictures_dir(&e), Ok(PathBuf::from("/home/u/Pictures")));
        // A relative override is ignored; without HOME there is no answer.
        let e = env_of(&[("XDG_PICTURES_DIR", "rel/dir"), ("HOME", "/home/u")]);
        assert_eq!(pictures_dir(&e), Ok(PathBuf::from("/home/u/Pictures")));
        assert!(pictures_dir(&env_of(&[])).is_err());
        assert_eq!(shot_dir(Path::new("/p")), PathBuf::from("/p/Underworld"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn saving_writes_a_png_into_the_underworld_folder() {
        let d = std::env::temp_dir().join(format!("underworld-shot-save-{}", std::process::id()));
        let (tx, rx) = std::sync::mpsc::channel();
        save_async(vec![200; 4 * 4 * 4], 4, 4, d.join("Pictures"), tx);
        let s = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let p = s.result.unwrap();
        assert!(p.starts_with(d.join("Pictures/Underworld")) && p.extension().is_some_and(|e| e == "png"));
        assert!(s.shown.starts_with("Pictures/Underworld/Underworld "), "{}", s.shown);
        assert!(std::fs::metadata(&p).unwrap().len() > 8);
        assert!(std::fs::read_dir(d.join("Pictures/Underworld")).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".part")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn camera_looks_down_minus_z_with_90_degrees_across() {
        let vp = view_proj(glam::Vec3::new(0.0, 1.6, 0.0), glam::Quat::IDENTITY);
        // A point 1 m ahead and 1 m to the right sits on the right edge.
        let c = vp * glam::Vec4::new(1.0, 1.6, -1.0, 1.0);
        assert!((c.x / c.w - 1.0).abs() < 1e-4, "{c:?}");
        // The vertical half-angle is smaller (16:9): 1 m up at 1 m is off the top.
        let c = vp * glam::Vec4::new(0.0, 2.6, -1.0, 1.0);
        assert!((c.y / c.w).abs() > 1.0);
    }
}
