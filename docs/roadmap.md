# pragma.component-editor roadmap

The first milestone is the editor slice of stage E3 in the engine's editor-first plan
(pragma.engine `docs/roadmap.md`). It needs runtime M1, transforms (runtime M3), the type
registry with field access (runtime M4, engine DECISIONS #7), the UI immediate facade and tool
widgets (UI slices U4–U5) and math M1–M2.

Legend: ✅ done · 🚧 in progress · 📋 planned

| Milestone | Version | Essence | Status |
|---|---|---|---|
| M0 | 0.0.1 | Foundation and design | ✅ |
| M1 | 0.1.0 | The editor shell: model, commands and undo, panels, viewport contract, gizmos | ✅ |
| M2 | 0.2.0 | Editing and debugging: entities and components, reparenting, scenes, play mode, timeline | ✅ |
| M3 | next | Prefabs: make, place, edit, override, apply to all, unlink | 📋 |
| M4 | next | Assets and comfort: asset browser, material editor, light presets, inspector faults | 📋 |
| M5 | next | One graph editor for visual programming, animation, shaders, sound and AI, with hot reload | 📋 |
| M6 | next | Scene tools: keyframe timeline, material brush, photo mode | 📋 |
| M7 | next | An assistant: a language model of the developer's choice works in the editor with them | 📋 |

## M0 — Foundation and design

- [x] README, DECISIONS #1–#6, roadmap
- [x] Workspace and CI with the siblings' rules (edition 2024, pinned toolchain, strict lints,
      `cargo deny`, `layers.toml`, audit script); crates `pragma_editor_core` (model, commands),
      `pragma_editor_panels`, `pragma_editor` (facade, the editor `Module`)
- [x] Architecture document: the model, the command flow, the viewport contract, panel layout

## M1 — Editor shell (0.1.0)

- [x] Selection (single and multiple), with events for panels
- [x] Command stack: apply, revert, merge for continuous drags, bounded history; undo / redo
- [x] Play / pause / single step / time scale over the runtime's clocks (`ControlEvent`s)
- [x] Viewport contract (DECISIONS #3, #9) and the viewport panel: camera (orbit, fly, focus on
      selection), the grid, selection outline through the overlay (the engine's `DebugDraw`)
- [x] Picking through the contract; translate and rotate gizmos with ray hit tests on
      `pragma_math` types, snapping
- [x] Hierarchy panel: the tree from `Parent` / `Children`, selection sync
- [x] Inspector panel: the property grid over the type registry, edits as commands
- [x] Log panel: `tracing` events in a virtualized list with level filters
- [x] Stats panel: frame and phase times from `RuntimeReport`, entity counts
- [x] Docked layout of the panels
- [x] Tests: undo / redo round trips restore the world hash; panel scripts (direct `Ui` frames;
      `UiTester` later)

**Done when:** in `pragma-editor` (pragma.engine) an entity can be selected in the viewport or
the hierarchy, moved with the gizmo, edited in the inspector, and every change undone.

## M2 — Editing and debugging (0.2.0)

- [x] Create, delete, duplicate entities; add and remove components from the registry
- [x] Reparent by drag and drop in the hierarchy
- [x] Scene save and load (runtime scenes, text encoding)
- [x] Play mode: snapshot on play, restore on stop
- [x] Timeline: scrub through recorded `FrameInput` (runtime record and replay)

### E4 import preparation, step 0b — stable editor identity

- [x] Address selection, commands, requests, hierarchy and viewport results by scene id.
- [x] Preserve ids on delete undo and create / duplicate redo. Restore reflected links across
  deleted subtrees and keep selection and field history valid through play / stop.
- [x] Pin both runtime dependencies to a published step 0a revision and refresh the lockfile.

#### E4 pin review (2026-12-17)

Range `50d9828..HEAD` for this pin update. Pin runtime and its reflection crate to runtime PR #8 (`1b720d1`).
No public API change in this update. Windows locked workspace tests, strict Clippy, audit and deny passed.
Linux and hosted CI pending. Recheck the revisions after upstream merges.

#### Review record (2026-12-16)

[Implementation diff](https://github.com/razedproduction/pragma.component-editor/compare/7362686...044d1d9)
(local range `7362686..044d1d9` until publication). Decision #20 supersedes the remapping
contract. This breaks the editor API, including `PickPoll::Ready`, `Overlay::selected`,
hierarchy rows and command constructors. The engine adapter in step 0c must translate renderer
objects to scene ids, including id zero, and assign ids to ECS spawn batches. Low-level ECS
bounds and reflection adapters continue to take live handles.

Windows x64, runtime branch `codex/runtime-scene-ids` at `1b720d1` (implementation
`37783a7`) through an external Cargo patch. No dependency or lockfile change. The checked-in
runtime pin `077aec1` lacks the required API and cannot build this branch on its own.

- Passed formatting, workspace Clippy (all features and targets, warnings denied), rustdoc
  (warnings denied), 65 tests and 45 doctests on Rust 1.99 and MSRV 1.88 (including all
  targets on MSRV). Coverage includes duplicate sibling order, reparent redo, save / open,
  two-way references, field history, repeated deletion and conflict recovery with multi-selection.
- Workspace audit and cargo-deny passed on the pinned and patched graphs. The patched checks
  used a temporary source copy. No unsafe sites. The existing cfg(loom) generator exception
  and duplicate dependency warnings remain.
- Release `editor_demo` passed twice (860 frames each, 84 recorded frames, zero warnings or
  errors). The last run was at `c81fc76`, before the delete-only optimization. The demo
  despawns through game code. Session tests cover the optimized command, including nested
  list and option references and preservation of unrelated fields.
- Local release probe, median of 13 single-root delete and undo pairs, same patched runtime.
  Flat entities with Name and Transform, no link types. At 1,000 / 10,000 entities the base
  measured 1.15 / 14.65 ms and `044d1d9` measured 1.11 / 14.12 ms. An earlier unfiltered
  scan measured 37.47 ms at 10,000. These are exploratory timings, not a CI threshold.
- Linux, hosted CI and engine integration were not run. No golden baselines changed.
- Review question: is the scan of potentially reference-bearing components on delete acceptable
  for large scenes? A reverse reference index would belong in runtime. Restoration assumes
  the reflected field order and list structure follow the command stack. Unregistered and
  read-only component references are outside the scene capture contract.

### E4 import preparation, step 2 — host extension points

- [x] File → Import… and Ctrl+I queue a path event. Cancel emits nothing.
- [x] Create dispatches named templates. Empty entity creation remains available.
- [x] One-step insertion selects descendants and roots, appends roots under an optional
  parent and preserves ids through undo and redo.

#### Review record (2026-12-16)

- Review `2da622c..be39d52` on `codex/editor-scene-ids`. Decision #21.
  Public additions include Import, Instantiate, EditorRequest variants and
  PanelState::register_template. Dialog::Path now uses PathMode instead of a boolean.
- Windows x64, external Cargo patch for runtime `1b720d1`. The committed runtime
  `077aec1` lacks the scene identity API needed since step 0b. Update the pin and
  lockfile after runtime merges, then repeat CI without overrides.
- Format, strict all-target all-feature Clippy, rustdoc with warnings denied,
  workspace tests and Rust 1.88 all-target tests plus doctests passed (67 tests,
  45 doctests per toolchain). Sessions cover cancel, path forwarding, missing parent,
  menu selection, nested entities, multiple roots, repeated insertion and undo/redo.
- Audit and cargo-deny passed on pinned and patched graphs in temporary copies.
  Zero unsafe sites. Existing cfg(loom) generator exception and dependency warnings remain.
- Linux, hosted CI and engine asset conversion were not exercised. No golden changes.
  Open integration question for step 3: how should the host handle completion if the
  user switched documents while conversion was running?
- Release editor_demo passed twice, including the final Marker template build on 2026-12-17. Each run completed 860 frames with zero warnings or errors.

## M3 — Prefabs

Requested by the owner on 2026-12-25 (DECISIONS #25). Needs prefab links in pragma.component-runtime
(its M4b); nothing here works around their absence.

- [ ] Make a prefab from the selected object; the object becomes its first copy
- [ ] Place copies in the scene; prefabs can contain prefabs
- [ ] Copies are marked in the hierarchy, with the name of their prefab
- [ ] An edit in the scene changes only this copy. The inspector marks the copy's own values and
      shows where every other value comes from
- [ ] Reset one value or the whole copy to the prefab
- [ ] Apply one value or the whole copy to the prefab. The button says how many copies change:
      "Apply to all (50)"
- [ ] Open a prefab by itself, with a clear sign that all copies are being edited, and return to the scene
- [ ] Unlink a copy: it becomes ordinary objects
- [ ] Every operation is one undo step, also those that change all copies
- [ ] A missing prefab is shown on its copies with the name of the lost file and a way to pick another
- [ ] Sessions in `editor_demo` and tests for each operation, with undo and redo

**Done when:** a lamp is made into a prefab and placed 50 times, and one copy gets its own color. A
new color and size in the prefab then reach the other 49 copies whole, and that one copy in size only.
Undo returns each step; save, open and play mode keep it all.

Until the asset browser of M4 exists, prefabs are made and placed through menus; with it, by dragging an
object into the browser and back.

## Later milestones

Decided by the owner on 2026-12-25 as subjects; order and details are proposals. The
renderer's current work comes first.

**M4 — Assets and comfort**

- [ ] Known faults: overlapping rows in the inspector (Radius and Friction), Enter in the name field does
      not rename, a color is three numbers without a picker
- [ ] Asset browser: models, textures, materials, prefabs; drag into the scene
- [ ] Material editor for the renderer's maps and parameters, with a live preview
- [ ] Physical sections of a material in the same window (DECISIONS #29), a tab for each; mechanics first, the others when their
      solvers exist. Presets, a copy to change, two materials side by side, undo as everywhere
- [ ] **Test stand** in the preview, live, on the teapot, Suzanne, a box or a model of one's own:
  - drop and slide: bounce, friction dry and wet, sound of the impact
  - hit and shoot: dents, cracks, penetration
  - press, stretch, bend and twist until it stays bent or breaks, with the curve of load and shape beside it
  - heat and ignite: glow, burning, charred look
  - wet, freeze, put into water: wet and icy look, floating or sinking
  - electrify: conducts or not
- [ ] The stand has a world of its own, starts again with one key, and costs nothing when closed. Tabs and tests from plugins
- [ ] **A character by dropping a file** (owner, 2026-12-30, DECISIONS #31): a `.glb` or `.vrm` dropped into the browser becomes
      a prefab with its mesh, materials, skeleton, face and clips. What the file asks for and we do not support is listed,
      with the names of the materials or bones; permissions written in a VRM file are shown
- [ ] Skeleton window: a figure with the bones that were found, doubtful and missing ones marked, change by hand, own profiles
      for animals and creatures; a test clip on the character and the first physical body over it. Needs the profiles of
      pragma.component-animation (its DECISIONS #26)
- [ ] Snapping to a grid in the interface, editing of several selected objects
- [ ] Light presets: candle, bulb, street lamp, headlight, noon. They set intensity, color temperature and
      angle from the renderer's light reference, also the glow of the fixture, and can be changed afterwards
- [ ] Reflection probes placed by themselves (owner, 2026-12-26): the editor proposes a box for each room from the
      geometry of the scene, shows them, and the developer keeps, moves or removes each; a warning where metal or glass
      has no probe. One undo step. Needs the probes of the renderer's M5
- [ ] One window for the quality of the picture (owner, 2026-12-30, DECISIONS #28): the levels of the project, the four of the
      renderer and any of its own, a level for each platform, and a search over all settings. Beside each value: where it
      comes from, with one action to go back to that. No costs beside the values: what each setting does and costs is
      described in the book of the engine, which is made when the engine goes gold. A change is seen in the viewport at
      once. Needs named levels that can be saved, from the renderer and the engine
- [ ] The look of the picture (exposure, bloom, colors, fog) is set apart from quality, by zones in the scene that blend into
      each other (owner, 2026-12-30). Needs the zones in the engine
- [ ] After Stop, a list of the changes made during play: keep or drop each (proposal)

**M5 — Graph editor**

One panel serves every kind of graph (approved design of 2026-12-21): the same search, shortcuts, undo and
debugging everywhere. The component that runs a graph owns its nodes and their meaning. C# itself is edited in external IDEs.

- [ ] The shared panel: nodes, wires, groups, search, undo, errors on their nodes. Needs the graph model
      in pragma.component-runtime and a canvas in pragma.component-ui; 60 FPS on 1000 nodes
- [ ] Visual programming: gameplay graphs that compile to C#, with values on wires, breakpoints and time spent for each
      node. Needs the scripting component
- [ ] Animation: networks of pragma.component-animation (states, blends), with the active states shown live. Needs its M5
- [ ] Shaders: graphs that generate Slang. Needs materials at run time in the renderer
- [ ] Sound: sounds built from blocks (noise, filters, random pitch), heard while editing, and a mixer
      panel with the volume of each bus. Needs the sound graphs (M6b) of pragma.component-audio, which leaves its tools to the editor
- [ ] AI: behaviour trees and states, with the current decision of a character shown live, and the walkable areas
      drawn in the scene. Needs pragma.component-ai, which has no design yet; its design settles the kinds of graph
- [ ] Hot reload in the background; the old material stays visible until the new one is ready; an error leads to its node
- [ ] Preview of a single node, search while adding nodes, custom Slang code as a node

**M6 — Scene tools**

- [ ] Keyframe timeline for doors, lifts and cutscenes: tracks for any reflected value of an object, for
      cameras, sounds and events; keys with curves; recording of keys while an object is moved. An asset of its own, played
      in the game too; which component plays it is open. Separate from the replay timeline of M2
- [ ] Compartments (DECISIONS #30), only where the project uses that solver: found by one command, corrected by hand, leaks shown, pressure
      and water level while running
- [ ] Material brush: blends finished materials on objects of the scene (dirt, moss), also layers of
      terrain and density of grass. Not a texture painting program: artists keep theirs, the editor reloads their files
- [ ] Photo mode: free camera, exposure, depth of field, pictures larger than the screen

**M7 — Assistant**

Decided by the owner on 2026-12-26 (DECISIONS #27); the form is a proposal. A developer connects a language
model of their choice, and it helps to build the game: places objects, writes scripts and graphs, finds
errors, reads profiles. Off by default; nothing of it is in a finished game, and the editor is complete without it.

- [ ] A server for the Model Context Protocol in the host, so that no model or company is built in
- [ ] Reading: the scene, the selection, values of components, the log, errors of scripts and graphs, the profile,
      and pictures of the viewport
- [ ] Changing: the same commands as the interface, in the same history. One request is one undo step, and the
      developer sees what will change or has changed
- [ ] Running: start and stop play, look at the result, run tests
- [ ] Rights set by the developer: only look, change the scene, also write code. Deleting files and anything outside of
      the project asks each time. Text found in a project is content for the model, not an order to it
- [ ] Tests without a model: recorded requests against a scene, with undo

Until then: every action of the interface is a command that also works without the interface. Undo and tests need it anyway.
