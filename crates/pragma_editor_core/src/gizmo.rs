//! Translate and rotate gizmos: ray hit tests on `pragma_math` types ([`Ray`], [`Aabb`],
//! [`Plane`]), drags that produce a delta, snapping, and the overlay lines that draw them.
//!
//! The gizmo keeps the same size on screen: its unit is `size_px` pixels at its origin's depth
//! ([`CameraView::world_per_pixel`]). Hit tests run in the gizmo's own space (origin at zero,
//! axes along `X`, `Y`, `Z`, one unit long), where the handles are axis-aligned boxes and rings.

use pragma_math::{Aabb, Plane, Quat, Ray, Vec3, scalar};
use pragma_runtime::prelude::Transform;

use crate::{CameraView, OverlayColor, OverlayLine, ViewportSize};

/// What the gizmo edits.
///
/// ```
/// use pragma_editor_core::GizmoMode;
/// assert_eq!(GizmoMode::default(), GizmoMode::Translate);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum GizmoMode {
    /// Move along an axis (W).
    #[default]
    Translate,
    /// Turn about an axis (E).
    Rotate,
}

/// A handle's axis.
///
/// ```
/// use pragma_editor_core::GizmoAxis;
/// use pragma_math::Vec3;
/// assert_eq!(GizmoAxis::Y.unit(), Vec3::Y);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum GizmoAxis {
    /// X (red).
    X,
    /// Y (green).
    Y,
    /// Z (blue).
    Z,
}

impl GizmoAxis {
    /// The three axes.
    pub const ALL: [Self; 3] = [Self::X, Self::Y, Self::Z];

    /// The unit vector.
    #[must_use]
    pub const fn unit(self) -> Vec3 {
        match self {
            Self::X => Vec3::X,
            Self::Y => Vec3::Y,
            Self::Z => Vec3::Z,
        }
    }

    /// The axis color.
    #[must_use]
    pub const fn color(self) -> OverlayColor {
        match self {
            Self::X => OverlayColor::X_AXIS,
            Self::Y => OverlayColor::Y_AXIS,
            Self::Z => OverlayColor::Z_AXIS,
        }
    }

    /// Two unit vectors perpendicular to the axis and to each other.
    const fn basis(self) -> (Vec3, Vec3) {
        match self {
            Self::X => (Vec3::Y, Vec3::Z),
            Self::Y => (Vec3::Z, Vec3::X),
            Self::Z => (Vec3::X, Vec3::Y),
        }
    }
}

/// The space the axes are in.
///
/// ```
/// use pragma_editor_core::GizmoSpace;
/// assert_eq!(GizmoSpace::default(), GizmoSpace::World);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum GizmoSpace {
    /// World axes.
    #[default]
    World,
    /// The entity's own axes.
    Local,
}

/// Snapping steps; `None` is free movement.
///
/// ```
/// use pragma_editor_core::Snap;
/// assert_eq!(Snap::step(0.26, Some(0.25)), 0.25);
/// assert_eq!(Snap::step(0.26, None), 0.26);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Snap {
    /// Translation step in world units.
    pub translate: Option<f32>,
    /// Rotation step in degrees.
    pub rotate_degrees: Option<f32>,
}

impl Snap {
    /// `value` rounded to a multiple of `step` (unchanged without a positive finite step).
    #[must_use]
    pub fn step(value: f32, step: Option<f32>) -> f32 {
        match step {
            Some(s) if s > 0.0 && s.is_finite() => scalar::round(value / s) * s,
            _ => value,
        }
    }
}

/// Where a gizmo is drawn: its origin, orientation and world size this frame.
///
/// ```
/// use pragma_editor_core::{CameraView, GizmoFrame, GizmoSpace, ViewportSize};
/// use pragma_math::Vec3;
/// use pragma_runtime::prelude::Transform;
///
/// let cam = CameraView::looking_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO);
/// let f = GizmoFrame::new(&Transform::IDENTITY, GizmoSpace::World, &cam, ViewportSize::new(800, 600), 100.0);
/// assert!(f.scale > 0.0);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct GizmoFrame {
    /// The origin in world space.
    pub origin: Vec3,
    /// The axes' orientation.
    pub rotation: Quat,
    /// The world length of one gizmo unit (an axis handle).
    pub scale: f32,
}

impl GizmoFrame {
    /// The frame of a gizmo on an entity at world transform `world`, `size_px` pixels long.
    #[must_use]
    pub fn new(
        world: &Transform,
        space: GizmoSpace,
        camera: &CameraView,
        size: ViewportSize,
        size_px: f32,
    ) -> Self {
        let rotation = match space {
            GizmoSpace::World => Quat::IDENTITY,
            GizmoSpace::Local => world.rotation,
        };
        let scale = camera.world_per_pixel(size, world.translation) * size_px;
        Self {
            origin: world.translation,
            rotation,
            scale,
        }
    }

    /// An axis in world space.
    #[must_use]
    pub fn axis(&self, axis: GizmoAxis) -> Vec3 {
        self.rotation * axis.unit()
    }

    /// A world ray in gizmo space (the same `t` along it).
    fn local_ray(&self, ray: Ray) -> Option<Ray> {
        if self.scale <= 0.0 || !self.scale.is_finite() {
            return None;
        }
        let inv = self.rotation.inverse();
        let o = inv * (ray.origin - self.origin) * (1.0 / self.scale);
        let d = inv * ray.direction * (1.0 / self.scale);
        Some(Ray::new(o, d))
    }

    /// A gizmo-space point in world space.
    fn world_point(&self, p: Vec3) -> Vec3 {
        self.origin + self.rotation * p * self.scale
    }
}

/// How a drag changed the dragged transforms: added to the translation, or turned about the
/// origin's axis.
///
/// ```
/// use pragma_editor_core::GizmoDelta;
/// use pragma_math::Vec3;
/// use pragma_runtime::prelude::Transform;
///
/// let t = GizmoDelta::Translate(Vec3::X).apply(&Transform::IDENTITY);
/// assert_eq!(t.translation, Vec3::X);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum GizmoDelta {
    /// A world-space offset.
    Translate(Vec3),
    /// A world-space rotation, applied before the start rotation (about the entity's origin).
    Rotate(Quat),
}

impl GizmoDelta {
    /// `start` changed by the delta (world space: for a child, convert first).
    #[must_use]
    pub fn apply(&self, start: &Transform) -> Transform {
        let mut t = *start;
        match *self {
            Self::Translate(d) => t.translation = start.translation + d,
            Self::Rotate(q) => {
                t.rotation = q.mul_quat(start.rotation).normalize_or(start.rotation);
            }
        }
        t
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Drag {
    axis: GizmoAxis,
    frame: GizmoFrame,
    /// Translate: the start parameter along the axis. Rotate: unused.
    start_s: f32,
    /// Rotate: the start direction in the ring's plane.
    start_dir: Vec3,
    delta: Option<GizmoDelta>,
}

/// The gizmo's interaction state: hover, one drag at a time.
///
/// ```
/// use pragma_editor_core::*;
/// use pragma_math::Vec3;
/// use pragma_runtime::prelude::Transform;
///
/// let cam = CameraView::looking_at(Vec3::new(0.0, 2.0, 10.0), Vec3::ZERO);
/// let size = ViewportSize::new(800, 600);
/// let frame = GizmoFrame::new(&Transform::IDENTITY, GizmoSpace::World, &cam, size, 100.0);
/// let mut gizmo = Gizmo::new();
///
/// // Press on the X handle, two thirds along it, and drag right.
/// let (x, y, _) = cam.project(size, frame.origin + Vec3::X * frame.scale * 0.66).unwrap();
/// assert!(gizmo.press(&frame, cam.ray(size, x, y).unwrap()));
/// let delta = gizmo.drag(cam.ray(size, x + 50.0, y).unwrap()).unwrap();
/// let GizmoDelta::Translate(d) = delta else { unreachable!() };
/// assert!(d.x > 0.0 && d.y.abs() < 1e-4 && d.z.abs() < 1e-4);
/// gizmo.release();
/// ```
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Gizmo {
    /// Translate or rotate.
    pub mode: GizmoMode,
    /// World or local axes.
    pub space: GizmoSpace,
    /// Snapping.
    pub snap: Snap,
    /// The handle length in pixels.
    pub size_px: f32,
    hovered: Option<GizmoAxis>,
    drag: Option<Drag>,
}

/// Half the thickness of a translate handle, in gizmo units.
const HANDLE_HALF: f32 = 0.07;
/// Where a translate handle starts and ends.
const HANDLE_FROM: f32 = 0.15;
const HANDLE_TO: f32 = 1.12;
/// The tolerance of a ring hit, in gizmo units.
const RING_TOLERANCE: f32 = 0.09;
const RING_SEGMENTS: u32 = 64;

impl Gizmo {
    /// A translate gizmo, world axes, 100 px long, no snapping.
    #[must_use]
    pub fn new() -> Self {
        Self {
            size_px: 100.0,
            ..Self::default()
        }
    }

    /// The hovered handle.
    #[must_use]
    pub fn hovered(&self) -> Option<GizmoAxis> {
        self.hovered
    }

    /// The dragged handle.
    #[must_use]
    pub fn dragging(&self) -> Option<GizmoAxis> {
        self.drag.map(|d| d.axis)
    }

    /// Whether a drag is under way.
    #[must_use]
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// The handle `ray` hits first, and the hit's `t`.
    #[must_use]
    pub fn hit(&self, frame: &GizmoFrame, ray: Ray) -> Option<(GizmoAxis, f32)> {
        let local = frame.local_ray(ray)?;
        let mut best: Option<(GizmoAxis, f32)> = None;
        for axis in GizmoAxis::ALL {
            let t = match self.mode {
                GizmoMode::Translate => {
                    let a = axis.unit();
                    let (u, v) = axis.basis();
                    let side = (u + v) * HANDLE_HALF;
                    let handle = Aabb::from_corners(a * HANDLE_FROM - side, a * HANDLE_TO + side);
                    local.intersect_aabb(handle)
                }
                GizmoMode::Rotate => {
                    let plane = Plane::from_point_normal(Vec3::ZERO, axis.unit());
                    local.intersect_plane(plane).filter(|t| {
                        let r = local.at(*t).length();
                        (r - 1.0).abs() < RING_TOLERANCE
                    })
                }
            };
            if let Some(t) = t
                && best.is_none_or(|(_, b)| t < b)
            {
                best = Some((axis, t));
            }
        }
        best
    }

    /// Updates the hovered handle (none while dragging); returns it.
    pub fn hover(&mut self, frame: &GizmoFrame, ray: Option<Ray>) -> Option<GizmoAxis> {
        if self.drag.is_none() {
            self.hovered = ray.and_then(|r| self.hit(frame, r)).map(|(a, _)| a);
        }
        self.hovered
    }

    /// Starts a drag when `ray` hits a handle: `true` when the gizmo took the press (the click
    /// must not pick).
    pub fn press(&mut self, frame: &GizmoFrame, ray: Ray) -> bool {
        let Some((axis, _)) = self.hit(frame, ray) else {
            return false;
        };
        let start_s = closest_on_axis(frame.origin, frame.axis(axis), ray).unwrap_or(0.0);
        let start_dir = ring_direction(frame, axis, ray).unwrap_or(Vec3::ZERO);
        self.hovered = Some(axis);
        self.drag = Some(Drag {
            axis,
            frame: *frame,
            start_s,
            start_dir,
            delta: None,
        });
        true
    }

    /// The delta from the drag's start to `ray` (snapped); `None` without a drag, or when the
    /// ray is parallel to the handle's plane or axis (the last delta is kept then).
    pub fn drag(&mut self, ray: Ray) -> Option<GizmoDelta> {
        let mode = self.mode;
        let snap = self.snap;
        let drag = self.drag.as_mut()?;
        let f = drag.frame;
        let axis = f.axis(drag.axis);
        let delta = match mode {
            GizmoMode::Translate => closest_on_axis(f.origin, axis, ray).map(|s| {
                let d = Snap::step(s - drag.start_s, snap.translate);
                GizmoDelta::Translate(axis * d)
            }),
            GizmoMode::Rotate => ring_direction(&f, drag.axis, ray).and_then(|v| {
                let v0 = drag.start_dir;
                if v0 == Vec3::ZERO {
                    return None;
                }
                let angle = scalar::atan2(axis.dot(v0.cross(v)), v0.dot(v));
                let deg = Snap::step(angle.to_degrees(), snap.rotate_degrees);
                Some(GizmoDelta::Rotate(Quat::from_axis_angle(
                    axis,
                    deg.to_radians(),
                )))
            }),
        };
        if let Some(d) = delta {
            drag.delta = Some(d);
        }
        drag.delta
    }

    /// Ends the drag; returns its last delta.
    pub fn release(&mut self) -> Option<GizmoDelta> {
        self.drag.take().and_then(|d| d.delta)
    }

    /// The lines that draw the gizmo (the active or hovered handle highlighted).
    #[must_use]
    pub fn lines(&self, frame: &GizmoFrame) -> Vec<OverlayLine> {
        let mut out = Vec::new();
        let active = self.dragging().or(self.hovered);
        for axis in GizmoAxis::ALL {
            let color = if active == Some(axis) {
                OverlayColor::ACTIVE
            } else {
                axis.color()
            };
            let (u, v) = axis.basis();
            let a = axis.unit();
            let mut line = |p: Vec3, q: Vec3| {
                out.push(OverlayLine::new(
                    frame.world_point(p),
                    frame.world_point(q),
                    color,
                    true,
                ));
            };
            match self.mode {
                GizmoMode::Translate => {
                    line(a * HANDLE_FROM, a);
                    // An arrow head: a cone of eight lines and its base.
                    let tip = a * HANDLE_TO;
                    let mut prev: Option<Vec3> = None;
                    for k in 0..=8_u8 {
                        let ang = f32::from(k) * core::f32::consts::TAU / 8.0;
                        let (s, c) = scalar::sin_cos(ang);
                        let b = a * 0.95 + (u * c + v * s) * 0.06;
                        line(b, tip);
                        if let Some(p) = prev {
                            line(p, b);
                        }
                        prev = Some(b);
                    }
                }
                GizmoMode::Rotate => {
                    let mut prev = u;
                    for k in 1..=RING_SEGMENTS {
                        #[allow(clippy::cast_precision_loss)]
                        let ang = k as f32 * core::f32::consts::TAU / RING_SEGMENTS as f32;
                        let (s, c) = scalar::sin_cos(ang);
                        let p = u * c + v * s;
                        line(prev, p);
                        prev = p;
                    }
                }
            }
        }
        out
    }
}

/// The parameter `s` of the point of the line `origin + axis * s` closest to `ray`; `None` when
/// they are (nearly) parallel.
fn closest_on_axis(origin: Vec3, axis: Vec3, ray: Ray) -> Option<f32> {
    let d = ray.direction;
    let w0 = origin - ray.origin;
    let a = axis.dot(axis);
    let b = axis.dot(d);
    let c = d.dot(d);
    let dd = axis.dot(w0);
    let e = d.dot(w0);
    let denom = a * c - b * b;
    // Within ~2.5° of looking along the axis, a drag along it is ill-conditioned.
    if denom <= 1e-3 * a * c || !denom.is_finite() {
        return None;
    }
    let s = (b * e - c * dd) / denom;
    s.is_finite().then_some(s)
}

/// The unit direction from the gizmo's origin to where `ray` crosses the ring's plane.
fn ring_direction(frame: &GizmoFrame, axis: GizmoAxis, ray: Ray) -> Option<Vec3> {
    let n = frame.axis(axis);
    let plane = Plane::from_point_normal(frame.origin, n);
    let t = ray.intersect_plane(plane).or_else(|| {
        // The ring's plane behind the ray (seen from the back): use the reversed plane test.
        Ray::new(ray.origin, -ray.direction)
            .intersect_plane(plane)
            .map(|t| -t)
    })?;
    (ray.at(t) - frame.origin).try_normalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (CameraView, ViewportSize, GizmoFrame) {
        let cam = CameraView::looking_at(Vec3::new(6.0, 5.0, 9.0), Vec3::ZERO);
        let size = ViewportSize::new(800, 600);
        let f = GizmoFrame::new(&Transform::IDENTITY, GizmoSpace::World, &cam, size, 100.0);
        (cam, size, f)
    }

    fn screen(cam: &CameraView, size: ViewportSize, p: Vec3) -> (f32, f32) {
        let (x, y, _) = cam.project(size, p).unwrap();
        (x, y)
    }

    #[test]
    fn hits_each_translate_handle() {
        let (cam, size, f) = setup();
        let g = Gizmo::new();
        for axis in GizmoAxis::ALL {
            let (x, y) = screen(&cam, size, f.origin + axis.unit() * f.scale * 0.7);
            let (hit, _) = g.hit(&f, cam.ray(size, x, y).unwrap()).unwrap();
            assert_eq!(hit, axis);
        }
        // Far from every handle.
        let (x, y) = screen(&cam, size, Vec3::new(3.0, 3.0, -3.0) * f.scale);
        assert!(g.hit(&f, cam.ray(size, x, y).unwrap()).is_none());
    }

    #[test]
    fn hits_each_rotate_ring() {
        let (cam, size, f) = setup();
        let g = Gizmo {
            mode: GizmoMode::Rotate,
            ..Gizmo::new()
        };
        for axis in GizmoAxis::ALL {
            let (u, v) = axis.basis();
            // A point of the ring facing the camera.
            let p = (u + v).try_normalize().unwrap() * f.scale;
            let (x, y) = screen(&cam, size, f.origin + p);
            let (hit, _) = g.hit(&f, cam.ray(size, x, y).unwrap()).unwrap();
            assert_eq!(hit, axis);
        }
    }

    #[test]
    fn translate_drag_follows_pointer_along_axis() {
        let (cam, size, f) = setup();
        let mut g = Gizmo::new();
        let start = f.origin + Vec3::X * f.scale * 0.6;
        let (x, y) = screen(&cam, size, start);
        assert!(g.press(&f, cam.ray(size, x, y).unwrap()));
        assert_eq!(g.dragging(), Some(GizmoAxis::X));
        // Move the pointer to where a point one unit further along X projects.
        let (x2, y2) = screen(&cam, size, start + Vec3::X);
        let d = g.drag(cam.ray(size, x2, y2).unwrap()).unwrap();
        let GizmoDelta::Translate(v) = d else {
            panic!("{d:?}")
        };
        assert!((v - Vec3::X).length() < 1e-3, "{v:?}");
        assert_eq!(g.release(), Some(d));
        assert!(!g.is_dragging());
    }

    #[test]
    fn translate_snaps() {
        let (cam, size, f) = setup();
        let mut g = Gizmo::new();
        g.snap.translate = Some(0.5);
        let start = f.origin + Vec3::Y * f.scale * 0.6;
        let (x, y) = screen(&cam, size, start);
        assert!(g.press(&f, cam.ray(size, x, y).unwrap()));
        let (x2, y2) = screen(&cam, size, start + Vec3::Y * 0.8);
        let Some(GizmoDelta::Translate(v)) = g.drag(cam.ray(size, x2, y2).unwrap()) else {
            panic!()
        };
        assert!((v - Vec3::Y).length() < 1e-5, "{v:?}");
    }

    #[test]
    fn rotate_drag_measures_angle() {
        let (cam, size, f) = setup();
        let mut g = Gizmo {
            mode: GizmoMode::Rotate,
            ..Gizmo::new()
        };
        g.snap.rotate_degrees = Some(5.0);
        // Ring Y lies in the XZ plane; start at +X (in front: toward the camera's side).
        let a = Vec3::new(1.0, 0.0, 1.0).try_normalize().unwrap() * f.scale;
        let (x, y) = screen(&cam, size, a);
        assert!(g.press(&f, cam.ray(size, x, y).unwrap()));
        assert_eq!(g.dragging(), Some(GizmoAxis::Y));
        // 30° further about +Y.
        let b = Quat::from_rotation_y(30.0_f32.to_radians()) * a;
        let (x2, y2) = screen(&cam, size, b);
        let Some(GizmoDelta::Rotate(q)) = g.drag(cam.ray(size, x2, y2).unwrap()) else {
            panic!()
        };
        let (axis, angle) = q.to_axis_angle();
        assert!((axis - Vec3::Y).length() < 1e-3, "{axis:?}");
        assert!(
            (angle.to_degrees() - 30.0).abs() < 1e-2,
            "{}",
            angle.to_degrees()
        );
        let t = GizmoDelta::Rotate(q).apply(&Transform::IDENTITY);
        assert!(t.rotation.is_normalized());
    }

    #[test]
    fn parallel_ray_keeps_last_delta() {
        let (cam, size, f) = setup();
        let mut g = Gizmo::new();
        let (x, y) = screen(&cam, size, f.origin + Vec3::Z * f.scale * 0.6);
        assert!(g.press(&f, cam.ray(size, x, y).unwrap()));
        let first = g.drag(cam.ray(size, x + 10.0, y + 10.0).unwrap());
        assert!(first.is_some());
        // A ray along the axis itself.
        let along = Ray::new(Vec3::new(0.0, 0.0, 10.0), Vec3::FORWARD);
        assert_eq!(g.drag(along), first);
    }

    #[test]
    fn hover_and_lines() {
        let (cam, size, f) = setup();
        let mut g = Gizmo::new();
        let (x, y) = screen(&cam, size, f.origin + Vec3::X * f.scale * 0.5);
        assert_eq!(g.hover(&f, cam.ray(size, x, y)), Some(GizmoAxis::X));
        let lines = g.lines(&f);
        assert!(lines.iter().any(|l| l.color == OverlayColor::ACTIVE));
        assert!(lines.iter().all(|l| l.on_top));
        g.mode = GizmoMode::Rotate;
        assert_eq!(g.lines(&f).len(), 3 * RING_SEGMENTS as usize);
    }
}
