# pragma.component-editor

**pragma.component-editor** is the editor library of the pragma ecosystem: the editor model
(selection, commands with undo and redo, play / pause / step), its panels (viewport, hierarchy,
inspector, log, stats) and tools (viewport camera, gizmos, picking), built on
[pragma.component-runtime](https://github.com/razedproduction/pragma.component-runtime) and
[pragma.component-ui](https://github.com/razedproduction/pragma.component-ui).

It is a **library, not the engine**. The editor program (`pragma-editor`) is assembled in
**pragma.engine**, which owns the integration of every component (DECISIONS #1).

## Scene identity

Editor targets use `SceneId` (DECISIONS #20). Assign ids to raw ECS spawns with
`pragma_runtime::scene::assign_scene_ids` before presenting them to the editor.
See the [integration notes](docs/architecture.md)
for the viewport and history contracts.

## Status

**0.0.1: the editor shell of stage E3 (M1) is in.** Selection, commands with undo / redo,
play / pause / step, the viewport contract, the viewport camera, translate and rotate gizmos,
picking, and the hierarchy, inspector, log, stats and toolbar panels in a docked layout, all
headless. The inspector is a property grid over the runtime's type registry, the panels use the
UI's tree, virtualized lists, menus, docking and viewport node (DECISIONS #13, #14).

**Editing and debugging (stage E4, M2) is in too:** scenes (File menu, unsaved-changes warning),
play mode that restores the world on stop, entity and component operations with undo,
reparenting by dragging in the hierarchy, and a replay timeline over the recorded frames
(DECISIONS #15–#19). See the [roadmap](docs/roadmap.md).

| Crate | Contents |
|---|---|
| `pragma_editor_core` | the model, commands over the type registry, the viewport contract, camera, gizmos, log buffer |
| `pragma_editor_panels` | the panels on `pragma_ui`'s tool widgets, the registry → `Inspect` adapter, the docks |
| `pragma_editor` | `Editor`, `EditorModule`, the `editor_demo` example |

```text
cargo run --release -p pragma_editor --example editor_demo -- target/editor-e4-media
```

runs a scripted session headless (select, gizmo move, inspector edit, rotate, undo, redo, pick,
focus, play, stop and restore, timeline, reparent, duplicate, add a component, save and open) and writes screenshots and video frames; CI uploads them as `editor-e4-media`.

## Place in the stack

```
pragma.engine                 pragma-editor: the app, integration modules, the viewport contract
pragma_editor                 <- this repository: model, commands, panels, tools
pragma_ui (immediate facade)  widgets, tree, property grid, docking
pragma_runtime                App, modules, transforms, scenes, the type registry
pragma_ecs, pragma_core
```

## Design

- [Architecture](docs/architecture.md): the frame, commands, the viewport contract
- [Roadmap](docs/roadmap.md)
- [Decision log](DECISIONS.md)

## License

[MIT](LICENSE) © 2026 razed

## Import and creation

**File → Import…** (Ctrl+I) accepts a path. Read the `Import(PathBuf)` event from
the editor world after sync, before event rotation. The host resolves the path, loads the
asset and queues the resulting scene in edit mode. Cancel or failed conversion requires
no rollback. The editor does no asset I/O.

```rust
use pragma_editor::prelude::*;
use pragma_editor::core::pragma_runtime::scene::SceneData;

fn install_template(editor: &mut pragma_editor::Editor, scene: SceneData) {
    editor.panels.register_template("Cube", scene);
}

fn finish_import(editor: &mut pragma_editor::Editor, scene: SceneData) {
    editor.request(EditorRequest::Instantiate { scene, parent: None });
}
```

**Create** lists host templates by name. Registering the same name replaces its data.
The demo registers a Marker. Both menu creation and import completion insert a nonempty
scene in one step. All inserted entities become selected. Undo removes the hierarchy
and redo restores its scene ids. Pass a parent SceneId to append roots under that entity.
