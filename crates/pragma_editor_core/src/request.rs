//! What panels and tools ask of the editor. Requests are queued during the UI frame and applied
//! at the editor's sync point, never by a panel touching the world (DECISIONS.md #4).

use std::path::PathBuf;

use pragma_runtime::scene::SceneId;

use pragma_runtime::reflect::Value;

use crate::{GizmoMode, GizmoSpace, SelectMode, Snap};

/// World event emitted at sync. The host owns file access and conversion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import(pub PathBuf);

/// A request to the editor.
///
/// ```
/// use pragma_editor_core::EditorRequest;
/// let r = EditorRequest::Undo;
/// assert_eq!(r.name(), "undo");
/// ```
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum EditorRequest {
    /// Select an entity.
    Select {
        /// The entity.
        entity: SceneId,
        /// Replace, add or toggle.
        mode: SelectMode,
    },
    /// Clear the selection.
    ClearSelection,
    /// Set a field (a [`SetField`](crate::SetField) command).
    SetField {
        /// The entity.
        entity: SceneId,
        /// The component's stable name (`"pragma.Transform"`).
        component: String,
        /// The field path (`"translation"`, `"a.b[2].c"`; `""` for the whole component).
        path: String,
        /// The value.
        value: Value,
    },
    /// Open a command group: the following edits undo as one step (a drag begins).
    BeginEdit(String),
    /// Close the command group (the drag ends).
    EndEdit,
    /// Revert and drop the open group (Escape during a drag).
    CancelEdit,
    /// Undo the last step.
    Undo,
    /// Redo the last undone step.
    Redo,
    /// Run the simulation.
    Play,
    /// Pause it.
    Pause,
    /// Back to editing.
    Stop,
    /// Run fixed steps while paused.
    Step(u32),
    /// Frame the selection in the viewport.
    FocusSelection,
    /// Translate or rotate.
    SetGizmoMode(GizmoMode),
    /// World or local axes.
    SetGizmoSpace(GizmoSpace),
    /// Snapping steps.
    SetSnap(Snap),
    /// A new, empty scene. Refused with unsaved changes unless `discard`.
    NewScene {
        /// Throw the unsaved changes away.
        discard: bool,
    },
    /// Replace the scene with the file's. Refused with unsaved changes unless `discard`.
    OpenScene {
        /// The scene file.
        path: PathBuf,
        /// Throw the unsaved changes away.
        discard: bool,
    },
    /// Save to the open file.
    SaveScene,
    /// Save to a file, which becomes the open one.
    SaveSceneAs(PathBuf),
    /// Forward an asset path to the host.
    Import(PathBuf),
    /// Insert a host-generated scene as one history step.
    Instantiate {
        /// Scene with local ids.
        scene: pragma_runtime::scene::SceneData,
        /// Attachment point for every root.
        parent: Option<SceneId>,
    },
    /// Create an empty entity, optionally under a parent; it becomes the selection.
    CreateEntity {
        /// The parent, or a root.
        parent: Option<SceneId>,
    },
    /// Delete the selected entities with their descendants.
    DeleteSelection,
    /// Duplicate the selected entities with their descendants; the copies become the selection.
    DuplicateSelection,
    /// Rename an entity.
    RenameEntity {
        /// The entity.
        entity: SceneId,
        /// The new name.
        name: String,
    },
    /// Move an entity under another one, or to the top level.
    Reparent {
        /// The entity.
        entity: SceneId,
        /// The new parent, or `None` for a root.
        parent: Option<SceneId>,
    },
    /// Add a component (by stable name) with its default value.
    AddComponent {
        /// The entity.
        entity: SceneId,
        /// The component's stable name.
        component: String,
    },
    /// Remove a component (by stable name).
    RemoveComponent {
        /// The entity.
        entity: SceneId,
        /// The component's stable name.
        component: String,
    },
    /// Go to a recorded frame of the last play session (the runner replays the frames).
    TimelineSeek(usize),
    /// Replay `n` more recorded frames.
    TimelineStep(usize),
    /// Stop the replay where it is.
    TimelinePause,
    /// Go back to the start of the recording.
    TimelineRewind,
    /// Leave the timeline: the world goes back to the start and the recording is dropped.
    TimelineClose,
}

impl EditorRequest {
    /// A short name for the log.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Select { .. } => "select",
            Self::ClearSelection => "clear selection",
            Self::SetField { .. } => "set field",
            Self::BeginEdit(_) => "begin edit",
            Self::EndEdit => "end edit",
            Self::CancelEdit => "cancel edit",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::Play => "play",
            Self::Pause => "pause",
            Self::Stop => "stop",
            Self::Step(_) => "step",
            Self::FocusSelection => "focus selection",
            Self::SetGizmoMode(_) => "gizmo mode",
            Self::SetGizmoSpace(_) => "gizmo space",
            Self::SetSnap(_) => "snap",
            Self::NewScene { .. } => "new scene",
            Self::OpenScene { .. } => "open scene",
            Self::SaveScene => "save scene",
            Self::SaveSceneAs(_) => "save scene as",
            Self::Import(_) => "import",
            Self::Instantiate { .. } => "instantiate",
            Self::CreateEntity { .. } => "create entity",
            Self::DeleteSelection => "delete",
            Self::DuplicateSelection => "duplicate",
            Self::RenameEntity { .. } => "rename",
            Self::Reparent { .. } => "reparent",
            Self::AddComponent { .. } => "add component",
            Self::RemoveComponent { .. } => "remove component",
            Self::TimelineSeek(_) => "timeline seek",
            Self::TimelineStep(_) => "timeline step",
            Self::TimelinePause => "timeline pause",
            Self::TimelineRewind => "timeline rewind",
            Self::TimelineClose => "timeline close",
        }
    }
}
