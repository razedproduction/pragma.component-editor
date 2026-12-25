# pragma.component-editor architecture

The editor is a library (DECISIONS #1): a model, panels and tools that pragma.engine's
`pragma-editor` assembles with a window, the renderer and the other components. It is headless by
construction: everything here runs and is tested without a GPU (DECISIONS #6).

## Direction (DECISIONS #26)

The best of Unity, Unreal and Godot, with their worst replaced by our own solutions, which have to be
convenient and clear to developers.

| Kept, because it is familiar and good | Replaced |
|---|---|
| Unity: the places of the panels, objects made of components, prefabs | changes made during play vanish without a word |
| Unreal: material nodes with a live preview, fast search | waiting for shaders; hundreds of settings at once |
| Godot: fast start, scripts edited inside the editor | — |

Rules that follow: work that takes time runs in the background and the editor keeps answering; the main
settings come first and the rest is found by search; files are text that can be compared in git; an error
says what happened, where, and how to repair it. A feature is judged by an ordinary task ("place a
lamp and set it up") done without reading documentation. The editor has to be comfortable on a weak GPU
(GTX 650) with the low preset.

## Crates

| Layer | Crate | Contents |
|---|---|---|
| 0 | `pragma_editor_core` | `Selection`; `EditorCommand`, `SetField`, `CommandGroup`, `CommandStack`; `read_field` / `write_field` over the runtime's `TypeRegistry`; `PlayControl`; the viewport contract (`ViewportHost`, `CameraView`, `Overlay`); `EditorCamera`; `Gizmo`; `LogBuffer` / `LogLayer`; `StatsHistory`; `EditorRequest` |
| 1 | `pragma_editor_panels` | the tree hierarchy, the registry inspector (`inspect_entity`: type registry → `Inspect`), the log list, stats, menu bar and toolbar, the scene view node; the default docks and `dock` |
| 2 | `pragma_editor` | `Editor` (input routing, the sync point, the viewport frame), `EditorModule` for a runtime `App`, the prelude; the `editor_demo` example |

Dependencies: `pragma_runtime` (App, modules, `ControlEvent`, `RuntimeReport`, transforms),
`pragma_ecs`, `pragma_math`, `pragma_ui`, `tracing`, `tracing-subscriber` (registry layer only).
Never the renderer (DECISIONS #2, #3).

## The frame

```text
runner input ──► Editor::handle_input(events, &ui, &world, host, dt)
                   shortcuts (Ctrl+Z / Ctrl+Y, W / E, F, Esc) unless a text field has focus
                   the scene view's events of the last UI frame (viewport pixels):
                     gizmo press/drag/release, click → host.request_pick,
                     secondary drag → orbit (fly with WASD/QE while held), middle → pan, wheel → dolly
                   ──► EditorRequest queue
host.sync(world)  (engine extraction)
Editor::render_viewport(host, &world)
                   poll picks (a ready pick queues Select / ClearSelection)
                   Overlay = grid + selected entities + gizmo lines
                   host.render(MAIN, size, camera.view(), &overlay) ──► ViewportTexture
                   UI bridge: set_external(Editor::VIEWPORT_TEXTURE, texture)
ui.frame_with(.., |im| editor.ui(im, &world))
                   app root: menu bar | toolbar | docks (hierarchy | scene + log | inspector + stats)
                   panels read the model and the registry, queue requests;
                   the scene view node reports its physical size (the next render size) and events
runner: input.control.extend(editor.take_control_events())
        input.now = …
        if editor.next_replay_input(&mut replay_input) { app.frame(replay_input) }  // timeline
        else { editor.record_input(&input);  app.frame(input) }                       // live
app.frame(input + editor.take_control_events())
                   editor/stats (First): RuntimeReport → StatsHistory
                   … game systems …
                   editor/apply (PostUpdate): requests → commands on the CommandStack
                   transform propagation, extraction
```

## Reflection and the inspector (DECISIONS #5, #13)

`SetField { entity, component, path, old, new }` writes a runtime `Value` with
`TypeRegistry::write_field` and keeps the old value it returns for undo. The inspector builds a
`PropertyTree` from the entity's writable components (`inspect_entity`): property paths start with
the component's stable name (`pragma.Transform.translation`). Vectors and colors come from the
`math.*` types and `#[reflect(color)]`, ranges, steps and units from field metadata, `math.Quat`
is edited as Euler degrees. The grid never writes: its edits become `SetField` requests, a drag's
previews inside one edit group. A write the registry refuses (read-only, out of range, wrong
type) is logged and shown on its row.

## Commands and undo

Every world change is an `EditorCommand` (`apply`, `revert`, `merge`) executed on the
`CommandStack` (bounded, 256 steps by default). `SetField` sets one field through the registry; it
keeps the old value the first write returns and writes it back on undo. Interactions are bracketed by
`BeginEdit` / `EndEdit`: the group merges consecutive `SetField`s of the same target and is one
undo step under its label. `CancelEdit` reverts the open group. A command that fails changes
nothing and is not recorded; a failed undo keeps the step (DECISIONS #4, #12).

## The viewport contract (DECISIONS #3, #9)

```rust
pub trait ViewportHost {
    /// Render `camera`'s view into a texture of `size` physical pixels, overlay on top.
    fn render(&mut self, viewport: ViewportId, size: ViewportSize, camera: &CameraView,
              overlay: &Overlay) -> Result<ViewportTexture, ViewportError>;
    /// Which entity is at pixel (x, y) of the last rendered frame: answered later.
    fn request_pick(&mut self, viewport: ViewportId, x: u32, y: u32)
        -> Result<PickTicket, ViewportError>;
    /// Pending | Ready(Option<SceneId>) | Lost; a ready answer is returned once.
    fn poll_pick(&mut self, ticket: PickTicket) -> PickPoll;
    /// The world ray through pixel (x, y); default `CameraView::ray`.
    fn camera_ray(&self, camera: &CameraView, size: ViewportSize, x: f32, y: f32) -> Option<Ray>;
}
```

- `CameraView { position, rotation, fov_y, near, far }`: right-handed, `-Z` forward, `+Y` up;
  `view()`, `projection(size)` (`Mat4::perspective_rh`, depth 0..1), `ray`, `project`,
  `world_per_pixel`.
- `Overlay { lines: Vec<OverlayLine { a, b, color, on_top }>, selected: Vec<SceneId> }`: lines in
  world space (gizmo lines `on_top`, grid depth-tested); `selected` for the outline pass, the
  last one primary.
- `ViewportError`: `ZeroSize`, `UnknownViewport`, `OutOfBounds`, `DeviceLost`, `Backend`.

The engine implements it over the renderer's views on textures and its pick pass (renderer R3).
The editor shows the texture in a UI `viewport` node on the external texture
`Editor::VIEWPORT_TEXTURE` (DECISIONS #14).
`editor_demo` implements it on the CPU (`examples/editor_demo/host.rs`): boxes with a depth and an
id buffer at 2× supersampling, the outline from the id buffer, picks from the id buffer one frame
later; the session tests use a ray-cast double.

## Gizmos and camera

The gizmo keeps a constant screen size: one gizmo unit is `size_px × world_per_pixel` at its
origin. Hit tests run in gizmo space: translate handles are `Aabb`s along the axes
(`Ray::intersect_aabb`), rotate rings are `Plane` hits within a tolerance of the unit circle.
Translation drags take the closest point between the pointer ray and the axis line (ignored within
~2.5° of looking along it); rotation drags take the signed angle between the start and current
directions in the ring's plane. Both snap (`Snap`). The delta is world-space and converted into the
parent's space for children. `EditorCamera` orbits a target (yaw about world Y, pitch clamped to
±89°), looks and flies (the eye fixed / moving), pans keeping the point under the pointer, dollies
exponentially, and focuses on bounds smoothly.

### Mapping onto renderer R3 (for pragma.engine)

| Contract | Renderer R3 |
|---|---|
| `render(.., size, camera, overlay)` | `add_render_texture(w, h)` once, `resize_render_texture` when `size` changes (the scene view node's physical size); a camera with `RenderTarget::Texture(id)` and `CameraView::view()` / `projection(size)`; `bridge.set_external(Editor::VIEWPORT_TEXTURE, Some(UiTexture::Asset(id)))` |
| `overlay.lines` | the renderer's debug lines (`on_top`: no depth test) |
| `overlay.selected` | `set_outline(0, Outline::new(ids, color))` with renderer ids resolved from scene ids (the last entity primary: a second group with another color), `clear_outline` when empty |
| `request_pick(x, y)` | `pick(target, x, y)` → `PickRequest`; keep `PickTicket ↔ PickRequest` |
| `poll_pick(ticket)` | `FrameReport::picks`: `PickResult { object: Option<NonZeroU64> }` → corresponding `SceneId`; a texture resize → `Lost` |
| `camera_ray` | the default (`CameraView::ray`) as long as the camera uses `CameraView`'s matrices |

Keep the association between each nonzero renderer object and its scene id for the picked
frame. Scene id zero is valid. Resolve ids through `resolve_scene_id` for current ECS access.
Discard pending picks on document replacement.

## Entities, scenes, play mode and the timeline (DECISIONS #15–#18, #20)

- **Identity**. Use `spawn_scene_entity`, or call `assign_scene_ids` after a raw ECS spawn batch
  before exposing the world to the editor. Hierarchy keys, selection, drags, requests, history
  and viewport picks use `SceneId`. Bounds callbacks and low-level registry functions receive
  current ECS handles. A failed command lookup returns `MissingSceneId`.
- **History**. Create allocates once. Duplicate uses `Fresh` once and captures the resulting
  ids. Redo and delete undo instantiate with `Preserve`. Field and component commands encode
  reflected references in stored values as scene ids and resolve them for writes. Delete scans
  writable registered components for links across the subtree boundary. Undo patches only
  those entity slots in reflection order and restores the original selection. As with other
  history operations, component structure must be edited through the command stack.
- **Scenes**: the whole world as the runtime's scene text; the document's clean point is the
  history's (`mark_clean`); New / Open need `discard: true` with unsaved changes (the File menu
  asks first).
- **Prefabs** (planned, M3, DECISIONS #25). A scene is a level, a prefab is a reusable object. The
  runtime owns the link between a copy and its prefab, the copy's own values and the update of
  copies (runtime M4b); the editor owns commands, marks and the choice of what is edited. `SetField` on a
  copy makes the value its own. Reset, apply and unlink are commands; applying to a prefab
  captures what undo needs for the prefab and its copies as one step. An opened prefab is a
  document of its own with its own clean point. Reading and writing prefab files stays with the host.
- **Play**: Play (or Step) from editing takes a `Snapshot` and starts a `Recorder`; the history is
  frozen until Stop restores the snapshot. Selection and history retain their scene ids.
- **Timeline**: after Stop the `Replay` holds the recording and a snapshot of the restored world;
  seek / step / play move its target and the runner feeds `Editor::next_replay_input` to the app;
  seeking backwards restores the start. Edits wait until the cursor is back at frame 0 (or the
  timeline is closed).
