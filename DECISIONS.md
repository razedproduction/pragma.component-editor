# pragma.component-editor decisions

ADR log. A decision changes only through a new entry with a reason (the old one is not deleted,
it is marked "superseded by #N"). Until M1 starts, amendments from reviews are folded into the
decisions they change.

| # | Decision | Choice | Why | Date |
|---|---------|-------|--------|------|
| 1 | Component boundaries | An editor **library**: the editor model (selection, the command stack with undo / redo, play / pause / step, play-mode snapshots), panels (viewport, hierarchy, inspector, log, stats, later the timeline), tools (viewport camera, gizmos, picking requests), the editor as a runtime `Module`. **No** windowing, no renderer, physics or asset integration, no engine assembly: those are pragma.engine (engine DECISIONS #1, #2). Components never depend on the editor | The engine is a separate repository; an editor that pulls in every component would be the engine under another name and could not be tested headless | 2026-12-09 |
| 2 | Dependencies | `pragma_runtime` (App, modules, transforms, scenes, the type registry), `pragma_ecs`, `pragma_math`, `pragma_ui` through its immediate facade (engine DECISIONS #4). The renderer is reached only through the viewport contract (#3) | Keeps the editor's tree small and headless-testable; the UI is the only drawing path | 2026-12-09 |
| 3 | The viewport contract | A narrow trait implemented by the engine: the viewport's texture for a UI viewport node, camera parameters, an asynchronous `pick(x, y)` returning an entity, and access to `DebugDraw` for gizmos and selection outlines | The editor needs a picture and picking, not a renderer; the engine owns the renderer integration | 2026-12-09 |
| 4 | Commands and undo | Every change made by the editor goes through an editor command (apply, revert, merge for drags) recorded on a bounded stack; commands are applied as `pragma_ecs` commands at a sync point, never by mutating the world in a panel | Undo and redo for every edit by construction, and panels that stay free of world-mutation order problems | 2026-12-09 |
| 5 | Inspection through the registry | The inspector reads and writes components through the runtime's `TypeRegistry` with field access (engine DECISIONS #7); there is no editor-only reflection | One mechanism for scenes, the inspector and the UI property grid | 2026-12-09 |
| 6 | Headless tests | The editor model and the panels are tested with `pragma_runtime_test` and `pragma_ui_test` (`UiTester`): scripted input, tree queries by key path, undo / redo round trips, no GPU | The same headless discipline as the runtime and the UI; the window is checked by hand in pragma.engine | 2026-12-09 |
