//! Orbit camera (Z up), perspective or orthographic.

use nodrix_core::math::camera::rh as glam_cam;
use nodrix_core::math::{Mat4, Vec2, Vec3, Vec4Swizzles};

#[derive(Clone, Copy, Debug)]
pub struct OrbitCamera {
    pub target: Vec3,
    pub distance: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub fov_y: f32,
    pub ortho: bool,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self { target: Vec3::ZERO, distance: 9.0, yaw: (-60f32).to_radians(), pitch: 28f32.to_radians(), fov_y: 45f32.to_radians(), ortho: false }
    }
}

impl OrbitCamera {
    fn dir(&self) -> Vec3 {
        Vec3::new(self.pitch.cos() * self.yaw.cos(), self.pitch.cos() * self.yaw.sin(), self.pitch.sin())
    }
    pub fn eye(&self) -> Vec3 {
        self.target + self.dir() * self.distance
    }
    /// Unit vector from the scene towards the viewer.
    pub fn towards_viewer(&self) -> Vec3 {
        self.dir()
    }
    pub fn view(&self) -> Mat4 {
        glam_cam::view::look_at_mat4(self.eye(), self.target, Vec3::Z)
    }
    pub fn proj(&self, aspect: f32) -> Mat4 {
        let far = self.distance * 100.0 + 1000.0;
        if self.ortho {
            let h = self.distance * (self.fov_y * 0.5).tan();
            glam_cam::proj::directx::orthographic(-h * aspect, h * aspect, -h, h, -far, far)
        } else {
            let near = (self.distance * 0.002).clamp(0.0005, 0.5);
            glam_cam::proj::directx::perspective(self.fov_y, aspect, near, far)
        }
    }
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * 0.008;
        self.pitch = (self.pitch + dy * 0.008).clamp(-1.55, 1.55);
    }
    pub fn pan(&mut self, dx: f32, dy: f32, viewport_h: f32) {
        let view = self.view().inverse();
        let right = view.transform_vector3(Vec3::X);
        let up = view.transform_vector3(Vec3::Y);
        let wpp = self.world_per_pixel(viewport_h);
        self.target += (-right * dx + up * dy) * wpp;
    }
    pub fn zoom(&mut self, factor: f32) {
        self.distance = (self.distance * factor).clamp(0.01, 50_000.0);
    }
    /// World units per screen pixel at the target depth.
    pub fn world_per_pixel(&self, viewport_h: f32) -> f32 {
        2.0 * self.distance * (self.fov_y * 0.5).tan() / viewport_h.max(1.0)
    }
    pub fn frame(&mut self, center: Vec3, radius: f32) {
        self.target = center;
        self.distance = (radius.max(0.05) / (self.fov_y * 0.5).sin() * 1.1).max(0.1);
    }
    pub fn set_view(&mut self, yaw_deg: f32, pitch_deg: f32) {
        self.yaw = yaw_deg.to_radians();
        self.pitch = pitch_deg.to_radians().clamp(-1.5707, 1.5707);
    }
    /// World ray through normalized device coordinates.
    pub fn ray(&self, ndc: Vec2, aspect: f32) -> (Vec3, Vec3) {
        let inv = (self.proj(aspect) * self.view()).inverse();
        let a = inv * ndc.extend(0.0).extend(1.0);
        let b = inv * ndc.extend(1.0).extend(1.0);
        let a = a.xyz() / a.w;
        let b = b.xyz() / b.w;
        (a, (b - a).normalize())
    }
}
