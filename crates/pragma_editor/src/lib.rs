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
//! pragma_editor::core::pragma_runtime::scene::assign_scene_ids(&mut world)?;
//! let id = *world.get::<pragma_editor::core::SceneId>(crate_box).ok_or("missing id")?;
//! let mut editor = Editor::new();
//! editor.request(EditorRequest::Select { entity: id, mode: SelectMode::Replace });
//! editor.request(EditorRequest::SetField {
//!     entity: id,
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
        EditorRequest, Gizmo, GizmoAxis, GizmoDelta, GizmoMode, GizmoSpace, Import, Instantiate,
        LogBuffer, LogFilter, LogLevel, NAME, Overlay, OverlayColor, OverlayLine, PickPoll,
        PickTicket, PlayControl, PlayState, SceneId, SelectMode, Selection, SetField, Snap,
        TRANSFORM, ViewportError, ViewportHost, ViewportId, ViewportSize, ViewportTexture,
    };
    pub use pragma_editor_panels::{DockNodes, PanelState};
}

use std::path::Path;

use pragma_editor_core::pragma_ecs::{Entity, World};
use pragma_editor_core::pragma_runtime::prelude::{
    ControlEvent, FrameInput, GlobalTransform, Parent, RuntimeReport, Transform,
};
use pragma_editor_core::pragma_runtime::reflect::TypeRegistry;
use pragma_editor_core::pragma_runtime::reflect::Value;
use pragma_editor_core::pragma_runtime::scene::RestoreReport;
use pragma_editor_core::{
    AddComponent, CommandCx, CommandStack, CreateEntity, DeleteEntities, DuplicateEntities,
    EditorCamera, EditorError, EditorRequest, FlyInput, FrameStats, Gizmo, GizmoDelta, GizmoFrame,
    GizmoMode, Import, Instantiate, LogBuffer, NAME, Overlay, PickPoll, PickTicket, PlayControl,
    PlaySession, PlayState, RemoveComponent, Reparent, Replay, SceneDocument, SelectMode,
    Selection, SetField, StatsHistory, TRANSFORM, ViewportError, ViewportHost, ViewportId,
    ViewportSize, ViewportTexture, describe, open_scene, quat_value, save_scene, vec3_value,
};
use pragma_editor_core::{SceneId, resolve};
use pragma_editor_panels::{
    DockNodes, DragHint, DropTarget, FileInfo, PanelCx, PanelState, TimelineInfo,
};
use pragma_math::{Aabb, Quat, Vec3};
use pragma_ui::core::geometry::Vec2;
use pragma_ui::core::input::{
    InputEvent, Key, KeyEvent, Modifiers, PointerButton, PointerEvent, PointerPhase, UserId,
};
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
    entity: SceneId,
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
    document: SceneDocument,
    session: Option<PlaySession>,
    replay: Option<Replay>,
    dnd: Option<Dnd>,
}

/// Frames kept by a play session's recording (10 minutes at 60 frames per second).
const RECORDING_FRAMES: usize = 36_000;

/// A drag in the hierarchy: the entity pressed, where, and the drop target under the pointer.
#[derive(Debug, Clone, Copy)]
struct Dnd {
    entity: SceneId,
    start: Vec2,
    active: bool,
    target: Option<DropTarget>,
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
            document: SceneDocument::default(),
            session: None,
            replay: None,
            dnd: None,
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
            let result = self.apply_one(world, r.clone());
            if result.is_ok()
                && !matches!(
                    r,
                    EditorRequest::Select { .. } | EditorRequest::ClearSelection
                )
            {
                self.panels.notice = None;
            }
            if let Err(e) = result {
                self.errors = self.errors.saturating_add(1);
                tracing::warn!(target: LOG_TARGET, request = r.name(), "{e}");
                self.panels.notice = Some(format!("{}: {e}", r.name()));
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
        // While the simulation runs the selection keeps entities the game despawned: the restore
        // on stop brings them back and the selection follows.
        if self.play.state() == PlayState::Editing {
            self.selection.retain_alive(world);
        }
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
                resolve(cx.world, entity)?;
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
                self.check_replay_idle()?;
                let in_group = self.history.in_group();
                let command = SetField::new(entity, component, path, value);
                let target = command.target();
                let shown = describe(command.new_value());
                if self.play.state() == PlayState::Editing {
                    self.history.execute(Box::new(command), &mut cx)?;
                } else {
                    // A live tweak while the simulation runs: it is not a step of the history
                    // and goes away with the restore on stop (DECISIONS.md #17).
                    let mut command = command;
                    pragma_editor_core::EditorCommand::apply(&mut command, &mut cx)?;
                }
                if in_group {
                    tracing::trace!(target: LOG_TARGET, "{target} = {shown}");
                } else {
                    tracing::info!(target: LOG_TARGET, "set {target} = {shown}");
                }
            }
            EditorRequest::BeginEdit(label) => {
                self.check_replay_idle()?;
                if self.play.state() == PlayState::Editing {
                    tracing::info!(target: LOG_TARGET, "begin {label}");
                    self.history.begin_group(label)?;
                }
            }
            EditorRequest::EndEdit => {
                if self.play.state() == PlayState::Editing && self.history.in_group() {
                    self.history.end_group()?;
                    if let Some(l) = self.history.undo_label() {
                        tracing::info!(
                            target: LOG_TARGET,
                            "end {l}: one undo step ({} in history)",
                            self.history.undo_len()
                        );
                    }
                }
            }
            EditorRequest::CancelEdit => {
                if self.play.state() == PlayState::Editing && self.history.in_group() {
                    self.history.cancel_group(&mut cx)?;
                    tracing::info!(target: LOG_TARGET, "edit cancelled");
                }
            }
            EditorRequest::Undo => {
                self.check_editing("undo")?;
                let label = self.history.undo_label();
                let deleted = self
                    .history
                    .last_step()
                    .and_then(|step| step.as_any().downcast_ref::<DeleteEntities>())
                    .map(|cmd| cmd.selection().to_vec());
                self.history.undo(&mut cx)?;
                if let Some(ids) = deleted {
                    self.selection.set(&ids);
                }
                tracing::info!(target: LOG_TARGET, "undo: {}", label.unwrap_or_default());
            }
            EditorRequest::Redo => {
                self.check_editing("redo")?;
                let label = self.history.redo_label();
                self.history.redo(&mut cx)?;
                if let Some(cmd) = self
                    .history
                    .last_step()
                    .and_then(|c| c.as_any().downcast_ref::<Instantiate>())
                {
                    self.selection.set(&cmd.inserted());
                }
                tracing::info!(target: LOG_TARGET, "redo: {}", label.unwrap_or_default());
            }
            EditorRequest::Play => {
                self.begin_play(&mut cx)?;
                self.play.play();
                tracing::info!(target: LOG_TARGET, "play");
            }
            EditorRequest::Pause => {
                self.play.pause();
                tracing::info!(target: LOG_TARGET, "pause");
            }
            EditorRequest::Stop => {
                self.stop(&mut cx)?;
            }
            EditorRequest::Step(n) => {
                if self.play.state() == PlayState::Editing {
                    // A step from the editing state is a play session that starts paused.
                    self.begin_play(&mut cx)?;
                    self.play.play();
                    self.play.pause();
                }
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
            EditorRequest::NewScene { discard } => {
                self.check_editing("new scene")?;
                self.check_saved(discard)?;
                pragma_editor_core::new_scene(cx.world)?;
                self.reset_document(None);
                tracing::info!(target: LOG_TARGET, "new scene");
            }
            EditorRequest::OpenScene { path, discard } => {
                self.check_editing("open")?;
                self.check_saved(discard)?;
                let loaded = open_scene(cx.world, &path)?;
                for w in &loaded.warnings {
                    tracing::warn!(target: LOG_TARGET, "{}: {w}", path.display());
                }
                tracing::info!(
                    target: LOG_TARGET,
                    "opened {} ({} entities)",
                    path.display(),
                    loaded.entities.len()
                );
                self.reset_document(Some(path));
            }
            EditorRequest::SaveScene => {
                self.check_editing("save")?;
                let path = self
                    .document
                    .path()
                    .map(Path::to_path_buf)
                    .ok_or(EditorError::Mode("the scene has no file yet: use Save As"))?;
                self.save_to(cx.world, path)?;
            }
            EditorRequest::SaveSceneAs(path) => {
                self.check_editing("save")?;
                self.save_to(cx.world, path)?;
            }
            EditorRequest::Import(path) => {
                self.check_editing("import")?;
                cx.world.send_event(Import(path))?;
            }
            EditorRequest::Instantiate { scene, parent } => {
                self.check_editing("instantiate")?;
                self.history
                    .execute(Box::new(Instantiate::new(scene, parent)?), &mut cx)?;
                if let Some(cmd) = self
                    .history
                    .last_step()
                    .and_then(|c| c.as_any().downcast_ref::<Instantiate>())
                {
                    self.selection.set(&cmd.inserted());
                }
            }
            EditorRequest::CreateEntity { parent } => {
                self.check_editing("create")?;
                self.history
                    .execute(Box::new(CreateEntity::new("Entity", parent)), &mut cx)?;
                let created = self
                    .history
                    .last_step()
                    .and_then(|c| c.as_any().downcast_ref::<CreateEntity>())
                    .and_then(CreateEntity::entity);
                if let Some(e) = created {
                    self.selection.select(e, SelectMode::Replace);
                    let label = pragma_editor_panels::entity_label(cx.world, e);
                    tracing::info!(target: LOG_TARGET, "created {label}");
                }
            }
            EditorRequest::DeleteSelection => {
                self.check_editing("delete")?;
                let roots = self.selection.entities().to_vec();
                if roots.is_empty() {
                    return Ok(());
                }
                let command = DeleteEntities::new(cx.world, &roots)?;
                self.history.execute(Box::new(command), &mut cx)?;
                self.selection.clear();
                tracing::info!(
                    target: LOG_TARGET,
                    "deleted {} entities (and their descendants)",
                    roots.len()
                );
            }
            EditorRequest::DuplicateSelection => {
                self.check_editing("duplicate")?;
                let roots = self.selection.entities().to_vec();
                if roots.is_empty() {
                    return Ok(());
                }
                let command = DuplicateEntities::new(cx.world, &roots)?;
                self.history.execute(Box::new(command), &mut cx)?;
                let copies = self
                    .history
                    .last_step()
                    .and_then(|c| c.as_any().downcast_ref::<DuplicateEntities>())
                    .map(DuplicateEntities::copies)
                    .unwrap_or_default();
                self.selection.set(&copies);
                tracing::info!(target: LOG_TARGET, "duplicated {} entities", copies.len());
            }
            EditorRequest::RenameEntity { entity, name } => {
                self.check_editing("rename")?;
                let name = name.trim().to_owned();
                if name.is_empty() {
                    return Err(EditorError::InvalidValue {
                        field: NAME.to_owned(),
                        reason: "a name cannot be empty",
                    });
                }
                let command = SetField::new(entity, NAME, "", Value::String(name.clone()));
                self.history.execute(Box::new(command), &mut cx)?;
                tracing::info!(target: LOG_TARGET, "renamed to {name}");
            }
            EditorRequest::Reparent { entity, parent } => {
                self.check_editing("reparent")?;
                if cx
                    .world
                    .get::<Parent>(resolve(cx.world, entity)?)
                    .and_then(|p| cx.world.get::<SceneId>(p.get()).copied())
                    == parent
                {
                    return Ok(());
                }
                self.history
                    .execute(Box::new(Reparent::new(entity, parent, None)), &mut cx)?;
                let label = pragma_editor_panels::entity_label(cx.world, entity);
                tracing::info!(target: LOG_TARGET, "reparented {label}");
            }
            EditorRequest::AddComponent { entity, component } => {
                self.check_editing("add a component")?;
                let command = AddComponent::new(entity, component.clone(), None);
                self.history.execute(Box::new(command), &mut cx)?;
                tracing::info!(target: LOG_TARGET, "added {component}");
            }
            EditorRequest::RemoveComponent { entity, component } => {
                self.check_editing("remove a component")?;
                let command = RemoveComponent::new(entity, component.clone());
                self.history.execute(Box::new(command), &mut cx)?;
                tracing::info!(target: LOG_TARGET, "removed {component}");
            }
            EditorRequest::TimelineSeek(frame) => {
                let report = self.replay_mut()?.seek(frame, cx.world)?;
                self.after_restore(report);
            }
            EditorRequest::TimelineStep(n) => {
                let report = self.replay_mut()?.step(n, cx.world)?;
                self.after_restore(report);
            }
            EditorRequest::TimelinePause => self.replay_mut()?.pause(),
            EditorRequest::TimelineRewind => {
                let report = self.replay_mut()?.rewind(cx.world)?;
                self.after_restore(Some(report));
            }
            EditorRequest::TimelineClose => {
                if let Some(mut r) = self.replay.take()
                    && !r.at_start()
                {
                    let report = r.rewind(cx.world)?;
                    self.after_restore(Some(report));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn replay_mut(&mut self) -> Result<&mut Replay, EditorError> {
        if self.play.state() != PlayState::Editing {
            return Err(EditorError::Mode("stop the simulation first"));
        }
        self.replay
            .as_mut()
            .ok_or(EditorError::NothingTo("replay: there is no recording"))
    }

    /// Edits of the world need the editing state and a world at the start of any replay.
    fn check_editing(&self, what: &'static str) -> Result<(), EditorError> {
        if self.play.state() != PlayState::Editing {
            tracing::debug!(target: LOG_TARGET, "{what}: not while the simulation runs");
            return Err(EditorError::Mode(
                "not while the simulation runs (stop it first)",
            ));
        }
        self.check_replay_idle()
    }

    fn check_replay_idle(&self) -> Result<(), EditorError> {
        if self.replay.as_ref().is_some_and(|r| !r.at_start()) {
            return Err(EditorError::Mode(
                "the world is part way through a replay: rewind or close the timeline first",
            ));
        }
        Ok(())
    }

    fn check_saved(&self, discard: bool) -> Result<(), EditorError> {
        if !discard && self.is_dirty() {
            return Err(EditorError::Mode(
                "unsaved changes: save them or discard them",
            ));
        }
        Ok(())
    }

    fn reset_document(&mut self, path: Option<std::path::PathBuf>) {
        self.history.clear();
        self.history.mark_clean();
        self.selection.clear();
        self.picks.clear();
        self.dnd = None;
        self.drag.clear();
        self.replay = None;
        match path {
            Some(p) => self.document.set_path(p),
            None => self.document.clear_path(),
        }
    }

    fn save_to(&mut self, world: &mut World, path: std::path::PathBuf) -> Result<(), EditorError> {
        let warnings = save_scene(world, &path)?;
        for w in &warnings {
            tracing::warn!(target: LOG_TARGET, "{}: {w}", path.display());
        }
        tracing::info!(target: LOG_TARGET, "saved {}", path.display());
        self.document.set_path(path);
        self.history.mark_clean();
        Ok(())
    }

    fn after_restore(&mut self, report: Option<RestoreReport>) {
        if report.is_none() {
            return;
        }
        // The world went back to the start: the app's clock holds still until frames replay.
        if self.play.state() == PlayState::Editing {
            self.play.hold_clock();
        }
    }

    /// Takes the snapshot and starts recording when the simulation starts from editing.
    fn begin_play(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        if self.play.state() != PlayState::Editing {
            return Ok(());
        }
        // A replay part way through gives the world back first, then makes way.
        if let Some(mut r) = self.replay.take()
            && !r.at_start()
        {
            let report = r.rewind(cx.world)?;
            self.after_restore(Some(report));
        }
        if self.history.in_group() {
            self.history.end_group()?;
        }
        self.session = Some(PlaySession::begin(cx.world, RECORDING_FRAMES)?);
        Ok(())
    }

    /// Back to editing: the world goes back to the snapshot, and what the editor holds follows.
    fn stop(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        if self.play.state() == PlayState::Editing {
            return Ok(());
        }
        self.play.stop();
        if let Some(session) = self.session.take() {
            let frames = session.recorded();
            let (report, replay) = session.end(cx.world)?;
            tracing::info!(
                target: LOG_TARGET,
                "stop: restored {} entities ({} respawned with new ECS handles, {} made in play removed), {frames} frames recorded",
                report.restored,
                report.respawned.len(),
                report.despawned
            );
            self.after_restore(Some(report));
            self.replay = (!replay.is_empty()).then_some(replay);
        }
        Ok(())
    }

    /// Records the `FrameInput` the runner is about to give the app, while a play session runs
    /// (call it after the runner filled the input and added
    /// [`take_control_events`](Self::take_control_events), before `App::frame`).
    pub fn record_input(&mut self, input: &FrameInput) {
        if self.play.state() == PlayState::Editing {
            return;
        }
        if let Some(s) = &mut self.session
            && let Err(e) = s.record(input)
        {
            tracing::warn!(target: LOG_TARGET, "recording: {e}");
        }
    }

    /// While a replay is going somewhere, fills `input` with the next recorded frame: the runner
    /// gives it to the app instead of live input. `false` when there is nothing to replay.
    pub fn next_replay_input(&mut self, input: &mut FrameInput) -> bool {
        let Some(r) = self.replay.as_mut() else {
            return false;
        };
        let served = r.next_input(input);
        // A recording may end with the clock running: at the target the app holds still.
        if served && !r.is_running() {
            self.play.hold_clock();
        }
        served
    }

    /// The replay of the last play session, if one was recorded.
    #[must_use]
    pub fn replay(&self) -> Option<&Replay> {
        self.replay.as_ref()
    }

    /// The open scene.
    #[must_use]
    pub fn document(&self) -> &SceneDocument {
        &self.document
    }

    /// Whether the scene has unsaved changes.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        !self.history.is_clean()
    }

    /// Builds the editor's UI (menu bar, toolbar, docks) at the top level of a UI frame; the
    /// panels' requests apply at the next [`apply`](Self::apply), the scene view's input goes to
    /// the next [`handle_input`](Self::handle_input).
    pub fn ui(&mut self, im: &mut Im<'_>, world: &World) {
        let registry = TypeRegistry::from_world(world);
        let size = (self.viewport.size.width, self.viewport.size.height);
        let file = FileInfo {
            title: self.document.title(),
            path: self.document.path().map(Path::to_path_buf),
            dirty: self.is_dirty(),
        };
        let timeline = TimelineInfo {
            recording: self
                .session
                .as_ref()
                .filter(|_| self.play.state() != PlayState::Editing)
                .map(PlaySession::recorded),
            replay: self
                .replay
                .as_ref()
                .map(|r| (r.len(), r.cursor(), r.target())),
        };
        let drag = self.dnd.filter(|d| d.active).map(|d| DragHint {
            entity: d.entity,
            target: d.target,
        });
        let notice = self.panels.notice.clone();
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
            file: &file,
            timeline,
            drag,
            notice: notice.as_deref(),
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
        let t = world_transform(world, resolve(world, e).ok()?)?;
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
                InputEvent::Pointer(p) => {
                    self.viewport.modifiers = p.modifiers;
                    self.hierarchy_drag(p, ui, world);
                }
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

    /// Reparenting by dragging a hierarchy row onto another row (a child of it) or below the rows
    /// (the top level). The tree widget has no drag and drop, so this reads the pointer events and
    /// the rows' rectangles (DECISIONS.md #16).
    fn hierarchy_drag(&mut self, p: &PointerEvent, ui: &Ui, world: &World) {
        let Some((list, _)) = self.nodes.tree_list else {
            self.dnd = None;
            return;
        };
        let Some(rect) = ui.rect(list) else {
            self.dnd = None;
            return;
        };
        let rows = pragma_editor_panels::visible_rows(world, &self.panels.tree);
        let row_at = |at: Vec2| -> Option<SceneId> {
            if !rect.contains(at) {
                return None;
            }
            rows.iter().enumerate().find_map(|(i, r)| {
                self.nodes
                    .tree_row_rect(rect, i)
                    .contains(at)
                    .then_some(r.entity)
            })
        };
        match p.phase {
            PointerPhase::Pressed(PointerButton::Primary) => {
                self.dnd = row_at(p.position).map(|entity| Dnd {
                    entity,
                    start: p.position,
                    active: false,
                    target: None,
                });
            }
            PointerPhase::Moved => {
                let Some(mut d) = self.dnd else { return };
                if !d.active && (p.position.x - d.start.x).hypot(p.position.y - d.start.y) > 6.0 {
                    d.active = true;
                }
                if d.active {
                    d.target = if let Some(over) = row_at(p.position) {
                        // Not onto itself or its own descendants.
                        let mut up = Some(over);
                        let mut inside = false;
                        while let Some(e) = up {
                            if e == d.entity {
                                inside = true;
                                break;
                            }
                            up = resolve(world, e)
                                .ok()
                                .and_then(|h| world.get::<Parent>(h))
                                .and_then(|p| world.get::<SceneId>(p.get()).copied());
                        }
                        (!inside).then_some(DropTarget::Entity(over))
                    } else if rect.contains(p.position) {
                        Some(DropTarget::Root)
                    } else {
                        None
                    };
                }
                self.dnd = Some(d);
            }
            PointerPhase::Released(PointerButton::Primary) => {
                if let Some(d) = self.dnd.take()
                    && d.active
                    && let Some(target) = d.target
                {
                    self.request(EditorRequest::Reparent {
                        entity: d.entity,
                        parent: match target {
                            DropTarget::Entity(e) => Some(e),
                            DropTarget::Root => None,
                        },
                    });
                }
            }
            PointerPhase::Left | PointerPhase::Cancelled => self.dnd = None,
            _ => {}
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
                ('n', true, _) => {
                    let dirty = self.is_dirty();
                    let mut requests = std::mem::take(&mut self.requests);
                    self.panels.ask_new(dirty, &mut requests);
                    self.requests = requests;
                }
                ('i', true, false) => self.panels.ask_import(),
                ('o', true, _) => {
                    let path = self.document.path().map(Path::to_path_buf);
                    self.panels.ask_path(true, path.as_deref());
                }
                ('s', true, false) => {
                    let path = self.document.path().map(Path::to_path_buf);
                    let mut requests = std::mem::take(&mut self.requests);
                    self.panels.ask_save(path.as_deref(), &mut requests);
                    self.requests = requests;
                }
                ('s', true, true) => {
                    let path = self.document.path().map(Path::to_path_buf);
                    self.panels.ask_path(false, path.as_deref());
                }
                ('d', true, _) => self.request(EditorRequest::DuplicateSelection),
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
        if k.pressed && k.key == Key::Delete {
            self.request(EditorRequest::DeleteSelection);
            return;
        }
        if k.pressed && k.key == Key::Escape {
            if self.dnd.take().is_some_and(|d| d.active) {
                return;
            }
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
                let handle = resolve(world, entity).ok()?;
                let start = *world.get::<Transform>(handle)?;
                let parent = world
                    .get::<Parent>(handle)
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
        let Some(eb) = resolve(world, e).ok().and_then(|h| bounds(world, h)) else {
            continue;
        };
        b = Some(match b {
            None => eb,
            Some(a) => Aabb::from_min_max(a.min.min(eb.min), a.max.max(eb.max)),
        });
    }
    b
}
