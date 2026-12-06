//! First-person camera math in GoldSrc conventions: Z up, yaw around Z
//! (0 = +X, counter-clockwise), pitch positive looking down, units in inches.

use glam::camera::rh::{proj::directx, view};
use glam::{Mat4, Vec3};

#[derive(Clone, Copy)]
pub struct Camera {
    pub origin: Vec3,
    /// Degrees.
    pub pitch: f32,
    pub yaw: f32,
    /// Horizontal field of view in degrees (GoldSrc default 90).
    pub fov_x: f32,
}

impl Camera {
    pub fn forward(&self) -> Vec3 {
        let (p, y) = (self.pitch.to_radians(), self.yaw.to_radians());
        Vec3::new(p.cos() * y.cos(), p.cos() * y.sin(), -p.sin())
    }

    pub fn right(&self) -> Vec3 {
        let y = self.yaw.to_radians();
        Vec3::new(y.sin(), -y.cos(), 0.0)
    }

    pub fn add_look(&mut self, d_yaw: f32, d_pitch: f32) {
        self.yaw = (self.yaw + d_yaw).rem_euclid(360.0);
        self.pitch = (self.pitch + d_pitch).clamp(-89.0, 89.0);
    }

    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        self.view_proj_near(aspect, 4.0)
    }

    /// With a custom near plane: the first-person weapon needs ~1 unit so it isn't clipped.
    pub fn view_proj_near(&self, aspect: f32, near: f32) -> Mat4 {
        let fov_y = 2.0 * ((self.fov_x.to_radians() * 0.5).tan() / aspect).atan();
        // DirectX convention = wgpu clip space (Y up, depth 0..1).
        let proj = directx::perspective(fov_y, aspect, near, 16384.0);
        proj * view::look_to_mat4(self.origin, self.forward(), Vec3::Z)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axes() {
        let mut c = Camera { origin: Vec3::ZERO, pitch: 0.0, yaw: 90.0, fov_x: 90.0 };
        assert!((c.forward() - Vec3::Y).length() < 1e-5);
        assert!((c.right() - Vec3::X).length() < 1e-5, "facing +Y, right is +X");
        c.add_look(0.0, 200.0);
        assert_eq!(c.pitch, 89.0);
        assert!(c.forward().z < -0.99, "positive pitch looks down");
    }
}
