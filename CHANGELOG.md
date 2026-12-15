# Changelog

The format is [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), versioning is [SemVer](https://semver.org/).

## [Unreleased]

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
