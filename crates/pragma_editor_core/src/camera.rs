//! The viewport camera: orbit around a target, fly, pan, dolly, focus on the selection.

use pragma_math::{Aabb, Quat, Vec3, scalar};

use crate::{CameraView, ViewportSize};

/// Fly-mode movement this frame: each axis in `-1..=1` (WASD, Q/E).
///
/// ```
/// use pragma_editor_core::FlyInput;
/// let f = FlyInput { forward: 1.0, ..FlyInput::default() };
/// assert!(!f.is_idle());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FlyInput {
    /// Forward (+) and back (−).
    pub forward: f32,
    /// Right (+) and left (−).
    pub right: f32,
    /// Up (+) and down (−), in world `Y`.
    pub up: f32,
    /// Hold to move faster (Shift).
    pub fast: bool,
}

impl FlyInput {
    /// Whether nothing moves.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.forward == 0.0 && self.right == 0.0 && self.up == 0.0
    }
}

/// An orbit camera around a target, which also flies (the target moves with the eye).
///
/// Yaw turns about world `Y`, pitch about the camera's right axis; pitch stays within ±89°.
///
/// ```
/// use pragma_editor_core::{EditorCamera, ViewportSize};
/// use pragma_math::{Aabb, Vec3};
///
/// let mut cam = EditorCamera::default();
/// cam.focus(Aabb::from_center_half_extents(Vec3::new(5.0, 0.0, 0.0), Vec3::ONE));
/// assert_eq!(cam.target(), Vec3::new(5.0, 0.0, 0.0));
/// let view = cam.view();
/// assert!((view.position - cam.target()).length() > 1.0);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditorCamera {
    target: Vec3,
    yaw: f32,
    pitch: f32,
    distance: f32,
    fov_y: f32,
    /// Radians per pixel of an orbit or look drag.
    pub rotate_speed: f32,
    /// Units per second of fly movement.
    pub fly_speed: f32,
    goal: Option<(Vec3, f32)>,
}

impl Default for EditorCamera {
    fn default() -> Self {
        Self {
            target: Vec3::ZERO,
            yaw: 35.0_f32.to_radians(),
            pitch: -25.0_f32.to_radians(),
            distance: 12.0,
            fov_y: 55.0_f32.to_radians(),
            rotate_speed: 0.008,
            fly_speed: 6.0,
            goal: None,
        }
    }
}

const PITCH_LIMIT: f32 = 89.0 * core::f32::consts::PI / 180.0;
const MIN_DISTANCE: f32 = 0.05;
const MAX_DISTANCE: f32 = 10_000.0;

impl EditorCamera {
    /// A camera orbiting `target` at `distance`, with yaw and pitch in degrees.
    #[must_use]
    pub fn new(target: Vec3, yaw_degrees: f32, pitch_degrees: f32, distance: f32) -> Self {
        let mut c = Self {
            target,
            ..Self::default()
        };
        c.set_angles(yaw_degrees.to_radians(), pitch_degrees.to_radians());
        c.distance = scalar::clamp(distance, MIN_DISTANCE, MAX_DISTANCE);
        c
    }

    fn set_angles(&mut self, yaw: f32, pitch: f32) {
        if yaw.is_finite() {
            self.yaw = scalar::rem_euclid(yaw, core::f32::consts::TAU);
        }
        if pitch.is_finite() {
            self.pitch = scalar::clamp(pitch, -PITCH_LIMIT, PITCH_LIMIT);
        }
    }

    /// The orbit target.
    #[must_use]
    pub fn target(&self) -> Vec3 {
        self.target
    }

    /// The distance from the eye to the target.
    #[must_use]
    pub fn distance(&self) -> f32 {
        self.distance
    }

    /// Yaw and pitch in radians.
    #[must_use]
    pub fn angles(&self) -> (f32, f32) {
        (self.yaw, self.pitch)
    }

    /// The orientation.
    #[must_use]
    pub fn rotation(&self) -> Quat {
        Quat::from_rotation_y(self.yaw).mul_quat(Quat::from_rotation_x(self.pitch))
    }

    /// The eye.
    #[must_use]
    pub fn position(&self) -> Vec3 {
        self.target - self.rotation() * Vec3::FORWARD * self.distance
    }

    /// What the engine renders.
    #[must_use]
    pub fn view(&self) -> CameraView {
        CameraView::new(self.position(), self.rotation()).with_lens(self.fov_y, 0.05, 2000.0)
    }

    /// Orbits about the target by a pointer drag of `(dx, dy)` pixels.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.goal = None;
        self.set_angles(
            self.yaw - dx * self.rotate_speed,
            self.pitch - dy * self.rotate_speed,
        );
    }

    /// Turns the camera in place (fly look) by a pointer drag of `(dx, dy)` pixels: the eye stays,
    /// the target moves.
    pub fn look(&mut self, dx: f32, dy: f32) {
        self.goal = None;
        let eye = self.position();
        self.set_angles(
            self.yaw - dx * self.rotate_speed,
            self.pitch - dy * self.rotate_speed,
        );
        self.target = eye + self.rotation() * Vec3::FORWARD * self.distance;
    }

    /// Moves eye and target by a pointer drag of `(dx, dy)` pixels in the view plane, so the
    /// point under the pointer stays under it.
    pub fn pan(&mut self, dx: f32, dy: f32, size: ViewportSize) {
        self.goal = None;
        let view = self.view();
        let k = view.world_per_pixel(size, self.target);
        let delta = view.right() * (-dx * k) + view.up() * (dy * k);
        if delta.is_finite() {
            self.target += delta;
        }
    }

    /// Moves toward the target by wheel `steps` (positive is closer), exponentially.
    pub fn dolly(&mut self, steps: f32) {
        self.goal = None;
        if steps.is_finite() {
            let d = self.distance * scalar::exp(-0.15 * steps);
            self.distance = scalar::clamp(d, MIN_DISTANCE, MAX_DISTANCE);
        }
    }

    /// Flies for `dt` seconds.
    pub fn fly(&mut self, input: FlyInput, dt: f32) {
        if input.is_idle() || !dt.is_finite() || dt <= 0.0 {
            return;
        }
        self.goal = None;
        let r = self.rotation();
        let speed = self.fly_speed * if input.fast { 4.0 } else { 1.0 };
        let clamp = |v: f32| scalar::clamp(v, -1.0, 1.0);
        let delta = (r * Vec3::FORWARD * clamp(input.forward)
            + r * Vec3::RIGHT * clamp(input.right)
            + Vec3::UP * clamp(input.up))
            * (speed * dt);
        if delta.is_finite() {
            self.target += delta;
        }
    }

    /// The target and distance that frame `bounds`.
    fn framing(&self, bounds: Aabb) -> Option<(Vec3, f32)> {
        let center = bounds.center();
        let radius = (bounds.max - bounds.min).length() * 0.5;
        if !center.is_finite() || !radius.is_finite() {
            return None;
        }
        let radius = radius.max(0.25);
        let d = radius / scalar::sin(self.fov_y * 0.5) * 1.6;
        Some((center, scalar::clamp(d, MIN_DISTANCE, MAX_DISTANCE)))
    }

    /// Frames `bounds` at once (F with a selection).
    pub fn focus(&mut self, bounds: Aabb) {
        if let Some((t, d)) = self.framing(bounds) {
            self.goal = None;
            self.target = t;
            self.distance = d;
        }
    }

    /// Frames `bounds` smoothly over the next frames of [`update`](Self::update).
    pub fn focus_smooth(&mut self, bounds: Aabb) {
        self.goal = self.framing(bounds);
    }

    /// Whether a smooth focus is under way.
    #[must_use]
    pub fn is_animating(&self) -> bool {
        self.goal.is_some()
    }

    /// Advances a smooth focus by `dt` seconds (critically damped, about 0.25 s).
    pub fn update(&mut self, dt: f32) {
        let Some((t, d)) = self.goal else { return };
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let k = 1.0 - scalar::exp(-dt * 14.0);
        self.target += (t - self.target) * k;
        self.distance += (d - self.distance) * k;
        if (t - self.target).length() < 1e-3 && (d - self.distance).abs() < 1e-3 {
            self.target = t;
            self.distance = d;
            self.goal = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orbit_keeps_distance_and_target() {
        let mut c = EditorCamera::new(Vec3::new(1.0, 2.0, 3.0), 0.0, 0.0, 10.0);
        for _ in 0..50 {
            c.orbit(13.0, -7.0);
            let d = (c.position() - c.target()).length();
            assert!((d - 10.0).abs() < 1e-3);
        }
        assert_eq!(c.target(), Vec3::new(1.0, 2.0, 3.0));
        let (_, p) = c.angles();
        assert!(p.abs() <= PITCH_LIMIT + 1e-6);
    }

    #[test]
    fn view_looks_at_target() {
        let c = EditorCamera::new(Vec3::new(2.0, 0.0, 0.0), 40.0, -30.0, 6.0);
        let v = c.view();
        let to_target = (c.target() - v.position).try_normalize().unwrap();
        assert!((to_target - v.forward()).length() < 1e-5);
    }

    #[test]
    fn look_keeps_eye() {
        let mut c = EditorCamera::default();
        let eye = c.position();
        c.look(40.0, 10.0);
        assert!((c.position() - eye).length() < 1e-4);
    }

    #[test]
    fn fly_moves_forward() {
        let mut c = EditorCamera::new(Vec3::ZERO, 0.0, 0.0, 5.0);
        let before = c.position();
        c.fly(
            FlyInput {
                forward: 1.0,
                ..FlyInput::default()
            },
            0.5,
        );
        let moved = c.position() - before;
        assert!((moved - Vec3::FORWARD * 3.0).length() < 1e-4);
    }

    #[test]
    fn pan_keeps_point_under_pointer() {
        let size = ViewportSize::new(800, 600);
        let mut c = EditorCamera::new(Vec3::ZERO, 20.0, -20.0, 8.0);
        let before = c.view().project(size, c.target()).unwrap();
        let world_point = c.target();
        c.pan(30.0, -12.0, size);
        let after = c.view().project(size, world_point).unwrap();
        assert!(
            (after.0 - before.0 - 30.0).abs() < 0.5,
            "{before:?} {after:?}"
        );
        assert!(
            (after.1 - before.1 + 12.0).abs() < 0.5,
            "{before:?} {after:?}"
        );
    }

    #[test]
    fn smooth_focus_converges() {
        let mut c = EditorCamera::default();
        let b = Aabb::from_center_half_extents(Vec3::new(4.0, 1.0, -2.0), Vec3::splat(0.5));
        c.focus_smooth(b);
        for _ in 0..120 {
            c.update(1.0 / 60.0);
        }
        assert!(!c.is_animating());
        assert_eq!(c.target(), b.center());
        c.dolly(f32::NAN);
        c.orbit(f32::NAN, 0.0);
        assert!(c.position().is_finite());
    }
}
