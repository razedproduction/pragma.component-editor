# Changelog

The format is [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), versioning is [SemVer](https://semver.org/).

## [Unreleased]

### Added

- Design: compartments of physics in the viewport (DECISIONS #30).
- Design: characters from GLB and VRM files, with a window for the skeleton (DECISIONS #31).
- Design: one material editor for look and physics with a live test stand (DECISIONS #29).
- File → Import… (Ctrl+I) emits a host event. Create accepts named scene templates.
  Instantiate inserts a hierarchy with fresh ids in one undo step.
- Breaking dialog migration: replace `Dialog::Path { open, text }` with
  `Dialog::Path { mode, text }` using `PathMode::Open`, `SaveAs` or `Import`.

### Changed

- Pin `pragma_ui` to the merge of ui PR #11 (`a8fb421`), whose renderer bridge uses the Vulkan-only
  renderer and `pragma_rhi` 2.0.0. The API of the editor does not change (DECISIONS #24). The lock
  file takes `pragma_ecs` 1.1.1, which is faster on worlds with many tables.
- Pin runtime and its reflection crate to runtime PR #8 (`1b720d1`).

- Breaking change for E4. Selection, requests, commands, tree rows, picks and overlay selection
  use `SceneId`. Use `pragma_editor_core::resolve` at ECS boundaries. Removed the command and
  selection remapping APIs. Delete undo restores the selection and reflected references across
  the subtree boundary. Redo preserves created and duplicated ids (DECISIONS #20).


### Added

- Editing and debugging, stage E4 of the engine (roadmap M2, DECISIONS #15–#19):
  - Scenes: File > New / Open / Save / Save As through the runtime's scene text encoding, a path
    strip of UI widgets, the unsaved-changes marker and warning (`SceneDocument`, `new_scene`,
    `open_scene`, `save_scene`, `CommandStack::mark_clean` / `is_clean`, `Editor::is_dirty`).
  - Play mode with restore: a runtime snapshot before Play, restore on Stop; selection and history
    retain scene ids across respawns; the history is frozen while the simulation
    runs (`PlaySession`, `Editor::record_input`).
  - Entity operations as commands: `CreateEntity`, `DeleteEntities`, `DuplicateEntities`,
    `Reparent` (keeps the world transform), `AddComponent`, `RemoveComponent`, rename;
    hierarchy context menu, Edit menu, Delete and Ctrl+D; reparent by dragging
    a hierarchy row; the inspector's name field and Add / Remove component menus from the registry
    (`addable_components`, `removable_components`, `default_value`).
  - The replay timeline panel over the recorded `FrameInput`s (`Replay`,
    `Editor::next_replay_input`, `EditorRequest::Timeline*`, `PlayControl::hold_clock`).
  - `EditorRequest` variants for all of the above; `EditorError::Scene` and `Mode`.
  - Tests: undo / redo of every entity operation, play and restore with stable history and
    selection, the file menu and its warning, the drag in the hierarchy, components, the
    timeline's scrubbing; `editor_demo` scripts all of it with checks and screenshots.

### Changed

- `pragma_runtime` pinned to the merge of runtime M4 (`077aec1`, 0.4.0) with its `scene` feature.
- The inspector's layout (DECISIONS #19): wider name column, narrower sliders, tooltips for long
  labels, a wider dock. The editor's `Name` field is edited in the inspector header.
- CI: the media artifact is `editor-e4-media`.

### Changed

- Dependencies: `pragma_ui` pinned to the head of ui PR #7 (`52ec0f6`), which pins renderer `main`
  after its PR #6 (`0c6a5d8`, cheaper and bounded debug lines); no API change.
- Dependencies: `pragma_ui` pinned to the merge of ui PR #6 (`fd6eca4`), which pins renderer R3
  (`5497e5e`).

### Changed

- Reflection through the runtime's type registry (DECISIONS #13): `SetField` writes runtime
  `Value`s by component name and field path with `TypeRegistry::write_field`; `read_field`,
  `write_field`, `vec3_value` / `quat_value` and friends; `EditorRequest::SetField` takes a `path`
  and a `Value`; `EditorError::Reflect`. Removed: `ComponentAccess`, `Inspectors`, `FieldValue`,
  `FieldInfo`, `FieldKind`, the built-in accessors and the editor's `Name` (the runtime's is used).
- The panels on UI slice U5 (DECISIONS #14): the hierarchy as a tree view, the inspector as a
  property grid over the registry (`inspect_entity`, `InspectorModel::write_for`, refused writes
  shown on their rows), the log as a virtualized list that follows the end, docks with splits and
  tabs, a menu bar (Edit, View, Play, Gizmo), the scene view as a viewport node on
  `Editor::VIEWPORT_TEXTURE` whose events drive the tools. Removed: `DockLayout` of this crate
  (the UI's is used), `Editor::set_window`, `Editor::set_viewport_image`.
- Dependencies: `pragma_runtime` 0.3.0 (the merge of runtime PR #6, `44ad247`), `pragma_ui` with U5
  (the merge of ui PR #5, `d565486`).
- `editor_demo`: the game's components derive `Reflect` and register with the registry; the
  inspector edits them (ranges, units, a color); the scene view is an external texture.

### Added

- Workspace and CI (M0): edition 2024, toolchain 1.99.0, MSRV 1.88, strict lints, `cargo deny`,
  `layers.toml` with `tools/audit_workspace.py`; CI on Windows and Linux, MSRV, deny, audit, and the
  `editor-e3-media` artifact. Git dependencies pinned by `rev`: `pragma_runtime` 0.2.0,
  `pragma_math` 0.3.0, `pragma_ui` U1–U4 (DECISIONS #7).
- The editor shell, stage E3 of the engine (roadmap M1, DECISIONS #7–#12):
  - `pragma_editor_core`: `Selection` (replace, add, toggle; change events, generation);
    `EditorCommand`, `SetField`, `CommandGroup` and the bounded `CommandStack` (undo, redo, groups
    that merge a drag into one step, cancel); `ComponentAccess` and `Inspectors` with the
    `Transform` and `Name` accessors (the seam for the runtime's type registry); `PlayControl`
    (play, pause, stop, step, time scale as `ControlEvent`s); the viewport contract
    `ViewportHost` with `CameraView`, `Overlay`, `PickTicket` / `PickPoll`, `ViewportError`;
    `EditorCamera` (orbit, look, fly, pan, dolly, smooth focus); `Gizmo` (translate and rotate,
    hit tests on `Ray` / `Aabb` / `Plane`, snapping, overlay lines); `LogBuffer` and the
    `tracing-subscriber` `LogLayer`; `StatsHistory`; `EditorRequest`.
  - `pragma_editor_panels`: hierarchy, inspector (drags and typing as one undo step), log with
    level filters, stats with a frame-time graph, toolbar, viewport; the default docked layout
    and a compact widget theme.
  - `pragma_editor`: `Editor` (input routing with shortcuts, the viewport tools, asynchronous
    picking, the sync point, the overlay), `EditorModule` (`editor/stats` in `First`,
    `editor/apply` in `PostUpdate`), the prelude.
  - Tests: unit tests of every model part; headless sessions driving the panels and the viewport
    with scripted input (hierarchy selection with modifiers, gizmo move and rotate, Escape,
    inspector drag, Ctrl+Z / Ctrl+Y, picking, play controls, the log, focus and wheel), undo / redo
    checked on a hash of the world.
  - The example `editor_demo`: a runtime `App` with transforms, a small game and the editor; the
    panels drawn by a software rasterizer, the viewport by a software implementation of the
    contract; a scripted session with its own checks, screenshots and video frames.
- `docs/architecture.md`: the crates, the frame, commands, the viewport contract and its mapping
  onto renderer R3, gizmos and camera.
