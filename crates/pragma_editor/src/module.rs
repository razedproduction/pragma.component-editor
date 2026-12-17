//! The editor as a runtime `Module`: the editor lives in the world as a resource, and its
//! requests are applied in an exclusive step (the sync point of DECISIONS.md #4).

use pragma_editor_core::pragma_ecs::{Entity, Query, World};
use pragma_editor_core::pragma_runtime::prelude::{
    BuildCx, Module, Phase, RuntimeError, RuntimeReport, ThreadPool,
};

use crate::Editor;

/// The editor as a world resource (the engine's UI and input code borrow it between frames).
#[derive(Debug, Default)]
pub struct EditorResource(pub Editor);

/// The editor module (`"editor"`): inserts [`EditorResource`] and adds two exclusive steps:
///
/// - `editor/stats` in `First`: records the previous frame's `RuntimeReport` for the stats panel;
/// - `editor/apply` in `PostUpdate`: applies the queued requests to the world through the command
///   stack, after the game's systems and before transforms propagate and the frame is extracted.
///
/// The engine still drives the UI ([`Editor::ui`]), the viewport ([`Editor::render_viewport`])
/// and the runner's control events ([`Editor::take_control_events`]).
///
/// ```
/// use pragma_editor::{EditorModule, EditorResource};
/// use pragma_editor::core::{EditorRequest, SelectMode};
/// use pragma_editor::core::pragma_runtime::prelude::*;
///
/// let mut app = App::builder(AppConfig::default().with_workers(1))?
///     .module(EditorModule::default())?
///     .build()?;
/// let e = app.world_mut().spawn_bundle((Name::new("Crate"), Transform::IDENTITY))?;
/// pragma_editor::core::pragma_runtime::scene::assign_scene_ids(app.world_mut())?;
/// let e = *app.world().get::<pragma_editor::core::SceneId>(e).ok_or("missing id")?;
/// if let Some(r) = app.world_mut().resource_mut::<EditorResource>() {
///     r.0.request(EditorRequest::Select { entity: e, mode: SelectMode::Replace });
/// }
/// app.run(HeadlessRunner::frames(2))?;
/// let selected = app.world().resource::<EditorResource>().and_then(|r| r.0.selection.primary());
/// assert_eq!(selected, Some(e));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Default)]
pub struct EditorModule {
    editor: Option<Editor>,
}

impl EditorModule {
    /// The module with a configured editor (its inspectors, layout).
    #[must_use]
    pub fn new(editor: Editor) -> Self {
        Self {
            editor: Some(editor),
        }
    }
}

fn entity_count(world: &World) -> usize {
    Query::<Entity>::new()
        .ok()
        .and_then(|mut q| q.iter(world).ok().map(Iterator::count))
        .unwrap_or(0)
}

impl Module for EditorModule {
    fn name(&self) -> &'static str {
        "editor"
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) -> Result<(), RuntimeError> {
        let editor = self.editor.take().unwrap_or_default();
        cx.world().insert_resource(EditorResource(editor));
        cx.add_exclusive_step(
            Phase::First,
            "stats",
            |world: &mut World, _: &ThreadPool| {
                let entities = entity_count(world);
                let stats = world
                    .resource::<RuntimeReport>()
                    .map(|r| pragma_editor_core::FrameStats::from_report(&r, entities));
                if let (Some(stats), Some(r)) = (stats, world.resource_mut::<EditorResource>()) {
                    r.0.record_frame(stats);
                }
                Ok(())
            },
        )?;
        cx.add_exclusive_step(
            Phase::PostUpdate,
            "apply",
            |world: &mut World, _: &ThreadPool| {
                if let Some(mut r) = world.remove_resource::<EditorResource>() {
                    r.0.apply(world);
                    world.insert_resource(r);
                }
                Ok(())
            },
        )?;
        Ok(())
    }
}
