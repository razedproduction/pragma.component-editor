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
//! editor.handle_input(&events, &ui, &world, &mut host, dt); // shortcuts, viewport tools
//! editor.apply(&mut world);                                 // sync point: requests -> commands
//! let texture = editor.render_viewport(&mut host, &world)?; // camera + overlay -> engine
//! // the UI bridge shows `texture` for Editor::VIEWPORT_TEXTURE
//! ui.frame_with(&pool, &input, |im| editor.ui(im, &world)); // panels queue requests
//! editor.apply(&mut world);                                 // the panels' requests
//! runner_input.control.extend(editor.take_control_events()); // play / pause / step
//! ```
//!
//! Every change of the world goes through the [`CommandStack`] (DECISIONS.md #4) as a field
//! write through the runtime's type registry (DECISIONS.md #13), so every change can be undone;
//! the [`LogBuffer`] collects `tracing` events for the log panel.
//!
//! ```
//! use pragma_editor::{Editor, prelude::*};
//! use pragma_editor::core::pragma_ecs::World;
//! use pragma_editor::core::pragma_math::Vec3;
//! use pragma_editor::core::pragma_runtime::prelude::{Name, Transform, TypeRegistry};
//! use pragma_editor::core::{TRANSFORM, vec3_value};
//!
//! let mut world = World::new();
//! TypeRegistry::update(&mut world, |r| r.register_component::<Transform>())?;
//! let crate_box = world.spawn_bundle((Name::new("Crate"), Transform::IDENTITY))?;
//! let mut editor = Editor::new();
//! editor.request(EditorRequest::Select { entity: crate_box, mode: SelectMode::Replace });
//! editor.request(EditorRequest::SetField {
//!     entity: crate_box,
//!     component: TRANSFORM.into(),
//!     path: "translation".into(),
//!     value: vec3_value(Vec3::new(1.0, 2.0, 3.0)),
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
        CameraView, CommandCx, CommandStack, EditorCamera, EditorCommand, EditorError,
        EditorRequest, Gizmo, GizmoAxis, GizmoDelta, GizmoMode, GizmoSpace, LogBuffer, LogFilter,
        LogLevel, NAME, Overlay, OverlayColor, OverlayLine, PickPoll, PickTicket, PlayControl,
        PlayState, SelectMode, Selection, SetField, Snap, TRANSFORM, ViewportError, ViewportHost,
        ViewportId, ViewportSize, ViewportTexture,
    };
    pub use pragma_editor_panels::{DockNodes, PanelState};
}

use pragma_editor_core::pragma_ecs::{Entity, World};
use pragma_editor_core::pragma_runtime::prelude::{
    ControlEvent, GlobalTransform, Parent, RuntimeReport, Transform,
};
use pragma_editor_core::pragma_runtime::reflect::TypeRegistry;
use pragma_editor_core::{
    CommandCx, CommandStack, EditorCamera, EditorRequest, FlyInput, FrameStats, Gizmo, GizmoDelta,
    GizmoFrame, GizmoMode, LogBuffer, Overlay, PickPoll, PickTicket, PlayControl, SelectMode,
    Selection, SetField, StatsHistory, TRANSFORM, ViewportError, ViewportHost, ViewportId,
    ViewportSize, ViewportTexture, describe, quat_value, vec3_value,
};
use pragma_editor_panels::{DockNodes, PanelCx, PanelState};
use pragma_math::{Aabb, Quat, Vec3};
use pragma_ui::core::geometry::Vec2;
use pragma_ui::core::input::{InputEvent, Key, KeyEvent, Modifiers, PointerButton, UserId};
use pragma_ui::core::texture::ExternalTexture;
use pragma_ui::prelude::{Im, Ui};
use pragma_ui::widgets::{TextEditing, ViewportEvent};

/// The `tracing` target of the editor's events.
pub const LOG_TARGET: &str = "pragma_editor";

/// Logical pixels per wheel line (the UI's default `wheel_line`).
const WHEEL_LINE: f32 = 40.0;

/// A pointer interaction in the viewport (positions in viewport pixels).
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
    /// Orbiting (secondary button; with fly keys held: looking).
    Orbit {
        last: Vec2,
    },
    /// Panning (middle button).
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
#[derive(Debug, Clone)]
struct ViewportState {
    /// The size the engine renders, in pixels (the viewport node's physical size).
    size: ViewportSize,
    /// Logical pixels to viewport pixels.
    scale: f32,
    pointer: Option<Vec2>,
    interaction: Interaction,
    modifiers: Modifiers,
    fly: FlyInput,
    /// The viewport node's events of the last UI frame, handled by the next `handle_input`.
    events: Vec<ViewportEvent>,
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
    /// The panels' own state (the dock layout among it).
    pub panels: PanelState,
    /// An entity's world bounds, for focusing (the engine passes its meshes' bounds); the default
    /// is [`origin_bounds`].
    pub bounds: fn(&World, Entity) -> Option<Aabb>,
    requests: Vec<EditorRequest>,
    picks: Vec<(PickTicket, SelectMode)>,
    viewport: ViewportState,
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
    /// The UI texture handle of the scene view: the engine's UI bridge maps it to the texture
    /// [`render_viewport`](Self::render_viewport) returned (`set_external`).
    pub const VIEWPORT_TEXTURE: ExternalTexture = ExternalTexture(0x0ED1_7000);

    /// An editor with a 2000-record log and the default docks.
    #[must_use]
    pub fn new() -> Self {
        Self {
            selection: Selection::new(),
            history: CommandStack::default(),
            play: PlayControl::new(),
            camera: EditorCamera::default(),
            gizmo: Gizmo::new(),
            log: LogBuffer::new(2000),
            stats: StatsHistory::new(120),
            panels: PanelState::default(),
            bounds: origin_bounds,
            requests: Vec::new(),
            picks: Vec::new(),
            viewport: ViewportState {
                size: ViewportSize::new(640, 400),
                scale: 1.0,
                pointer: None,
                interaction: Interaction::Idle,
                modifiers: Modifiers::NONE,
                fly: FlyInput::default(),
                events: Vec::new(),
            },
            nodes: DockNodes::default(),
            drag: Vec::new(),
            overlay: Overlay::default(),
            errors: 0,
        }
    }

    /// The viewport's size in pixels (the scene view node's physical size, from the last UI
    /// frame).
    #[must_use]
    pub fn viewport_size(&self) -> ViewportSize {
        self.viewport.size
    }

    /// The nodes of the last UI frame (the scene view, the hierarchy list, the inspector rows).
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
    /// order. A failing request is logged and skipped (a refused field write also shows on its
    /// inspector row).
    pub fn apply(&mut self, world: &mut World) {
        let requests = std::mem::take(&mut self.requests);
        for r in requests {
            if let Err(e) = self.apply_one(world, r.clone()) {
                self.errors = self.errors.saturating_add(1);
                tracing::warn!(target: LOG_TARGET, request = r.name(), "{e}");
                if let EditorRequest::SetField {
                    component, path, ..
                } = &r
                {
                    self.panels
                        .inspector
                        .set_error(component, path, e.to_string());
                }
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
        let mut cx = CommandCx::new(world);
        match request {
            EditorRequest::Select { entity, mode } => {
                if !cx.world.contains(entity) {
                    return Err(pragma_editor_core::EditorError::MissingEntity(entity));
                }
                self.selection.select(entity, mode);
                let label = pragma_editor_panels::entity_label(cx.world, entity);
                tracing::info!(
                    target: LOG_TARGET,
                    "selected {label} ({} in selection)",
                    self.selection.len()
                );
            }
            EditorRequest::ClearSelection => {
                if !self.selection.is_empty() {
                    self.selection.clear();
                    tracing::info!(target: LOG_TARGET, "selection cleared");
                }
            }
            EditorRequest::SetField {
                entity,
                component,
                path,
                value,
            } => {
                let in_group = self.history.in_group();
                let command = SetField::new(entity, component, path, value);
                let target = command.target();
                let shown = describe(command.new_value());
                self.history.execute(Box::new(command), &mut cx)?;
                if in_group {
                    tracing::trace!(target: LOG_TARGET, "{target} = {shown}");
                } else {
                    tracing::info!(target: LOG_TARGET, "set {target} = {shown}");
                }
            }
            EditorRequest::BeginEdit(label) => {
                tracing::info!(target: LOG_TARGET, "begin {label}");
                self.history.begin_group(label)?;
            }
            EditorRequest::EndEdit => {
                self.history.end_group()?;
                if let Some(l) = self.history.undo_label() {
                    tracing::info!(
                        target: LOG_TARGET,
                        "end {l}: one undo step ({} in history)",
                        self.history.undo_len()
                    );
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

    /// Builds the editor's UI (menu bar, toolbar, docks) at the top level of a UI frame; the
    /// panels' requests apply at the next [`apply`](Self::apply), the scene view's input goes to
    /// the next [`handle_input`](Self::handle_input).
    pub fn ui(&mut self, im: &mut Im<'_>, world: &World) {
        let registry = TypeRegistry::from_world(world);
        let size = (self.viewport.size.width, self.viewport.size.height);
        let mut cx = PanelCx {
            world,
            registry: &registry,
            selection: &self.selection,
            history: &self.history,
            play: self.play.state(),
            gizmo: &self.gizmo,
            log: &self.log,
            stats: &self.stats,
            select_mode: select_mode(self.viewport.modifiers),
            viewport: (Self::VIEWPORT_TEXTURE, size),
            requests: &mut self.requests,
        };
        self.nodes = pragma_editor_panels::dock(im, &mut cx, &mut self.panels);
        if let Some(v) = self.nodes.viewport.as_mut() {
            self.viewport.events.append(&mut v.events);
            let (w, h) = v.physical_size;
            if w > 0 && h > 0 {
                let size = ViewportSize::new(w, h);
                if size != self.viewport.size {
                    tracing::debug!(target: LOG_TARGET, "viewport resized to {w}×{h}");
                    self.viewport.size = size;
                }
                #[allow(clippy::cast_precision_loss)]
                let scale = w as f32 / v.rect.width().max(1.0);
                self.viewport.scale = scale;
            }
        }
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

    /// Routes the frame's input: shortcuts from `events` (unless a text field has the keyboard),
    /// and the scene view's events of the last UI frame to the camera, the gizmo and picking.
    pub fn handle_input(
        &mut self,
        events: &[InputEvent],
        ui: &Ui,
        world: &World,
        host: &mut dyn ViewportHost,
        dt: f32,
    ) {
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
                InputEvent::Pointer(p) => self.viewport.modifiers = p.modifiers,
                _ => {}
            }
        }
        for e in std::mem::take(&mut self.viewport.events) {
            self.viewport_event(&e, world, host);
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
                .and_then(|p| host.camera_ray(&self.camera.view(), self.viewport.size, p.x, p.y));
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
                ('w', false, _) => {
                    self.request(EditorRequest::SetGizmoMode(GizmoMode::Translate));
                }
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

    fn viewport_event(&mut self, e: &ViewportEvent, world: &World, host: &mut dyn ViewportHost) {
        let view = self.camera.view();
        let size = self.viewport.size;
        let ray_at = |p: Vec2| host.camera_ray(&view, size, p.x, p.y);
        match (e, self.viewport.interaction) {
            (ViewportEvent::PointerMove { position }, interaction) => {
                let p = *position;
                self.viewport.pointer = Some(p);
                match interaction {
                    Interaction::Gizmo => {
                        if let Some(delta) = ray_at(p).and_then(|r| self.gizmo.drag(r)) {
                            self.drag_to(delta);
                        }
                    }
                    Interaction::Orbit { last } => {
                        let k = 1.0 / self.viewport.scale.max(1e-3);
                        let (dx, dy) = ((p.x - last.x) * k, (p.y - last.y) * k);
                        if self.viewport.fly.is_idle() {
                            self.camera.orbit(dx, dy);
                        } else {
                            self.camera.look(dx, dy);
                        }
                        self.viewport.interaction = Interaction::Orbit { last: p };
                    }
                    Interaction::Pan { last } => {
                        self.camera.pan(p.x - last.x, p.y - last.y, size);
                        self.viewport.interaction = Interaction::Pan { last: p };
                    }
                    Interaction::Click { at, .. } => {
                        // A press that moves is not a click.
                        if (p.x - at.x).hypot(p.y - at.y) > 4.0 * self.viewport.scale {
                            self.viewport.interaction = Interaction::Idle;
                        }
                    }
                    Interaction::Idle => {}
                }
            }
            (
                ViewportEvent::PointerDown {
                    button,
                    position,
                    modifiers,
                },
                Interaction::Idle,
            ) => {
                let p = *position;
                self.viewport.pointer = Some(p);
                self.viewport.modifiers = *modifiers;
                match button {
                    PointerButton::Primary => {
                        let took = match (self.gizmo_frame(world), ray_at(p)) {
                            (Some(frame), Some(ray)) => self.gizmo.press(&frame, ray),
                            _ => false,
                        };
                        if took {
                            self.begin_gizmo_drag(world);
                        } else {
                            self.viewport.interaction = Interaction::Click {
                                at: p,
                                mode: select_mode(*modifiers),
                            };
                        }
                    }
                    PointerButton::Secondary => {
                        self.viewport.interaction = Interaction::Orbit { last: p };
                    }
                    PointerButton::Middle => {
                        self.viewport.interaction = Interaction::Pan { last: p };
                    }
                    _ => {}
                }
            }
            (
                ViewportEvent::PointerUp {
                    button, position, ..
                },
                interaction,
            ) => {
                let p = *position;
                match (button, interaction) {
                    (PointerButton::Primary, Interaction::Gizmo) => {
                        if let Some(delta) = ray_at(p).and_then(|r| self.gizmo.drag(r)) {
                            self.drag_to(delta);
                        }
                        self.gizmo.release();
                        self.drag.clear();
                        self.request(EditorRequest::EndEdit);
                        self.viewport.interaction = Interaction::Idle;
                    }
                    (PointerButton::Primary, Interaction::Click { mode, .. }) => {
                        self.viewport.interaction = Interaction::Idle;
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        let (x, y) = (p.x.max(0.0) as u32, p.y.max(0.0) as u32);
                        match host.request_pick(ViewportId::MAIN, x, y) {
                            Ok(t) => self.picks.push((t, mode)),
                            Err(e) => tracing::warn!(target: LOG_TARGET, "pick: {e}"),
                        }
                    }
                    (
                        PointerButton::Secondary | PointerButton::Middle,
                        Interaction::Orbit { .. } | Interaction::Pan { .. },
                    ) => {
                        self.viewport.interaction = Interaction::Idle;
                        self.viewport.fly = FlyInput::default();
                    }
                    _ => {}
                }
            }
            // The UI reports the wheel in logical pixels (40 per line).
            (ViewportEvent::Wheel { delta, .. }, _) => self.camera.dolly(delta.y / WHEEL_LINE),
            (ViewportEvent::Leave, Interaction::Idle) => self.viewport.pointer = None,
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
            let (path, value) = match delta {
                GizmoDelta::Translate(d) => {
                    // A world offset in the parent's space.
                    let local = match t.parent {
                        Some(p) => {
                            let v = p.rotation.inverse() * d;
                            let s = p.scale;
                            Vec3::new(v.x / s.x, v.y / s.y, v.z / s.z)
                        }
                        None => d,
                    };
                    ("translation", vec3_value(t.start.translation + local))
                }
                GizmoDelta::Rotate(q) => {
                    let q = match t.parent {
                        Some(p) => p.rotation.inverse().mul_quat(q).mul_quat(p.rotation),
                        None => q,
                    };
                    let r: Quat = q.mul_quat(t.start.rotation).normalize_or(t.start.rotation);
                    ("rotation", quat_value(r))
                }
                _ => continue,
            };
            out.push(EditorRequest::SetField {
                entity: t.entity,
                component: TRANSFORM.into(),
                path: path.into(),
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
        if self.panels.show_grid {
            self.overlay.grid(10, 1.0);
        }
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
