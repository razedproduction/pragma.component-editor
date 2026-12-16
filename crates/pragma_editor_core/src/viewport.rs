//! The viewport contract (DECISIONS.md #3, #9): the narrow trait the engine implements so the
//! editor gets a picture and picking without depending on the renderer.
//!
//! The editor owns the camera ([`CameraView`]), the overlay (gizmo lines, the grid, the selection
//! outline) and the interaction; the engine owns everything that touches the GPU. Per frame the
//! editor calls [`ViewportHost::render`] once per viewport and shows the returned texture in the
//! UI; a click calls [`ViewportHost::request_pick`] and the answer arrives through
//! [`ViewportHost::poll_pick`] on a later frame (a GPU read-back is asynchronous).

use pragma_math::{Mat4, Quat, Ray, Vec3, Vec4, scalar};
use pragma_runtime::scene::SceneId;

/// A viewport of the editor (the editor may show several views of one world).
///
/// ```
/// use pragma_editor_core::ViewportId;
/// assert_eq!(ViewportId::MAIN, ViewportId(0));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ViewportId(pub u32);

impl ViewportId {
    /// The main viewport.
    pub const MAIN: Self = Self(0);
}

/// A size in physical pixels.
///
/// ```
/// use pragma_editor_core::ViewportSize;
/// let s = ViewportSize::new(1280, 720);
/// assert!((s.aspect() - 16.0 / 9.0).abs() < 1e-6);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ViewportSize {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl ViewportSize {
    /// A size.
    #[must_use]
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// Whether either side is zero (nothing to render).
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Width over height (1 for an empty size).
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn aspect(self) -> f32 {
        if self.is_empty() {
            1.0
        } else {
            self.width as f32 / self.height as f32
        }
    }
}

/// A perspective camera: what the editor tells the engine to render.
///
/// Right-handed, `-Z` forward, `+Y` up (the ecosystem's convention); pixel coordinates have their
/// origin at the top-left corner of the viewport, `y` down.
///
/// ```
/// use pragma_editor_core::{CameraView, ViewportSize};
/// use pragma_math::Vec3;
///
/// let cam = CameraView::looking_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO);
/// let size = ViewportSize::new(800, 600);
/// let ray = cam.ray(size, 400.0, 300.0).unwrap();
/// assert!((ray.direction - Vec3::FORWARD).length() < 1e-5);
/// let (x, y, _) = cam.project(size, Vec3::ZERO).unwrap();
/// assert!((x - 400.0).abs() < 1e-3 && (y - 300.0).abs() < 1e-3);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct CameraView {
    /// The eye.
    pub position: Vec3,
    /// The orientation (identity looks along `-Z`).
    pub rotation: Quat,
    /// The vertical field of view in radians.
    pub fov_y: f32,
    /// The near plane distance.
    pub near: f32,
    /// The far plane distance.
    pub far: f32,
}

impl Default for CameraView {
    fn default() -> Self {
        Self {
            position: Vec3::new(0.0, 0.0, 10.0),
            rotation: Quat::IDENTITY,
            fov_y: 60.0_f32.to_radians(),
            near: 0.05,
            far: 2000.0,
        }
    }
}

impl CameraView {
    /// A camera at `position` with `rotation`, the default lens.
    #[must_use]
    pub fn new(position: Vec3, rotation: Quat) -> Self {
        Self {
            position,
            rotation,
            ..Self::default()
        }
    }

    /// A camera at `eye` looking at `target` with `+Y` up.
    #[must_use]
    pub fn looking_at(eye: Vec3, target: Vec3) -> Self {
        let rotation = Quat::try_look_at_rh(eye, target, Vec3::UP)
            .map(Quat::inverse)
            .unwrap_or(Quat::IDENTITY);
        Self::new(eye, rotation)
    }

    /// With a lens.
    #[must_use]
    pub fn with_lens(mut self, fov_y: f32, near: f32, far: f32) -> Self {
        self.fov_y = fov_y;
        self.near = near;
        self.far = far;
        self
    }

    /// The forward direction.
    #[must_use]
    pub fn forward(&self) -> Vec3 {
        self.rotation * Vec3::FORWARD
    }

    /// The right direction.
    #[must_use]
    pub fn right(&self) -> Vec3 {
        self.rotation * Vec3::RIGHT
    }

    /// The up direction.
    #[must_use]
    pub fn up(&self) -> Vec3 {
        self.rotation * Vec3::UP
    }

    /// The world-to-view matrix.
    #[must_use]
    pub fn view(&self) -> Mat4 {
        Mat4::look_to_rh(self.position, self.forward(), self.up())
    }

    /// The view-to-clip matrix for a size (depth 0..1).
    #[must_use]
    pub fn projection(&self, size: ViewportSize) -> Mat4 {
        Mat4::perspective_rh(self.fov_y, size.aspect(), self.near, self.far)
    }

    /// The world-to-clip matrix.
    #[must_use]
    pub fn view_projection(&self, size: ViewportSize) -> Mat4 {
        self.projection(size) * self.view()
    }

    /// The ray from the eye through pixel `(x, y)` (fractional pixels; the center of pixel
    /// `(i, j)` is `(i + 0.5, j + 0.5)`), with a unit direction.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn ray(&self, size: ViewportSize, x: f32, y: f32) -> Option<Ray> {
        if size.is_empty() || !x.is_finite() || !y.is_finite() {
            return None;
        }
        let ndc_x = x / size.width as f32 * 2.0 - 1.0;
        let ndc_y = 1.0 - y / size.height as f32 * 2.0;
        let half = scalar::tan(self.fov_y * 0.5);
        let dir = self.forward()
            + self.right() * (ndc_x * half * size.aspect())
            + self.up() * (ndc_y * half);
        let dir = dir.try_normalize()?;
        Some(Ray::new(self.position, dir))
    }

    /// The pixel position and view depth of a world point, `None` behind the eye.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn project(&self, size: ViewportSize, point: Vec3) -> Option<(f32, f32, f32)> {
        let clip = self.view_projection(size) * Vec4::new(point.x, point.y, point.z, 1.0);
        if clip.w <= 1e-6 || size.is_empty() {
            return None;
        }
        let (nx, ny) = (clip.x / clip.w, clip.y / clip.w);
        let x = (nx + 1.0) * 0.5 * size.width as f32;
        let y = (1.0 - ny) * 0.5 * size.height as f32;
        Some((x, y, clip.w))
    }

    /// The world length one pixel covers at `point`'s depth: gizmos multiply their size by it to
    /// stay the same size on screen.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn world_per_pixel(&self, size: ViewportSize, point: Vec3) -> f32 {
        let depth = (point - self.position).dot(self.forward()).max(self.near);
        let h = size.height.max(1) as f32;
        2.0 * depth * scalar::tan(self.fov_y * 0.5) / h
    }
}

/// An sRGB color with alpha, for overlay lines.
///
/// ```
/// use pragma_editor_core::OverlayColor;
/// assert_eq!(OverlayColor::X_AXIS.0[0], 0xE5);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OverlayColor(pub [u8; 4]);

impl OverlayColor {
    /// The X axis (red).
    pub const X_AXIS: Self = Self([0xE5, 0x4B, 0x4B, 0xFF]);
    /// The Y axis (green).
    pub const Y_AXIS: Self = Self([0x6C, 0xC0, 0x4A, 0xFF]);
    /// The Z axis (blue).
    pub const Z_AXIS: Self = Self([0x40, 0x8C, 0xF0, 0xFF]);
    /// A hovered or dragged handle (yellow).
    pub const ACTIVE: Self = Self([0xFF, 0xD2, 0x3C, 0xFF]);
    /// The selection outline (orange).
    pub const SELECTION: Self = Self([0xFF, 0x9A, 0x2E, 0xFF]);
    /// The grid.
    pub const GRID: Self = Self([0x5A, 0x60, 0x6C, 0x90]);
}

/// A world-space line of the overlay.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct OverlayLine {
    /// One end.
    pub a: Vec3,
    /// The other end.
    pub b: Vec3,
    /// The color.
    pub color: OverlayColor,
    /// Drawn over the scene (gizmos) rather than depth-tested (the grid).
    pub on_top: bool,
}

impl OverlayLine {
    /// A line.
    #[must_use]
    pub const fn new(a: Vec3, b: Vec3, color: OverlayColor, on_top: bool) -> Self {
        Self {
            a,
            b,
            color,
            on_top,
        }
    }
}

/// What the editor draws over the scene: the engine routes it to its `DebugDraw` and its outline
/// pass (DECISIONS.md #3).
///
/// ```
/// use pragma_editor_core::Overlay;
/// let mut o = Overlay::default();
/// o.grid(10, 1.0);
/// assert_eq!(o.lines.len(), 42);
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct Overlay {
    /// Lines in world space.
    pub lines: Vec<OverlayLine>,
    /// Entities drawn with a selection outline; the last is the primary.
    pub selected: Vec<SceneId>,
}

impl Overlay {
    /// Clears for the next frame, keeping the capacity.
    pub fn clear(&mut self) {
        self.lines.clear();
        self.selected.clear();
    }

    /// A grid on the `y = 0` plane: `2 * half_cells + 1` lines along each axis.
    #[allow(clippy::cast_precision_loss)]
    pub fn grid(&mut self, half_cells: u32, cell: f32) {
        let n = half_cells as f32 * cell;
        for i in 0..=half_cells.saturating_mul(2) {
            let o = i as f32 * cell - n;
            self.lines.push(OverlayLine::new(
                Vec3::new(o, 0.0, -n),
                Vec3::new(o, 0.0, n),
                OverlayColor::GRID,
                false,
            ));
            self.lines.push(OverlayLine::new(
                Vec3::new(-n, 0.0, o),
                Vec3::new(n, 0.0, o),
                OverlayColor::GRID,
                false,
            ));
        }
    }
}

/// The texture a viewport was rendered into, as the engine names it for the UI's viewport node.
///
/// ```
/// use pragma_editor_core::ViewportTexture;
/// assert_eq!(ViewportTexture(7).0, 7);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewportTexture(pub u64);

/// A pending pick.
///
/// ```
/// use pragma_editor_core::PickTicket;
/// assert_eq!(PickTicket(3), PickTicket(3));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PickTicket(pub u64);

/// The state of a pick.
///
/// ```
/// use pragma_editor_core::PickPoll;
/// assert!(PickPoll::Ready(None).is_ready());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PickPoll {
    /// Not answered yet; poll again next frame.
    Pending,
    /// The entity under the pixel, or `None` for the background.
    Ready(Option<SceneId>),
    /// The pick was lost (the viewport resized, the device was lost); the editor drops it.
    Lost,
}

impl PickPoll {
    /// Whether the pick is answered.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }
}

/// What can go wrong in the engine's viewport.
///
/// ```
/// use pragma_editor_core::ViewportError;
/// assert_eq!(ViewportError::ZeroSize.to_string(), "the viewport has a zero size");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ViewportError {
    /// A zero-sized viewport cannot be rendered or picked.
    #[error("the viewport has a zero size")]
    ZeroSize,
    /// The host does not know the viewport (not rendered yet).
    #[error("unknown viewport {0:?}")]
    UnknownViewport(ViewportId),
    /// The pixel is outside the last rendered frame.
    #[error("pixel ({x}, {y}) is outside the viewport")]
    OutOfBounds {
        /// Column.
        x: u32,
        /// Row.
        y: u32,
    },
    /// The device was lost; the next frame recreates the resources.
    #[error("the device was lost")]
    DeviceLost,
    /// Any other failure of the engine's renderer.
    #[error("{0}")]
    Backend(String),
}

/// The viewport contract: implemented by the engine (pragma.engine's `pragma-editor`, over the
/// renderer's views on textures and its pick pass), by a test double in headless tests.
///
/// ```
/// use pragma_editor_core::*;
/// use pragma_runtime::scene::SceneId;
///
/// /// Everything is background.
/// #[derive(Default)]
/// struct Empty { next: u64 }
///
/// impl ViewportHost for Empty {
///     fn render(&mut self, _: ViewportId, size: ViewportSize, _: &CameraView, _: &Overlay)
///         -> Result<ViewportTexture, ViewportError> {
///         if size.is_empty() { return Err(ViewportError::ZeroSize); }
///         Ok(ViewportTexture(1))
///     }
///     fn request_pick(&mut self, _: ViewportId, _: u32, _: u32) -> Result<PickTicket, ViewportError> {
///         self.next += 1;
///         Ok(PickTicket(self.next))
///     }
///     fn poll_pick(&mut self, _: PickTicket) -> PickPoll { PickPoll::Ready(None) }
/// }
///
/// let mut host = Empty::default();
/// let cam = CameraView::default();
/// let size = ViewportSize::new(64, 64);
/// host.render(ViewportId::MAIN, size, &cam, &Overlay::default())?;
/// let t = host.request_pick(ViewportId::MAIN, 3, 4)?;
/// assert_eq!(host.poll_pick(t), PickPoll::Ready(None));
/// assert!(host.camera_ray(&cam, size, 32.0, 32.0).is_some());
/// # Ok::<(), ViewportError>(())
/// ```
pub trait ViewportHost {
    /// Renders the world as `camera` sees it into a texture of `size` physical pixels, with the
    /// overlay over it, and returns the texture for the UI's viewport node. Called at most once
    /// per viewport per frame; the texture stays valid until the next call for that viewport.
    ///
    /// # Errors
    ///
    /// [`ViewportError::ZeroSize`], [`ViewportError::DeviceLost`], [`ViewportError::Backend`].
    fn render(
        &mut self,
        viewport: ViewportId,
        size: ViewportSize,
        camera: &CameraView,
        overlay: &Overlay,
    ) -> Result<ViewportTexture, ViewportError>;

    /// Asks which entity is at pixel `(x, y)` of the viewport's last rendered frame. The answer
    /// comes through [`poll_pick`](Self::poll_pick), normally one or two frames later.
    ///
    /// # Errors
    ///
    /// [`ViewportError::UnknownViewport`], [`ViewportError::OutOfBounds`].
    fn request_pick(
        &mut self,
        viewport: ViewportId,
        x: u32,
        y: u32,
    ) -> Result<PickTicket, ViewportError>;

    /// The state of a pick; a ready answer is returned once, then the ticket is forgotten.
    fn poll_pick(&mut self, ticket: PickTicket) -> PickPoll;

    /// The world-space ray through pixel `(x, y)` (for gizmos and placement). The default is the
    /// camera's own math ([`CameraView::ray`]); a host with another projection overrides it.
    fn camera_ray(&self, camera: &CameraView, size: ViewportSize, x: f32, y: f32) -> Option<Ray> {
        camera.ray(size, x, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ray_and_project_agree() {
        let cam = CameraView::looking_at(Vec3::new(3.0, 4.0, 8.0), Vec3::new(0.0, 0.5, 0.0));
        let size = ViewportSize::new(640, 360);
        for &(x, y) in &[(10.5, 20.5), (320.0, 180.0), (600.0, 300.0)] {
            let ray = cam.ray(size, x, y).unwrap();
            let p = ray.at(7.0);
            let (px, py, depth) = cam.project(size, p).unwrap();
            assert!(
                (px - x).abs() < 1e-2 && (py - y).abs() < 1e-2,
                "{x},{y} -> {px},{py}"
            );
            assert!(depth > 0.0);
        }
    }

    #[test]
    fn behind_and_empty() {
        let cam = CameraView::looking_at(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let size = ViewportSize::new(100, 100);
        assert!(cam.project(size, Vec3::new(0.0, 0.0, 10.0)).is_none());
        assert!(cam.ray(ViewportSize::new(0, 10), 1.0, 1.0).is_none());
        assert!(cam.ray(size, f32::NAN, 1.0).is_none());
    }

    #[test]
    fn world_per_pixel_scales_with_depth() {
        let cam = CameraView::looking_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO);
        let size = ViewportSize::new(100, 100);
        let near = cam.world_per_pixel(size, Vec3::new(0.0, 0.0, 5.0));
        let far = cam.world_per_pixel(size, Vec3::new(0.0, 0.0, -10.0));
        assert!((far / near - 4.0).abs() < 1e-4);
    }
}
