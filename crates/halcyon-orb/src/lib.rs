//! Halcyon's depth-writing, multiview agent orb. Integration and theme keys are in README.md.

mod animation;
mod gpu;
mod reload;
mod theme;

use animation::Animation;
use ash::vk;
use glam::{Mat3, Mat4, Quat, Vec3};
use reload::Build;
use std::path::PathBuf;
use std::sync::Arc;

pub use animation::State;
pub use reload::{ReloadJob, ReloadWorker};
pub use theme::Theme;

/// Caller-owned Vulkan objects. Orb never accesses the host's queues.
#[derive(Clone)]
pub struct DeviceContext {
    pub instance: ash::Instance,
    pub physical_device: vk::PhysicalDevice,
    pub device: ash::Device,
}

/// Borrowed linear radiance in the same equirectangular convention as halcyon-env's sky.
/// Use a linearly filterable 2D view. Orb supplies the wrap-U/clamp-V sampler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RadianceTexture {
    pub view: vk::ImageView,
    pub layout: vk::ImageLayout,
}

#[derive(Clone, Debug)]
pub struct OrbConfig {
    pub color_format: vk::Format,
    pub depth_format: vk::Format,
    /// One or two views.
    pub view_count: u32,
    pub reverse_z: bool,
    /// Directory containing optional overrides named orb.vert and orb.frag.
    pub shader_dir: Option<PathBuf>,
    pub theme_path: Option<PathBuf>,
    pub radiance: Option<RadianceTexture>,
}

impl OrbConfig {
    pub fn new(color_format: vk::Format, depth_format: vk::Format) -> Self {
        Self {
            color_format,
            depth_format,
            view_count: 2,
            reverse_z: false,
            shader_dir: None,
            theme_path: None,
            radiance: None,
        }
    }

    pub fn view_mask(&self) -> u32 {
        (1_u32 << self.view_count) - 1
    }
}

/// A perspective view in the same world space as the orb pose, with Vulkan clip coordinates.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub view_proj: Mat4,
    pub eye: Vec3,
}

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    /// Distance along the ray, in world metres, independent of the input direction length.
    pub distance: f32,
    pub position: Vec3,
    pub normal: Vec3,
}

#[repr(C)]
struct Push {
    view_proj: [[f32; 16]; 2],
    eye: [[f32; 4]; 2],
    center_radius: [f32; 4],
    local_from_world: [f32; 4],
    tint_glow: [f32; 4],
    motion: [f32; 4],
    flow_ripple_phase: [f32; 4],
}

const PUSH_BYTES: u32 = size_of::<Push>() as u32;

/// Radius in metres at unit pose scale.
pub const RADIUS_M: f32 = 0.06;

struct Pose {
    center: Vec3,
    world_from_local: Quat,
    scale: f32,
}

impl Pose {
    fn from_transform(transform: Mat4) -> Result<Self, String> {
        let upper = Mat3::from_mat4(transform);
        let scale = upper.x_axis.length();
        if !transform.is_finite()
            || scale <= 0.0
            || !scale.is_finite()
            || transform.x_axis.w != 0.0
            || transform.y_axis.w != 0.0
            || transform.z_axis.w != 0.0
            || transform.w_axis.w != 1.0
        {
            return Err(
                "orb pose must be a finite affine transform with positive uniform scale".into(),
            );
        }
        let rotation = upper * (1.0 / scale);
        let unit = rotation.transpose() * rotation;
        if !unit.abs_diff_eq(Mat3::IDENTITY, 0.0001)
            || rotation.determinant() <= 0.0
            || !(RADIUS_M * scale).is_normal()
        {
            return Err(
                "orb pose must be a rotation and translation with positive uniform scale".into(),
            );
        }
        Ok(Self {
            center: transform.w_axis.truncate(),
            world_from_local: Quat::from_mat3(&rotation).normalize(),
            scale,
        })
    }

    fn radius(&self) -> f32 {
        RADIUS_M * self.scale
    }

    fn hit_test(&self, origin: Vec3, direction: Vec3) -> Option<Hit> {
        let ray = direction.try_normalize()?;
        let offset = origin - self.center;
        let mid_t = -offset.dot(ray);
        let closest = offset + ray * mid_t;
        let half_chord_sq = self.radius().powi(2) - closest.length_squared();
        if half_chord_sq < 0.0 || !half_chord_sq.is_finite() {
            return None;
        }
        let half_chord = half_chord_sq.sqrt();
        let mut distance = mid_t - half_chord;
        let mut local_hit = closest - ray * half_chord;
        if distance < 0.0 {
            distance = mid_t + half_chord;
            local_hit = closest + ray * half_chord;
        }
        (distance >= 0.0).then(|| Hit {
            distance,
            position: self.center + local_hit,
            normal: local_hit.normalize(),
        })
    }
}

/// An orb and its frame-thread state. Each draw records a single quad in the active views.
pub struct Orb {
    active: Arc<Build>,
    retired: Vec<(u64, Arc<Build>)>,
    animation: Animation,
    pose: Pose,
    last_error: Option<String>,
}

impl Orb {
    /// Create the initial build synchronously. Bad overrides fall back to embedded assets and
    /// are reported in [Self::last_error].
    ///
    /// # Safety
    /// The Vulkan 1.3 device must have dynamic rendering and multiview enabled, and outlive
    /// this orb, all reload workers and all reload jobs. The caller must complete recorded GPU
    /// work before dropping the orb. Keep supplied radiance views alive through all GPU uses.
    pub unsafe fn new(ctx: &DeviceContext, mut config: OrbConfig) -> Result<Self, String> {
        if !(1..=2).contains(&config.view_count)
            || config.color_format == vk::Format::UNDEFINED
            || config.depth_format == vk::Format::UNDEFINED
        {
            return Err(
                "halcyon-orb requires one or two views with defined colour and depth formats".into(),
            );
        }
        for path in [&mut config.shader_dir, &mut config.theme_path]
            .into_iter()
            .flatten()
        {
            *path = std::path::absolute(&*path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        let shared = Arc::new(gpu::Shared::new(ctx, config)?);
        let (active, last_error) = Build::initial(shared)?;
        let animation = Animation::new(&active.theme);
        let pose = Pose::from_transform(Mat4::from_translation(Vec3::new(0.32, 1.65, -1.10)))?;
        Ok(Self {
            active,
            animation,
            pose,
            last_error,
            retired: Vec::new(),
        })
    }

    /// Another orb with the same look that shares this one's GPU objects, with a pose and an
    /// animation of its own. The safety contract of [`Self::new`] covers it, too.
    pub fn sibling(&self) -> Self {
        Self {
            active: self.active.clone(),
            retired: Vec::new(),
            animation: Animation::new(&self.active.theme),
            pose: Pose { ..self.pose },
            last_error: None,
        }
    }

    /// Advance to a monotonic host time in seconds. Call once per frame before dispatching
    /// state and pulse events. The first call establishes the clock origin.
    pub fn set_time(&mut self, seconds: f64) {
        self.animation.set_time(seconds, &self.active.theme);
    }

    pub fn set_state(&mut self, state: State) {
        self.animation.set_state(state, &self.active.theme);
    }

    /// Activity currently selected by the animation, including the automatic return from Done.
    pub fn state(&self) -> State {
        self.animation.state()
    }

    /// Trigger a tool-call pulse while Working. Pulses overlap if calls arrive close together.
    pub fn pulse(&mut self) {
        self.animation.pulse();
    }

    /// Set the stage-space transform of the sphere. Rotation also orients the inner cloud.
    /// Positive uniform scale is supported.
    pub fn set_pose(&mut self, transform: Mat4) -> Result<(), String> {
        self.pose = Pose::from_transform(transform)?;
        Ok(())
    }

    pub fn hit_test(&self, origin: Vec3, direction: Vec3) -> Option<Hit> {
        self.pose.hit_test(origin, direction)
    }

    pub fn theme(&self) -> &Theme {
        &self.active.theme
    }

    /// Startup override error, if the default build was needed. Workers return their own errors.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Take a snapshot for the host to send to a background worker.
    pub fn reload_worker(&self) -> ReloadWorker {
        ReloadWorker {
            base: self.active.clone(),
        }
    }

    /// Apply a prepared build between frames after submitting all commands that use the
    /// outgoing build. Pass the last serial of those submissions. Returns whether it changed.
    pub fn apply_reload(&mut self, job: ReloadJob, last_old_frame: u64) -> Result<bool, String> {
        if !Arc::ptr_eq(&job.base, &self.active) {
            return Err("stale orb reload job".into());
        }
        if let Some(next) = job.next {
            if self.active.theme != next.theme {
                self.animation.change_theme(&self.active.theme);
            }
            let old = std::mem::replace(&mut self.active, next);
            self.retired.push((last_old_frame, old));
            self.last_error = None;
            return Ok(true);
        }
        self.last_error = None;
        Ok(false)
    }

    /// Release superseded resources without blocking.
    ///
    /// # Safety
    /// All uses through the passed serial must have completed, and commands referencing
    /// those old builds must never be submitted again.
    pub unsafe fn retire_completed(&mut self, completed_frame: u64) {
        self.retired
            .retain(|(last_use, _)| *last_use > completed_frame);
    }

    /// Record the orb inside the projection layer's dynamic rendering pass and set the
    /// viewport/scissor to the supplied extent. Views are in view-mask index order.
    ///
    /// # Safety
    /// The recording command buffer must belong to this device and be inside a compatible
    /// rendering pass with the configured view mask, single-sampled formats, and writable depth.
    /// Follow the retirement contract for all recorded draws and radiance images.
    pub unsafe fn record_draw(&self, cmd: vk::CommandBuffer, extent: vk::Extent2D, views: &[View]) {
        let shared = &self.active.shared;
        assert_eq!(views.len(), shared.cfg.view_count as usize);
        if extent.width == 0 || extent.height == 0 {
            return;
        }
        let first = views[0];
        let second = *views.get(1).unwrap_or(&first);
        let look = self.animation.look(&self.active.theme);
        let (swirl_phase, flow_ripple_phase) = self.animation.phases();
        let push = Push {
            view_proj: [
                first.view_proj.to_cols_array(),
                second.view_proj.to_cols_array(),
            ],
            eye: [
                first.eye.extend(2.0 / extent.width as f32).to_array(),
                second.eye.extend(2.0 / extent.height as f32).to_array(),
            ],
            center_radius: self.pose.center.extend(self.pose.radius()).to_array(),
            local_from_world: self.pose.world_from_local.conjugate().to_array(),
            tint_glow: look.tint.extend(look.glow).to_array(),
            motion: [look.rim, look.swirl, look.ripple, swirl_phase],
            flow_ripple_phase,
        };

        let d = &shared.device;
        unsafe {
            d.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: extent.width as f32,
                    height: extent.height as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            d.cmd_set_scissor(
                cmd,
                0,
                &[vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent,
                }],
            );
            d.cmd_bind_pipeline(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                self.active.pipeline.handle,
            );
            d.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                self.active.pipeline.layout,
                0,
                &[self.active.bindings.set],
                &[],
            );
            d.cmd_push_constants(
                cmd,
                self.active.pipeline.layout,
                gpu::DRAW_STAGES,
                0,
                std::slice::from_raw_parts((&push as *const Push).cast(), PUSH_BYTES as usize),
            );
            d.cmd_draw(cmd, 4, 1, 0, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_testing_matches_pose_scale_and_rejects_backward_rays() {
        let m =
            Mat4::from_scale_rotation_translation(Vec3::splat(2.0), Quat::IDENTITY, Vec3::NEG_Z);
        let pose = Pose::from_transform(m).unwrap();
        let hit = pose.hit_test(Vec3::ZERO, Vec3::NEG_Z * 2.0).unwrap();
        assert!((hit.distance - 0.88).abs() < 1e-6);
        assert_eq!(hit.normal, Vec3::Z);
        let inside = pose.hit_test(Vec3::NEG_Z, Vec3::X).unwrap();
        assert!((inside.distance - 0.12).abs() < 1e-6);
        assert_eq!(inside.normal, Vec3::X);
        assert!(pose.hit_test(Vec3::ZERO, Vec3::Z).is_none());
        assert!(pose.hit_test(Vec3::ZERO, Vec3::ZERO).is_none());
        assert!(Pose::from_transform(Mat4::from_scale(Vec3::new(1.0, 2.0, 1.0))).is_err());
    }
}
