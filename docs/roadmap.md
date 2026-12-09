# pragma.component-editor roadmap

The first milestone is the editor slice of stage E3 in the engine's editor-first plan
(pragma.engine `docs/roadmap.md`). It needs runtime M1, transforms (runtime M3), the type
registry with field access (runtime M4, engine DECISIONS #7), the UI immediate facade and tool
widgets (UI slices U4–U5) and math M1–M2.

Legend: ✅ done · 🚧 in progress · 📋 planned

| Milestone | Version | Essence | Status |
|---|---|---|---|
| M0 | 0.0.1 | Foundation and design | 🚧 |
| M1 | 0.1.0 | The editor shell: model, commands and undo, panels, viewport contract, gizmos | 📋 |
| M2 | 0.2.0 | Editing and debugging: entities and components, reparenting, scenes, play mode, timeline | 📋 |

## M0 — Foundation and design

- [x] README, DECISIONS #1–#6, roadmap
- [ ] Workspace and CI with the siblings' rules (edition 2024, pinned toolchain, strict lints,
      `cargo deny`, `layers.toml`, audit script); crates `pragma_editor_core` (model, commands),
      `pragma_editor_panels`, `pragma_editor` (facade, the editor `Module`)
- [ ] Architecture document: the model, the command flow, the viewport contract, panel layout

## M1 — Editor shell (0.1.0)

- [ ] Selection (single and multiple), with events for panels
- [ ] Command stack: apply, revert, merge for continuous drags, bounded history; undo / redo
- [ ] Play / pause / single step / time scale over the runtime's clocks
- [ ] Viewport contract (DECISIONS #3) and the viewport panel: camera (orbit, fly, focus on
      selection), the grid, selection outline through `DebugDraw`
- [ ] Picking through the contract; translate and rotate gizmos with ray hit tests on
      `pragma_math` types, snapping
- [ ] Hierarchy panel: the tree from `Parent` / `Children`, selection sync
- [ ] Inspector panel: the property grid over the type registry, edits as commands
- [ ] Log panel: `tracing` events in a virtualized list with level filters
- [ ] Stats panel: frame and phase times from `RuntimeReport`, entity counts
- [ ] Docked layout of the panels
- [ ] Tests: undo / redo round trips restore the world hash; panel scripts with `UiTester`

**Done when:** in `pragma-editor` (pragma.engine) an entity can be selected in the viewport or
the hierarchy, moved with the gizmo, edited in the inspector, and every change undone.

## M2 — Editing and debugging (0.2.0)

- [ ] Create, delete, duplicate entities; add and remove components from the registry
- [ ] Reparent by drag and drop in the hierarchy
- [ ] Scene save and load (runtime scenes, text encoding)
- [ ] Play mode: snapshot on play, restore on stop
- [ ] Timeline: scrub through recorded `FrameInput` (runtime record and replay)
