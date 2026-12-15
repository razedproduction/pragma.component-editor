//! The editor's error type.

use pragma_ecs::Entity;

/// What can go wrong in the editor model.
///
/// ```
/// use pragma_editor_core::EditorError;
///
/// let e = EditorError::UnknownComponent("physics.body".into());
/// assert!(e.to_string().contains("physics.body"));
/// ```
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum EditorError {
    /// The entity is not in the world (despawned since it was selected or recorded).
    #[error("entity {0:?} is not in the world")]
    MissingEntity(Entity),
    /// The entity has no such component.
    #[error("entity {entity:?} has no component `{component}`")]
    MissingComponent {
        /// The entity.
        entity: Entity,
        /// The component's stable name.
        component: String,
    },
    /// No accessor is registered under this component name.
    #[error("no accessor for component `{0}`")]
    UnknownComponent(String),
    /// The component has no such field.
    #[error("component `{component}` has no field `{field}`")]
    UnknownField {
        /// The component's stable name.
        component: String,
        /// The field.
        field: String,
    },
    /// The value's kind does not match the field's.
    #[error("field `{field}` takes {expected}, got {found}")]
    TypeMismatch {
        /// The field.
        field: String,
        /// The kind the field takes.
        expected: &'static str,
        /// The kind that was given.
        found: &'static str,
    },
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
