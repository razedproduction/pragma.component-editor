//! The pragma editor's model, headless: everything the editor knows and does that is not drawing.
//!
//! - [`Selection`]: one or many entities, the primary one last, change notifications.
//! - [`CommandStack`] of [`EditorCommand`]s: apply, revert, merge; groups for drags; bounded
//!   undo / redo (DECISIONS.md #4). [`SetField`] edits a field through the runtime's
//!   `TypeRegistry` ([`read_field`], [`write_field`]), the reflection the inspector and scenes
//!   share (DECISIONS.md #5, #13).
//! - [`PlayControl`]: play, pause, step and time scale as the runtime's `ControlEvent`s.
//! - The viewport contract [`ViewportHost`] the engine implements, and [`CameraView`]
//!   (DECISIONS.md #3, #9).
//! - Tools: the viewport camera [`EditorCamera`] (orbit, fly, pan, dolly, focus) and the
//!   [`Gizmo`] (translate, rotate, snapping) with ray hit tests on `pragma_math` types.
//! - [`LogBuffer`]: a `tracing-subscriber` layer into a ring buffer for the log panel
//!   (DECISIONS.md #10); [`StatsHistory`] for the stats panel.
//!
//! ```
//! use pragma_editor_core::*;
//! use pragma_ecs::World;
//! use pragma_math::Vec3;
//! use pragma_runtime::prelude::{Name, Transform, TypeRegistry};
//!
//! let mut world = World::new();
//! TypeRegistry::update(&mut world, |r| r.register_component::<Transform>())?;
//! let crate_box = world.spawn_bundle((Name::new("Crate"), Transform::IDENTITY))?;
//! pragma_editor_core::pragma_runtime::scene::assign_scene_ids(&mut world)?;
//! let id = *world.get::<pragma_editor_core::SceneId>(crate_box).ok_or("missing id")?;
//! let mut selection = Selection::new();
//! let mut history = CommandStack::default();
//!
//! selection.select(id, SelectMode::Replace);
//! let mut cx = CommandCx::new(&mut world);
//! let moved = vec3_value(Vec3::new(2.0, 0.0, 0.0));
//! history.execute(Box::new(SetField::new(id, TRANSFORM, "translation", moved)), &mut cx)?;
//! history.undo(&mut cx)?;
//! assert_eq!(world.get::<Transform>(crate_box), Some(&Transform::IDENTITY));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![forbid(unsafe_code)]

mod camera;
mod command;
mod entity_ops;
mod error;
mod gizmo;
mod log;
mod play;
mod reflect;
mod request;
mod scene_file;
mod selection;
mod session;
mod stats;
mod viewport;

pub use camera::{EditorCamera, FlyInput};
pub use command::{CommandCx, CommandGroup, CommandStack, EditorCommand, SetField};
pub use entity_ops::{
    AddComponent, CreateEntity, DeleteEntities, DuplicateEntities, Instantiate, RemoveComponent,
    Reparent, addable_components, default_value, removable_components,
};
pub use error::EditorError;
pub use gizmo::{Gizmo, GizmoAxis, GizmoDelta, GizmoFrame, GizmoMode, GizmoSpace, Snap};
pub use log::{LogBuffer, LogFilter, LogLayer, LogLevel, LogRecord};
pub use play::{PlayControl, PlayState};
pub use reflect::{
    NAME, TRANSFORM, describe, euler_degrees, from_euler_degrees, quat_value, read_field,
    value_quat, value_vec3, vec3_value, write_field,
};
pub use request::{EditorRequest, Import};
pub use scene_file::{SceneDocument, new_scene, open_scene, save_scene};
pub use selection::{SelectMode, Selection, SelectionChange};
pub use session::{PlaySession, Replay};
pub use stats::{FrameStats, StatsHistory};
pub use viewport::{
    CameraView, Overlay, OverlayColor, OverlayLine, PickPoll, PickTicket, ViewportError,
    ViewportHost, ViewportId, ViewportSize, ViewportTexture,
};

/// Re-exported so users name the same versions.
pub use pragma_ecs;
pub use pragma_math;
pub use pragma_runtime;

/// Persistent identity within the current scene.
pub use pragma_runtime::scene::SceneId;

/// Looks up the current ECS handle.
///
/// # Errors
/// Returns an error if the scene no longer contains this id.
pub fn resolve(world: &pragma_ecs::World, id: SceneId) -> Result<pragma_ecs::Entity, EditorError> {
    pragma_runtime::scene::resolve_scene_id(world, id).ok_or(EditorError::MissingSceneId(id))
}
