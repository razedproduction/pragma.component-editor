//! The pragma editor library: the model of `pragma_editor_core`, the panels of
//! `pragma_editor_panels` and the viewport tools as one [`Editor`], plus [`EditorModule`] for a
//! runtime `App`.
//!
//! It is a library, not the editor program: pragma.engine's `pragma-editor` owns the window,
//! the renderer and the integration, and implements the [viewport contract](ViewportHost)
//! (DECISIONS.md #1, #3, #9).
//!
//! # A frame
//!
//! ```text
//! editor.handle_input(&events, &ui, &world, &mut host);   // viewport tools, shortcuts
//! editor.apply(&mut world);                               // sync point: requests -> commands
//! let texture = editor.render_viewport(&mut host, &world)?; // camera + overlay -> engine
//! ui.frame_with(&pool, &input, |im| editor.ui(im, &world)); // panels queue requests
//! editor.apply(&mut world);                               // the panels' requests
//! runner_input.control.extend(editor.take_control_events()); // play / pause / step
//! ```
//!
//! Every change of the world goes through the [`CommandStack`] (DECISIONS.md #4), so every
//! change can be undone; the [`LogBuffer`] collects `tracing` events for the log panel.
//!
//! ```
//! use pragma_editor::{Editor, prelude::*};
//! use pragma_editor::core::pragma_ecs::World;
//! use pragma_editor::core::pragma_math::Vec3;
//! use pragma_editor::core::pragma_runtime::prelude::Transform;
//!
//! let mut world = World::new();
//! let crate_box = world.spawn_bundle((Name::new("Crate"), Transform::IDENTITY))?;
//! let mut editor = Editor::new();
//! editor.request(EditorRequest::Select { entity: crate_box, mode: SelectMode::Replace });
//! editor.request(EditorRequest::SetField {
//!     entity: crate_box,
//!     component: "transform".into(),
//!     field: "translation".into(),
//!     value: FieldValue::Vec3(Vec3::new(1.0, 2.0, 3.0)),
//! });
//! editor.apply(&mut world);
//! assert_eq!(world.get::<Transform>(crate_box).map(|t| t.translation), Some(Vec3::new(1.0, 2.0, 3.0)));
//! editor.request(EditorRequest::Undo);
//! editor.apply(&mut world);
//! assert_eq!(world.get::<Transform>(crate_box), Some(&Transform::IDENTITY));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![forbid(unsafe_code)]

mod module;

pub use module::{EditorModule, EditorResource};

/// The editor model (`pragma_editor_core`).
pub use pragma_editor_core as core;
/// The panels (`pragma_editor_panels`).
pub use pragma_editor_panels as panels;

/// The names most editor code needs.
pub mod prelude {
    pub use pragma_editor_core::{
        CameraView, CommandCx, CommandStack, ComponentAccess, EditorCamera, EditorCommand,
        EditorError, EditorRequest, FieldInfo, FieldKind, FieldValue, Gizmo, GizmoAxis, GizmoDelta,
        GizmoMode, GizmoSpace, Inspectors, LogBuffer, LogFilter, LogLevel, Name, Overlay,
        OverlayColor, OverlayLine, PickPoll, PickTicket, PlayControl, PlayState, SelectMode,
        Selection, SetField, Snap, ViewportError, ViewportHost, ViewportId, ViewportSize,
        ViewportTexture,
    };
    pub use pragma_editor_panels::{DockLayout, DockNodes, PanelState};
}

use pragma_editor_core::pragma_ecs::{Entity, World};
use pragma_editor_core::pragma_runtime::prelude::{
    ControlEvent, GlobalTransform, Parent, RuntimeReport, Transform,
};
use pragma_editor_core::{
    CommandCx, CommandStack, EditorCamera, EditorRequest, FieldValue, FlyInput, FrameStats, Gizmo,
    GizmoDelta, GizmoFrame, GizmoMode, Inspectors, LogBuffer, Overlay, PickPoll, PickTicket,
    PlayControl, SelectMode, Selection, SetField, StatsHistory, ViewportError, ViewportHost,
    ViewportId, ViewportSize, ViewportTexture,
};
use pragma_editor_panels::{DockLayout, DockNodes, PanelCx, PanelState};
use pragma_math::{Aabb, Quat, Vec3};
use pragma_ui::core::geometry::{Rect, Vec2};
use pragma_ui::core::id::ImageId;
use pragma_ui::core::input::{
    InputEvent, Key, KeyEvent, Modifiers, PointerButton, PointerPhase, UserId, WheelDelta,
};
use pragma_ui::prelude::{Im, Ui};
use pragma_ui::widgets::TextEditing;

/// The `tracing` target of the editor's events.
pub const LOG_TARGET: &str = "pragma_editor";

/// A pointer interaction in the viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Interaction {
    Idle,
    /// Pressed, not moved far yet: a click picks on release.
    Click {
        at: Vec2,
        mode: SelectMode,
    },
    /// Dragging a gizmo handle.
    Gizmo,
    /// Orbiting (secondary button), panning (middle) or looking (secondary + fly keys).
    Orbit {
        last: Vec2,
    },
    Pan {
        last: Vec2,
    },
}

/// A dragged entity: its local transform at the start and its parent's world transform.
#[derive(Debug, Clone, Copy)]
struct DragTarget {
    entity: Entity,
    start: Transform,
    parent: Option<Transform>,
}

/// The viewport's state on the editor side.
#[derive(Debug, Clone, Copy)]
struct ViewportState {
    /// The physical size the engine renders.
    size: ViewportSize,
    /// The image node's rectangle in logical pixels (the last UI frame).
    rect: Option<Rect>,
    /// Physical pixels per logical pixel.
    scale: f32,
    pointer: Option<Vec2>,
    interaction: Interaction,
    modifiers: Modifiers,
    fly: FlyInput,
}

/// The editor: model, tools, panels' state and the request queue.
///
/// See the [crate documentation](crate) for a frame and an example.
#[derive(Debug)]
pub struct Editor {
    /// The selection.
    pub selection: Selection,
    /// The history.
    pub history: CommandStack,
    /// Field access (register the game's components here).
    pub inspectors: Inspectors,
    /// Play, pause, step.
    pub play: PlayControl,
    /// The viewport camera.
    pub camera: EditorCamera,
    /// The gizmo.
    pub gizmo: Gizmo,
    /// The log panel's buffer; install [`LogBuffer::layer`] in the subscriber.
    pub log: LogBuffer,
    /// Frame stats.
    pub stats: StatsHistory,
    /// The panels' own state.
    pub panels: PanelState,
    /// The layout of the panels.
    pub layout: DockLayout,
    /// An entity's world bounds, for focusing (the engine passes its meshes' bounds); the default
    /// is [`origin_bounds`].
    pub bounds: fn(&World, Entity) -> Option<Aabb>,
    requests: Vec<EditorRequest>,
    picks: Vec<(PickTicket, SelectMode)>,
    viewport: ViewportState,
    viewport_image: Option<ImageId>,
    nodes: DockNodes,
    drag: Vec<DragTarget>,
    overlay: Overlay,
    errors: u64,
}

impl Default for Editor {
    fn default() -> Self {
        Self::new()
    }
}

impl Editor {
    /// An editor with the built-in accessors, a 2000-record log, a 1600 × 900 layout.
    #[must_use]
    pub fn new() -> Self {
        Self {
            selection: Selection::new(),
            history: CommandStack::default(),
            inspectors: Inspectors::with_builtins(),
            play: PlayControl::new(),
            camera: EditorCamera::default(),
            gizmo: Gizmo::new(),
            log: LogBuffer::new(2000),
            stats: StatsHistory::new(120),
            panels: PanelState::default(),
            layout: DockLayout::for_window(1600.0, 900.0),
            bounds: origin_bounds,
            requests: Vec::new(),
            picks: Vec::new(),
            viewport: ViewportState {
                size: ViewportSize::new(960, 600),
                rect: None,
                scale: 1.0,
                pointer: None,
                interaction: Interaction::Idle,
                modifiers: Modifiers::NONE,
                fly: FlyInput::default(),
            },
            viewport_image: None,
            nodes: DockNodes::default(),
            drag: Vec::new(),
            overlay: Overlay::default(),
            errors: 0,
        }
    }

    /// Lays the panels out for a window of `width` × `height` logical pixels at `scale` physical
    /// pixels per logical one.
    pub fn set_window(&mut self, width: f32, height: f32, scale: f32) {
        self.layout = DockLayout::for_window(width, height);
        self.viewport.scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let px = |v: f32| (v * self.viewport.scale).round().max(1.0) as u32;
        self.viewport.size =
            ViewportSize::new(px(self.layout.viewport.0), px(self.layout.viewport.1));
    }

    /// The viewport's size in physical pixels.
    #[must_use]
    pub fn viewport_size(&self) -> ViewportSize {
        self.viewport.size
    }

    /// The UI image showing the engine's viewport texture (the engine maps its
    /// [`ViewportTexture`] to an image of the UI until U5's viewport nodes).
    pub fn set_viewport_image(&mut self, image: Option<ImageId>) {
        self.viewport_image = image;
    }

    /// The nodes of the last UI frame (the viewport image, the hierarchy rows).
    #[must_use]
    pub fn nodes(&self) -> &DockNodes {
        &self.nodes
    }

    /// The overlay of the last [`render_viewport`](Self::render_viewport).
    #[must_use]
    pub fn overlay(&self) -> &Overlay {
        &self.overlay
    }

    /// Requests that failed since the editor started (each is also a `WARN` in the log).
    #[must_use]
    pub fn errors(&self) -> u64 {
        self.errors
    }

    /// Queues a request for the next [`apply`](Self::apply).
    pub fn request(&mut self, request: EditorRequest) {
        self.requests.push(request);
    }

    /// The control events for the runner's next `FrameInput` (play, pause, step, time scale).
    pub fn take_control_events(&mut self) -> Vec<ControlEvent> {
        self.play.take_events()
    }

    /// Records a frame's runtime report for the stats panel.
    pub fn record_report(&mut self, report: &RuntimeReport, entities: usize) {
        self.stats.push(FrameStats::from_report(report, entities));
    }

    /// Records a frame's stats (headless use without a runtime).
    pub fn record_frame(&mut self, stats: FrameStats) {
        self.stats.push(stats);
    }

    /// The sync point: applies the queued requests to the world through the command stack, in
    /// order. A failing request is logged and skipped.
    pub fn apply(&mut self, world: &mut World) {
        let requests = std::mem::take(&mut self.requests);
        for r in requests {
            if let Err(e) = self.apply_one(world, r.clone()) {
                self.errors = self.errors.saturating_add(1);
                tracing::warn!(target: LOG_TARGET, request = r.name(), "{e}");
            }
        }
        self.selection.retain_alive(world);
        for change in self.selection.take_changes() {
            tracing::trace!(target: LOG_TARGET, ?change, "selection");
        }
    }

    fn apply_one(
        &mut self,
        world: &mut World,
        request: EditorRequest,
    ) -> Result<(), pragma_editor_core::EditorError> {
        let mut cx = CommandCx::new(world, &self.inspectors);
        match request {
            EditorRequest::Select { entity, mode } => {
                if !cx.world.contains(entity) {
                    return Err(pragma_editor_core::EditorError::MissingEntity(entity));
                }
                self.selection.select(entity, mode);
                let label = pragma_editor_panels::entity_label(cx.world, entity);
                tracing::info!(target: LOG_TARGET, "selected {label} ({} in selection)", self.selection.len());
            }
            EditorRequest::ClearSelection => {
                self.selection.clear();
                tracing::info!(target: LOG_TARGET, "selection cleared");
            }
            EditorRequest::SetField {
                entity,
                component,
                field,
                value,
            } => {
                let in_group = self.history.in_group();
                let shown = value.to_string();
                self.history.execute(
                    Box::new(SetField::new(
                        entity,
                        component.clone(),
                        field.clone(),
                        value,
                    )),
                    &mut cx,
                )?;
                if in_group {
                    tracing::trace!(target: LOG_TARGET, "{component}.{field} = {shown}");
                } else {
                    tracing::info!(target: LOG_TARGET, "set {component}.{field} = {shown}");
                }
            }
            EditorRequest::BeginEdit(label) => {
                tracing::info!(target: LOG_TARGET, "begin {label}");
                self.history.begin_group(label)?;
            }
            EditorRequest::EndEdit => {
                self.history.end_group()?;
                if let Some(l) = self.history.undo_label() {
                    tracing::info!(target: LOG_TARGET, "end {l}: one undo step ({} in history)", self.history.undo_len());
                }
            }
            EditorRequest::CancelEdit => {
                self.history.cancel_group(&mut cx)?;
                tracing::info!(target: LOG_TARGET, "edit cancelled");
            }
            EditorRequest::Undo => {
                let label = self.history.undo_label();
                self.history.undo(&mut cx)?;
                tracing::info!(target: LOG_TARGET, "undo: {}", label.unwrap_or_default());
            }
            EditorRequest::Redo => {
                let label = self.history.redo_label();
                self.history.redo(&mut cx)?;
                tracing::info!(target: LOG_TARGET, "redo: {}", label.unwrap_or_default());
            }
            EditorRequest::Play => {
                self.play.play();
                tracing::info!(target: LOG_TARGET, "play");
            }
            EditorRequest::Pause => {
                self.play.pause();
                tracing::info!(target: LOG_TARGET, "pause");
            }
            EditorRequest::Stop => {
                self.play.stop();
                tracing::info!(target: LOG_TARGET, "stop");
            }
            EditorRequest::Step(n) => {
                self.play.step(n);
                tracing::info!(target: LOG_TARGET, "step {n}");
            }
            EditorRequest::FocusSelection => {
                if let Some(b) = selection_bounds(cx.world, &self.selection, self.bounds) {
                    self.camera.focus_smooth(b);
                    tracing::info!(target: LOG_TARGET, "focus on the selection");
                }
            }
            EditorRequest::SetGizmoMode(mode) => {
                self.gizmo.mode = mode;
                tracing::info!(target: LOG_TARGET, "gizmo: {mode:?}");
            }
            EditorRequest::SetGizmoSpace(space) => {
                self.gizmo.space = space;
                tracing::info!(target: LOG_TARGET, "gizmo space: {space:?}");
            }
            EditorRequest::SetSnap(snap) => {
                self.gizmo.snap = snap;
            }
            _ => {}
        }
        Ok(())
    }

    /// Builds the panels in the default docked layout; their requests apply at the next
    /// [`apply`](Self::apply).
    pub fn ui(&mut self, im: &mut Im<'_>, world: &World) {
        let select_mode = select_mode(self.viewport.modifiers);
        let mut cx = PanelCx {
            world,
            selection: &self.selection,
            inspectors: &self.inspectors,
            history: &self.history,
            play: self.play.state(),
            gizmo: &self.gizmo,
            log: &self.log,
            stats: &self.stats,
            select_mode,
            requests: &mut self.requests,
        };
        self.nodes = pragma_editor_panels::dock(
            im,
            &mut cx,
            &mut self.panels,
            &self.layout,
            self.viewport_image,
        );
    }

    /// The gizmo's frame on the primary selected entity.
    #[must_use]
    pub fn gizmo_frame(&self, world: &World) -> Option<GizmoFrame> {
        let e = self.selection.primary()?;
        let t = world_transform(world, e)?;
        Some(GizmoFrame::new(
            &t,
            self.gizmo.space,
            &self.camera.view(),
            self.viewport.size,
            self.gizmo.size_px * self.viewport.scale,
        ))
    }

    /// The viewport pixel of a logical UI position.
    fn to_pixel(&self, p: Vec2) -> Option<(f32, f32)> {
        let r = self.viewport.rect?;
        let s = self.viewport.scale;
        Some(((p.x - r.min.x) * s, (p.y - r.min.y) * s))
    }

    fn over_viewport(&self, p: Vec2) -> bool {
        self.viewport.rect.is_some_and(|r| r.contains(p))
    }

    /// Routes the frame's input: shortcuts (when no widget has the keyboard focus) and pointer
    /// input over the viewport (camera, gizmo, picking). `ui` is the UI as last laid out.
    pub fn handle_input(
        &mut self,
        events: &[InputEvent],
        ui: &Ui,
        world: &World,
        host: &mut dyn ViewportHost,
        dt: f32,
    ) {
        self.viewport.rect = self.nodes.viewport.and_then(|n| ui.rect(n));
        // Shortcuts unless a text field has the keyboard.
        let keyboard_free = ui
            .focused(UserId::PRIMARY)
            .and_then(|n| ui.behavior::<TextEditing>(n))
            .is_none();
        for e in events {
            match e {
                InputEvent::Key(k) => {
                    self.viewport.modifiers = k.modifiers;
                    if keyboard_free {
                        self.key(k);
                    }
                }
                InputEvent::Pointer(p) => {
                    self.viewport.modifiers = p.modifiers;
                    self.pointer(p.position, p.phase, world, host);
                }
                InputEvent::Wheel(w) if self.over_viewport(w.position) => {
                    let steps = match w.delta {
                        WheelDelta::Lines(v) => v.y,
                        WheelDelta::Pixels(v) => v.y / 40.0,
                        _ => 0.0,
                    };
                    self.camera.dolly(steps);
                }
                _ => {}
            }
        }
        self.camera.fly(self.viewport.fly, dt);
        self.camera.update(dt);
        // Hover highlighting.
        if let (Some(frame), Interaction::Idle) =
            (self.gizmo_frame(world), self.viewport.interaction)
        {
            let ray = self
                .viewport
                .pointer
                .filter(|p| self.over_viewport(*p))
                .and_then(|p| self.to_pixel(p))
                .and_then(|(x, y)| host.camera_ray(&self.camera.view(), self.viewport.size, x, y));
            self.gizmo.hover(&frame, ray);
        }
    }

    fn key(&mut self, k: &KeyEvent) {
        let ctrl = k.modifiers.contains(Modifiers::CTRL) || k.modifiers.contains(Modifiers::META);
        let shift = k.modifiers.contains(Modifiers::SHIFT);
        let axis = |on: bool| if on { 1.0 } else { 0.0 };
        if let Key::Character(c) = k.key {
            let c = c.to_ascii_lowercase();
            // Fly keys while the secondary button looks around.
            let flying = matches!(self.viewport.interaction, Interaction::Orbit { .. });
            if flying && !ctrl {
                let v = axis(k.pressed);
                match c {
                    'w' => self.viewport.fly.forward = v,
                    's' => self.viewport.fly.forward = -v,
                    'd' => self.viewport.fly.right = v,
                    'a' => self.viewport.fly.right = -v,
                    'e' => self.viewport.fly.up = v,
                    'q' => self.viewport.fly.up = -v,
                    _ => {}
                }
                self.viewport.fly.fast = shift;
                return;
            }
            if !k.pressed {
                return;
            }
            match (c, ctrl, shift) {
                ('z', true, false) => self.request(EditorRequest::Undo),
                ('z', true, true) | ('y', true, _) => self.request(EditorRequest::Redo),
                ('w', false, _) => self.request(EditorRequest::SetGizmoMode(GizmoMode::Translate)),
                ('e', false, _) => self.request(EditorRequest::SetGizmoMode(GizmoMode::Rotate)),
                ('f', false, _) => self.request(EditorRequest::FocusSelection),
                _ => {}
            }
            return;
        }
        if k.pressed && k.key == Key::Escape {
            if self.viewport.interaction == Interaction::Gizmo {
                self.gizmo.release();
                self.drag.clear();
                self.viewport.interaction = Interaction::Idle;
                self.request(EditorRequest::CancelEdit);
            } else {
                self.request(EditorRequest::ClearSelection);
            }
        }
    }

    fn pointer(
        &mut self,
        p: Vec2,
        phase: PointerPhase,
        world: &World,
        host: &mut dyn ViewportHost,
    ) {
        self.viewport.pointer = Some(p);
        let view = self.camera.view();
        let size = self.viewport.size;
        let ray = self
            .to_pixel(p)
            .and_then(|(x, y)| host.camera_ray(&view, size, x, y));
        match (phase, self.viewport.interaction) {
            (PointerPhase::Pressed(PointerButton::Primary), Interaction::Idle)
                if self.over_viewport(p) =>
            {
                let took = match (self.gizmo_frame(world), ray) {
                    (Some(frame), Some(ray)) => self.gizmo.press(&frame, ray),
                    _ => false,
                };
                if took {
                    self.begin_gizmo_drag(world);
                } else {
                    self.viewport.interaction = Interaction::Click {
                        at: p,
                        mode: select_mode(self.viewport.modifiers),
                    };
                }
            }
            (PointerPhase::Pressed(PointerButton::Secondary), Interaction::Idle)
                if self.over_viewport(p) =>
            {
                self.viewport.interaction = Interaction::Orbit { last: p };
            }
            (PointerPhase::Pressed(PointerButton::Middle), Interaction::Idle)
                if self.over_viewport(p) =>
            {
                self.viewport.interaction = Interaction::Pan { last: p };
            }
            (PointerPhase::Moved, Interaction::Gizmo) => {
                if let Some(delta) = ray.and_then(|r| self.gizmo.drag(r)) {
                    self.drag_to(delta);
                }
            }
            (PointerPhase::Moved, Interaction::Orbit { last }) => {
                let (dx, dy) = (p.x - last.x, p.y - last.y);
                if self.viewport.fly.is_idle() {
                    self.camera.orbit(dx, dy);
                } else {
                    self.camera.look(dx, dy);
                }
                self.viewport.interaction = Interaction::Orbit { last: p };
            }
            (PointerPhase::Moved, Interaction::Pan { last }) => {
                let k = self.viewport.scale;
                self.camera
                    .pan((p.x - last.x) * k, (p.y - last.y) * k, size);
                self.viewport.interaction = Interaction::Pan { last: p };
            }
            (PointerPhase::Moved, Interaction::Click { at, .. }) => {
                // A press that moves is not a click.
                if (p.x - at.x).hypot(p.y - at.y) > 4.0 {
                    self.viewport.interaction = Interaction::Idle;
                }
            }
            (PointerPhase::Released(PointerButton::Primary), Interaction::Gizmo) => {
                if let Some(delta) = ray.and_then(|r| self.gizmo.drag(r)) {
                    self.drag_to(delta);
                }
                self.gizmo.release();
                self.drag.clear();
                self.request(EditorRequest::EndEdit);
                self.viewport.interaction = Interaction::Idle;
            }
            (PointerPhase::Released(PointerButton::Primary), Interaction::Click { mode, .. }) => {
                self.viewport.interaction = Interaction::Idle;
                if let Some((x, y)) = self.to_pixel(p) {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    match host.request_pick(ViewportId::MAIN, x.max(0.0) as u32, y.max(0.0) as u32)
                    {
                        Ok(t) => self.picks.push((t, mode)),
                        Err(e) => tracing::warn!(target: LOG_TARGET, "pick: {e}"),
                    }
                }
            }
            (
                PointerPhase::Released(PointerButton::Secondary | PointerButton::Middle)
                | PointerPhase::Cancelled,
                Interaction::Orbit { .. } | Interaction::Pan { .. },
            ) => {
                self.viewport.interaction = Interaction::Idle;
                self.viewport.fly = FlyInput::default();
            }
            (PointerPhase::Cancelled, Interaction::Gizmo) => {
                self.gizmo.release();
                self.drag.clear();
                self.request(EditorRequest::CancelEdit);
                self.viewport.interaction = Interaction::Idle;
            }
            _ => {}
        }
    }

    fn begin_gizmo_drag(&mut self, world: &World) {
        self.drag = self
            .selection
            .entities()
            .iter()
            .filter_map(|&entity| {
                let start = *world.get::<Transform>(entity)?;
                let parent = world
                    .get::<Parent>(entity)
                    .and_then(|p| world_transform(world, p.get()));
                Some(DragTarget {
                    entity,
                    start,
                    parent,
                })
            })
            .collect();
        let label = match self.gizmo.mode {
            GizmoMode::Translate => "Move",
            _ => "Rotate",
        };
        let n = self.drag.len();
        self.request(EditorRequest::BeginEdit(if n == 1 {
            label.to_owned()
        } else {
            format!("{label} {n} entities")
        }));
        self.viewport.interaction = Interaction::Gizmo;
        tracing::debug!(target: LOG_TARGET, axis = ?self.gizmo.dragging(), "gizmo drag");
    }

    fn drag_to(&mut self, delta: GizmoDelta) {
        let mut out = Vec::with_capacity(self.drag.len());
        for t in &self.drag {
            let (field, value) = match delta {
                GizmoDelta::Translate(d) => {
                    // A world offset in the parent's space.
                    let local = match t.parent {
                        Some(p) => {
                            let inv = p.rotation.inverse();
                            let s = p.scale;
                            let v = inv * d;
                            Vec3::new(v.x / s.x, v.y / s.y, v.z / s.z)
                        }
                        None => d,
                    };
                    ("translation", FieldValue::Vec3(t.start.translation + local))
                }
                GizmoDelta::Rotate(q) => {
                    let q = match t.parent {
                        Some(p) => p.rotation.inverse().mul_quat(q).mul_quat(p.rotation),
                        None => q,
                    };
                    let r: Quat = q.mul_quat(t.start.rotation).normalize_or(t.start.rotation);
                    ("rotation", FieldValue::Quat(r))
                }
                _ => continue,
            };
            out.push(EditorRequest::SetField {
                entity: t.entity,
                component: "transform".into(),
                field: field.into(),
                value,
            });
        }
        self.requests.extend(out);
    }

    /// Builds the overlay (grid, selection, gizmo), asks the engine to render the viewport, and
    /// polls pending picks (a ready pick queues a selection).
    ///
    /// # Errors
    ///
    /// The host's error (the editor keeps working; the viewport shows the last texture).
    pub fn render_viewport(
        &mut self,
        host: &mut dyn ViewportHost,
        world: &World,
    ) -> Result<ViewportTexture, ViewportError> {
        // Picks first: an answer selects before this frame's overlay is built.
        let mut keep = Vec::with_capacity(self.picks.len());
        for (ticket, mode) in std::mem::take(&mut self.picks) {
            match host.poll_pick(ticket) {
                PickPoll::Pending => keep.push((ticket, mode)),
                PickPoll::Ready(Some(entity)) => {
                    self.request(EditorRequest::Select { entity, mode });
                }
                PickPoll::Ready(None) => {
                    if mode == SelectMode::Replace {
                        self.request(EditorRequest::ClearSelection);
                    }
                }
                _ => tracing::debug!(target: LOG_TARGET, "pick lost"),
            }
        }
        self.picks = keep;
        self.overlay.clear();
        self.overlay.grid(10, 1.0);
        self.overlay
            .selected
            .extend_from_slice(self.selection.entities());
        if let Some(frame) = self.gizmo_frame(world) {
            self.overlay.lines.extend(self.gizmo.lines(&frame));
        }
        host.render(
            ViewportId::MAIN,
            self.viewport.size,
            &self.camera.view(),
            &self.overlay,
        )
    }

    /// Whether picks are waiting for the engine.
    #[must_use]
    pub fn picks_pending(&self) -> usize {
        self.picks.len()
    }
}

fn select_mode(m: Modifiers) -> SelectMode {
    if m.contains(Modifiers::CTRL) || m.contains(Modifiers::META) {
        SelectMode::Toggle
    } else if m.contains(Modifiers::SHIFT) {
        SelectMode::Add
    } else {
        SelectMode::Replace
    }
}

/// An entity's world transform: its `GlobalTransform` when it has a parent (propagated by the
/// runtime), otherwise its `Transform`.
#[must_use]
pub fn world_transform(world: &World, entity: Entity) -> Option<Transform> {
    if world.get::<Parent>(entity).is_some()
        && let Some(g) = world
            .get::<GlobalTransform>(entity)
            .and_then(GlobalTransform::to_transform)
    {
        return Some(g);
    }
    world.get::<Transform>(entity).copied()
}

/// A unit box around the entity's origin, scaled by its world scale: the bounds an editor
/// without mesh data can know.
#[must_use]
pub fn origin_bounds(world: &World, entity: Entity) -> Option<Aabb> {
    let t = world_transform(world, entity)?;
    Some(Aabb::from_center_half_extents(
        t.translation,
        t.scale.abs() * 0.5,
    ))
}

/// The union of the selected entities' bounds.
#[must_use]
pub fn selection_bounds(
    world: &World,
    selection: &Selection,
    bounds: fn(&World, Entity) -> Option<Aabb>,
) -> Option<Aabb> {
    let mut b: Option<Aabb> = None;
    for &e in selection.entities() {
        let Some(eb) = bounds(world, e) else {
            continue;
        };
        b = Some(match b {
            None => eb,
            Some(a) => Aabb::from_min_max(a.min.min(eb.min), a.max.max(eb.max)),
        });
    }
    b
}
