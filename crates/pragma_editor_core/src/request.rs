//! What panels and tools ask of the editor. Requests are queued during the UI frame and applied
//! at the editor's sync point, never by a panel touching the world (DECISIONS.md #4).

use pragma_ecs::Entity;

use pragma_runtime::reflect::Value;

use crate::{GizmoMode, GizmoSpace, SelectMode, Snap};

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
        entity: Entity,
        /// Replace, add or toggle.
        mode: SelectMode,
    },
    /// Clear the selection.
    ClearSelection,
    /// Set a field (a [`SetField`](crate::SetField) command).
    SetField {
        /// The entity.
        entity: Entity,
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
        }
    }
}
