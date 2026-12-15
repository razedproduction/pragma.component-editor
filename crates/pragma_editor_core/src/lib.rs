//! The pragma editor's model, headless: everything the editor knows and does that is not drawing.
//!
//! - [`Selection`]: one or many entities, the primary one last, change notifications.
//! - [`CommandStack`] of [`EditorCommand`]s: apply, revert, merge; groups for drags; bounded
//!   undo / redo (DECISIONS.md #4). [`SetField`] edits a field through [`Inspectors`], the
//!   field access the inspector shares (DECISIONS.md #5, #8).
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
//! use pragma_runtime::prelude::Transform;
//!
//! let mut world = World::new();
//! let crate_box = world.spawn_bundle((Name::new("Crate"), Transform::IDENTITY))?;
//! let inspectors = Inspectors::with_builtins();
//! let mut selection = Selection::new();
//! let mut history = CommandStack::default();
//!
//! selection.select(crate_box, SelectMode::Replace);
//! let mut cx = CommandCx::new(&mut world, &inspectors);
//! let moved = FieldValue::Vec3(Vec3::new(2.0, 0.0, 0.0));
//! history.execute(Box::new(SetField::new(crate_box, "transform", "translation", moved)), &mut cx)?;
//! history.undo(&mut cx)?;
//! assert_eq!(world.get::<Transform>(crate_box), Some(&Transform::IDENTITY));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![forbid(unsafe_code)]

mod access;
mod camera;
mod command;
mod error;
mod gizmo;
mod log;
mod play;
mod request;
mod selection;
mod stats;
mod viewport;

pub use access::{
    ComponentAccess, FieldInfo, FieldKind, FieldValue, Inspectors, NAME_FIELDS, Name, NameAccess,
    TRANSFORM_FIELDS, TransformAccess, euler_degrees, from_euler_degrees,
};
pub use camera::{EditorCamera, FlyInput};
pub use command::{CommandCx, CommandGroup, CommandStack, EditorCommand, SetField};
pub use error::EditorError;
pub use gizmo::{Gizmo, GizmoAxis, GizmoDelta, GizmoFrame, GizmoMode, GizmoSpace, Snap};
pub use log::{LogBuffer, LogFilter, LogLayer, LogLevel, LogRecord};
pub use play::{PlayControl, PlayState};
pub use request::EditorRequest;
pub use selection::{SelectMode, Selection, SelectionChange};
pub use stats::{FrameStats, StatsHistory};
pub use viewport::{
    CameraView, Overlay, OverlayColor, OverlayLine, PickPoll, PickTicket, ViewportError,
    ViewportHost, ViewportId, ViewportSize, ViewportTexture,
};

/// Re-exported so users name the same versions.
pub use pragma_ecs;
pub use pragma_math;
pub use pragma_runtime;
