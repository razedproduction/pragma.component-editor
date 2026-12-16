//! The editor's error type.

use pragma_ecs::Entity;

/// What can go wrong in the editor model.
///
/// ```
/// use pragma_editor_core::EditorError;
///
/// let e = EditorError::Reflect("unknown type `physics.Body`".into());
/// assert!(e.to_string().contains("physics.Body"));
/// ```
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum EditorError {
    /// The entity is not in the world (despawned since it was selected or recorded).
    #[error("entity {0:?} is not in the world")]
    MissingEntity(Entity),
    /// No live entity for this scene id.
    #[error("missing scene id {0:?}")]
    MissingSceneId(crate::SceneId),
    /// The type registry refused: an unknown component or path, a missing component, a
    /// read-only field, a value out of range or of the wrong type.
    #[error("reflect: {0}")]
    Reflect(String),
    /// The value is not acceptable for the field (NaN, a zero scale, an empty name).
    #[error("field `{field}`: {reason}")]
    InvalidValue {
        /// The field.
        field: String,
        /// Why.
        reason: &'static str,
    },
    /// Undo with an empty history, or redo with nothing undone.
    #[error("nothing to {0}")]
    NothingTo(&'static str),
    /// A command group was ended or nested wrongly.
    #[error("command group: {0}")]
    Group(&'static str),
    /// A scene file could not be saved or loaded, or a snapshot could not be taken or restored.
    #[error("scene: {0}")]
    Scene(String),
    /// The action is not allowed in the current mode (editing while the simulation runs).
    #[error("{0}")]
    Mode(&'static str),
    /// The viewport host failed.
    #[error("viewport: {0}")]
    Viewport(String),
    /// The ECS reported an error.
    #[error("ecs: {0}")]
    Ecs(String),
}

impl From<pragma_ecs::EcsError> for EditorError {
    fn from(e: pragma_ecs::EcsError) -> Self {
        Self::Ecs(e.to_string())
    }
}
