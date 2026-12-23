use underworld_openvr_sys::HmdMatrix34_t;
use glam::{Mat3, Quat, Vec3};
use openxr as xr;

pub fn pose(m: HmdMatrix34_t) -> (Vec3, Quat) {
    let col = |i| Vec3::new(m.m[0][i], m.m[1][i], m.m[2][i]);
    (
        col(3),
        Quat::from_mat3(&Mat3::from_cols(col(0), col(1), col(2))).normalize(),
    )
}

pub fn matrix(pos: Vec3, rot: Quat) -> HmdMatrix34_t {
    let mat = Mat3::from_quat(rot);
    HmdMatrix34_t {
        m: std::array::from_fn(|i| mat.row(i).extend(pos[i]).to_array()),
    }
}

pub fn fov(l: f32, r: f32, t: f32, b: f32) -> xr::Fovf {
    xr::Fovf {
        angle_left: l.atan(),
        angle_right: r.atan(),
        angle_up: (-t).atan(),
        angle_down: (-b).atan(),
    }
}

pub fn prediction(period: f32, since: f32, photons: f32) -> f32 {
    (period - since + photons).clamp(0., 0.05)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip() {
        let p = Vec3::new(1., -2., 3.);
        let r = Quat::from_rotation_y(0.75) * Quat::from_rotation_x(-1.3);
        let (q, s) = pose(matrix(p, r));
        assert_eq!(p, q);
        assert!(s.dot(r).abs() > 0.99999);
    }
    #[test]
    fn projection_signs() {
        let f = fov(-1., 0.7, -0.8, 1.2);
        assert_eq!(f.angle_left, -std::f32::consts::FRAC_PI_4);
        assert_eq!(f.angle_right, 0.7f32.atan());
        assert_eq!(f.angle_up, 0.8f32.atan());
        assert_eq!(f.angle_down, -1.2f32.atan());
    }
    #[test]
    fn bounded_prediction() {
        assert_eq!(prediction(0.01, 0.03, 0.005), 0.);
        assert_eq!(prediction(0.01, 0., 0.1), 0.05);
        assert!((prediction(0.01, 0.003, 0.002) - 0.009).abs() < 1e-6);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub pose: HmdMatrix34_t,
    pub width: f32,
    pub curvature: f32,
    pub bounds: [f32; 4],
    pub aspect: f32,
}

pub fn panel_to_overlay(
    pos: Vec3,
    rot: Quat,
    size: (f32, f32),
    radius: f32,
    used: (u32, u32),
    extent: ash::vk::Extent2D,
) -> Params {
    Params {
        pose: matrix(pos, rot),
        width: size.0,
        curvature: if radius > 0. {
            size.0 / (std::f32::consts::TAU * radius)
        } else {
            0.
        },
        bounds: [
            0.,
            0.,
            used.0 as f32 / extent.width as f32,
            used.1 as f32 / extent.height as f32,
        ],
        aspect: (size.0 / used.0 as f32) / (size.1 / used.1 as f32),
    }
}

#[test]
fn panel_geometry() {
    let panel = |r| {
        panel_to_overlay(
            Vec3::Z,
            Quat::IDENTITY,
            (1., 0.25),
            r,
            (800, 400),
            ash::vk::Extent2D {
                width: 1000,
                height: 800,
            },
        )
    };
    assert_eq!(panel(0.).curvature, 0.);
    let p = panel(2.);
    assert_eq!(p.curvature, 0.5 / std::f32::consts::TAU);
    assert_eq!(p.bounds, [0., 0., 0.8, 0.5]);
    assert_eq!(p.aspect, 2.);
    assert_eq!(pose(p.pose).0, Vec3::Z);
}
