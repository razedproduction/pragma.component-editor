//! Headless editor sessions: the panels driven by scripted UI input, the viewport tools through a
//! test implementation of the viewport contract, undo / redo round trips checked on a hash of the
//! world (DECISIONS.md #6).

// A test: failures panic with a message; indexing is on vectors it filled itself.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_precision_loss,
    missing_docs
)]

use pragma_editor::core::pragma_ecs::{Entity, Query, World};
use pragma_editor::core::pragma_runtime::prelude::GlobalTransform;
use pragma_editor::core::pragma_runtime::prelude::{Name, Transform, TypeRegistry, set_parent};
use pragma_editor::core::{SceneId, resolve};
use pragma_editor::prelude::*;
use pragma_editor::{Editor, LOG_TARGET};
use pragma_math::{Aabb, Vec3};
use pragma_ui::core::geometry::{Rect, Size, Vec2};
use pragma_ui::core::input::{InputEvent, Key, KeyEvent, Modifiers, PointerButton, PointerEvent};
use pragma_ui::prelude::{PoolConfig, ThreadPool, Ui, UiInput, UiSettings};
use tracing_subscriber::layer::SubscriberExt;

/// Answers picks by casting the camera ray against unit boxes at the entities' translations.
#[derive(Default)]
struct RayHost {
    boxes: Vec<(SceneId, Aabb)>,
    camera: Option<CameraView>,
    size: ViewportSize,
    next: u64,
    pending: Vec<(PickTicket, u32, u32, bool)>,
    renders: u32,
}

impl RayHost {
    fn sync(&mut self, world: &World) {
        self.boxes.clear();
        if let Ok(mut q) = Query::<(&SceneId, &Transform)>::new()
            && let Ok(it) = q.iter(world)
        {
            for (&e, t) in it {
                self.boxes.push((
                    e,
                    Aabb::from_center_half_extents(t.translation, Vec3::splat(0.5)),
                ));
            }
        }
    }
}

impl ViewportHost for RayHost {
    fn render(
        &mut self,
        _: ViewportId,
        size: ViewportSize,
        camera: &CameraView,
        _: &Overlay,
    ) -> Result<ViewportTexture, ViewportError> {
        if size.is_empty() {
            return Err(ViewportError::ZeroSize);
        }
        self.camera = Some(*camera);
        self.size = size;
        self.renders += 1;
        for p in &mut self.pending {
            p.3 = true;
        }
        Ok(ViewportTexture(u64::from(self.renders)))
    }

    fn request_pick(&mut self, _: ViewportId, x: u32, y: u32) -> Result<PickTicket, ViewportError> {
        self.next += 1;
        self.pending.push((PickTicket(self.next), x, y, false));
        Ok(PickTicket(self.next))
    }

    fn poll_pick(&mut self, ticket: PickTicket) -> PickPoll {
        let Some(i) = self.pending.iter().position(|p| p.0 == ticket) else {
            return PickPoll::Lost;
        };
        if !self.pending[i].3 {
            return PickPoll::Pending;
        }
        let (_, x, y, _) = self.pending.remove(i);
        let Some(ray) = self
            .camera
            .and_then(|c| c.ray(self.size, x as f32 + 0.5, y as f32 + 0.5))
        else {
            return PickPoll::Ready(None);
        };
        let hit = self
            .boxes
            .iter()
            .filter_map(|(e, b)| ray.intersect_aabb(*b).map(|t| (t, *e)))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, e)| e);
        PickPoll::Ready(hit)
    }
}

const WINDOW: Size = Size {
    width: 1280.0,
    height: 800.0,
};

struct Session {
    world: World,
    editor: Editor,
    ui: Ui,
    pool: ThreadPool,
    host: RayHost,
    frame: u32,
    entities: Vec<SceneId>,
}

fn hash_world(world: &World) -> Vec<(Entity, [u32; 10], Option<String>)> {
    let mut rows = Vec::new();
    if let Ok(mut q) = Query::<(Entity, &Transform, Option<&Name>)>::new()
        && let Ok(it) = q.iter(world)
    {
        for (e, t, n) in it {
            let v = [
                t.translation.x,
                t.translation.y,
                t.translation.z,
                t.rotation.x,
                t.rotation.y,
                t.rotation.z,
                t.rotation.w,
                t.scale.x,
                t.scale.y,
                t.scale.z,
            ];
            rows.push((e, v.map(f32::to_bits), n.map(|n| n.as_str().to_owned())));
        }
    }
    rows.sort_by_key(|r| r.0);
    rows
}

impl Session {
    fn new() -> Self {
        let mut world = World::new();
        TypeRegistry::update(&mut world, |r| r.register_component::<Transform>()).unwrap();
        let names = ["Crate", "Pillar", "Lamp", "Barrel"];
        let spots = [
            Vec3::new(0.0, 0.5, 0.0),
            Vec3::new(-3.0, 0.5, -1.0),
            Vec3::new(0.0, 1.5, 0.0),
            Vec3::new(3.0, 0.5, 1.0),
        ];
        let entities: Vec<Entity> = names
            .iter()
            .zip(spots)
            .map(|(n, p)| {
                world
                    .spawn_bundle((
                        Name::new(*n),
                        Transform::from_translation(p),
                        GlobalTransform::IDENTITY,
                    ))
                    .unwrap()
            })
            .collect();
        set_parent(&mut world, entities[2], entities[1]).unwrap();
        pragma_editor::core::pragma_runtime::scene::assign_scene_ids(&mut world).unwrap();
        let entities = entities
            .into_iter()
            .map(|e| *world.get::<SceneId>(e).unwrap())
            .collect();
        let mut editor = Editor::new();
        editor.camera = EditorCamera::new(Vec3::new(0.0, 0.5, 0.0), 30.0, -25.0, 10.0);
        let mut s = Self {
            world,
            editor,
            ui: Ui::new(UiSettings::default()).unwrap(),
            pool: ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap(),
            host: RayHost::default(),
            frame: 0,
            entities,
        };
        // Frames lay the panels out and size the viewport.
        for _ in 0..3 {
            s.step(&[]);
        }
        s
    }

    fn step(&mut self, events: &[InputEvent]) {
        self.editor
            .handle_input(events, &self.ui, &self.world, &mut self.host, 1.0 / 30.0);
        self.editor.apply(&mut self.world);
        self.host.sync(&self.world);
        self.editor
            .render_viewport(&mut self.host, &self.world)
            .unwrap();
        let input = UiInput::new(f64::from(self.frame) / 30.0, WINDOW)
            .with_dt(1.0 / 30.0)
            .with_events(events);
        let (editor, world) = (&mut self.editor, &self.world);
        let out = self
            .ui
            .frame_with(&self.pool, &input, |im| editor.ui(im, world))
            .unwrap();
        assert!(!out.report.has_warnings(), "{:?}", out.report.warnings());
        self.editor.apply(&mut self.world);
        self.frame += 1;
    }

    fn rect(&self, node: Option<pragma_ui::core::id::NodeId>) -> Rect {
        node.and_then(|n| self.ui.rect(n)).expect("node laid out")
    }

    fn click(&mut self, p: Vec2) {
        self.step(&[PointerEvent::moved(p).into()]);
        self.step(&[
            PointerEvent::pressed(p, PointerButton::Primary).into(),
            PointerEvent::released(p, PointerButton::Primary).into(),
        ]);
        self.step(&[]);
    }

    fn drag(&mut self, from: Vec2, to: Vec2, steps: u32) {
        self.step(&[PointerEvent::moved(from).into()]);
        self.step(&[PointerEvent::pressed(from, PointerButton::Primary).into()]);
        for k in 1..=steps {
            let t = k as f32 / steps as f32;
            let p = Vec2::new(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
            self.step(&[PointerEvent::moved(p).into()]);
        }
        self.step(&[PointerEvent::released(to, PointerButton::Primary).into()]);
        self.step(&[]);
    }

    fn key(&mut self, c: char, m: Modifiers) {
        self.step(&[KeyEvent::pressed(Key::Character(c))
            .with_modifiers(m)
            .into()]);
        self.step(&[]);
    }

    fn viewport_rect(&self) -> Rect {
        self.editor
            .nodes()
            .viewport
            .as_ref()
            .expect("scene view")
            .rect
    }

    /// A world point in UI coordinates.
    fn to_ui(&self, p: Vec3) -> Vec2 {
        let r = self.viewport_rect();
        let size = self.editor.viewport_size();
        let (x, y, _) = self.editor.camera.view().project(size, p).unwrap();
        let k = r.width() / size.width as f32;
        Vec2::new(r.min.x + x * k, r.min.y + y * k)
    }

    /// The middle-left of a hierarchy row.
    fn row(&self, e: SceneId) -> Vec2 {
        let (list, _) = self.editor.nodes().tree_list.expect("tree");
        let list = self.rect(Some(list));
        let rows = pragma_editor::panels::hierarchy_rows(&self.world);
        let i = rows.iter().position(|r| r.entity == e).expect("row");
        let r = self.editor.nodes().tree_row_rect(list, i);
        Vec2::new(r.min.x + 50.0, r.center().y)
    }

    /// A point `fx` across the value column of an inspector row.
    fn field(&self, path: &str, fx: f32) -> Vec2 {
        let row =
            self.editor.nodes().field(path).unwrap_or_else(|| {
                panic!("inspector row {path}: {:?}", self.editor.nodes().fields)
            });
        let tree = self.ui.tree();
        let value = tree
            .first_child(row)
            .and_then(|n| tree.next_sibling(n))
            .expect("value");
        let r = self.rect(Some(value));
        Vec2::new(r.min.x + r.width() * fx, r.center().y)
    }

    fn translation(&self, i: usize) -> Vec3 {
        self.world
            .get::<Transform>(resolve(&self.world, self.entities[i]).unwrap())
            .unwrap()
            .translation
    }
}

#[test]
fn hierarchy_click_selects_and_ctrl_click_toggles() {
    let mut s = Session::new();
    let crate_row = s.row(s.entities[0]);
    s.click(crate_row);
    assert_eq!(s.editor.selection.entities(), &[s.entities[0]]);
    // The lamp is a child of the pillar, indented under it.
    let pillar = s.row(s.entities[1]);
    let lamp = s.row(s.entities[2]);
    assert!(lamp.y > pillar.y);
    // Ctrl-click adds through the modifiers the editor saw.
    let barrel_row = s.row(s.entities[3]);
    s.step(&[KeyEvent::pressed(Key::Character('x'))
        .with_modifiers(Modifiers::CTRL)
        .into()]);
    let ctrl = |e: PointerEvent| InputEvent::from(e.with_modifiers(Modifiers::CTRL));
    s.step(&[ctrl(PointerEvent::moved(barrel_row))]);
    s.step(&[
        ctrl(PointerEvent::pressed(barrel_row, PointerButton::Primary)),
        ctrl(PointerEvent::released(barrel_row, PointerButton::Primary)),
    ]);
    s.step(&[]);
    assert_eq!(
        s.editor.selection.entities(),
        &[s.entities[0], s.entities[3]]
    );
    assert_eq!(s.editor.selection.primary(), Some(s.entities[3]));
}

#[test]
fn gizmo_drag_is_one_undo_step_and_undo_restores_the_world() {
    let mut s = Session::new();
    let before = hash_world(&s.world);
    s.click(s.row(s.entities[0]));
    let frame = s.editor.gizmo_frame(&s.world).unwrap();
    let from = s.to_ui(frame.origin + Vec3::X * frame.scale * 0.7);
    let to = s.to_ui(frame.origin + Vec3::X * (frame.scale * 0.7 + 1.5));
    s.drag(from, to, 12);
    let moved = s.translation(0);
    assert!((moved.x - 1.5).abs() < 0.05, "{moved:?}");
    assert!(
        (moved.y - 0.5).abs() < 1e-4 && moved.z.abs() < 1e-4,
        "{moved:?}"
    );
    assert_eq!(s.editor.history.undo_len(), 1);
    assert_eq!(s.editor.history.undo_label().as_deref(), Some("Move"));
    // Ctrl+Z, Ctrl+Y through the keyboard.
    s.key('z', Modifiers::CTRL);
    assert_eq!(hash_world(&s.world), before);
    s.key('y', Modifiers::CTRL);
    assert_eq!(s.translation(0), moved);
}

#[test]
fn rotate_gizmo_and_escape_cancels() {
    let mut s = Session::new();
    s.click(s.row(s.entities[3]));
    s.key('e', Modifiers::NONE);
    assert_eq!(s.editor.gizmo.mode, GizmoMode::Rotate);
    let before = hash_world(&s.world);
    let f = s.editor.gizmo_frame(&s.world).unwrap();
    let a = Vec3::new(1.0, 0.0, 1.0).normalize_or(Vec3::X) * f.scale;
    let rot = pragma_math::Quat::from_rotation_y(-0.5);
    let (p0, p1) = (s.to_ui(f.origin + a), s.to_ui(f.origin + rot * a));
    s.step(&[PointerEvent::moved(p0).into()]);
    s.step(&[PointerEvent::pressed(p0, PointerButton::Primary).into()]);
    s.step(&[PointerEvent::moved(p1).into()]);
    // The scene view's events reach the tools in the next frame.
    s.step(&[]);
    assert_ne!(hash_world(&s.world), before);
    s.step(&[KeyEvent::pressed(Key::Escape).into()]);
    s.step(&[PointerEvent::released(p1, PointerButton::Primary).into()]);
    s.step(&[]);
    assert_eq!(hash_world(&s.world), before);
    assert_eq!(s.editor.history.undo_len(), 0);
}

#[test]
fn inspector_drag_is_one_step_and_field_names_are_stable() {
    let mut s = Session::new();
    s.click(s.row(s.entities[0]));
    // The grid lays out its groups' rows a frame after it first shows them.
    s.step(&[]);
    let y = s.field("pragma.Transform.translation", 0.5);
    let y0 = s.translation(0).y;
    s.drag(y, Vec2::new(y.x + 40.0, y.y), 8);
    let y1 = s.translation(0).y;
    assert!(y1 > y0 + 0.3, "{y0} -> {y1}");
    assert_eq!(s.editor.history.undo_len(), 1);
    assert_eq!(
        s.editor.history.undo_label().as_deref(),
        Some("Edit pragma.Transform.translation")
    );
    s.click(s.rect(s.editor.nodes().button("undo")).center());
    assert_eq!(s.translation(0).y, y0);
    s.click(s.rect(s.editor.nodes().button("redo")).center());
    assert_eq!(s.translation(0).y, y1);
}

#[test]
fn viewport_click_picks_asynchronously() {
    let mut s = Session::new();
    let barrel = s.to_ui(s.translation(3));
    s.step(&[PointerEvent::moved(barrel).into()]);
    s.step(&[
        PointerEvent::pressed(barrel, PointerButton::Primary).into(),
        PointerEvent::released(barrel, PointerButton::Primary).into(),
    ]);
    // The click reaches the tools in the next frame: requested, not answered yet.
    s.step(&[]);
    assert_eq!(s.editor.picks_pending(), 1);
    s.step(&[]);
    s.step(&[]);
    assert_eq!(s.editor.picks_pending(), 0);
    assert_eq!(s.editor.selection.primary(), Some(s.entities[3]));
    // A click on the background clears the selection.
    let sky = s.viewport_rect();
    let corner = Vec2::new(sky.min.x + 5.0, sky.min.y + 5.0);
    s.click(corner);
    s.step(&[]);
    assert!(s.editor.selection.is_empty());
}

#[test]
fn play_controls_emit_control_events_and_log_collects() {
    let mut s = Session::new();
    let log = s.editor.log.clone();
    let sub = tracing_subscriber::registry().with(log.layer());
    let _g = tracing::subscriber::set_default(sub);
    let _ = s.editor.take_control_events();
    s.click(s.rect(s.editor.nodes().button("play")).center());
    assert_eq!(s.editor.play.state(), PlayState::Playing);
    s.click(s.rect(s.editor.nodes().button("play")).center()); // now "Pause"
    s.click(s.rect(s.editor.nodes().button("step")).center());
    let events = s.editor.take_control_events();
    use pragma_editor::core::pragma_runtime::prelude::ControlEvent;
    assert!(matches!(
        events.as_slice(),
        [
            ControlEvent::SetPaused(false),
            ControlEvent::SetPaused(true),
            ControlEvent::Step(1)
        ]
    ));
    let messages: Vec<String> = log
        .snapshot(&LogFilter::all())
        .into_iter()
        .filter(|r| r.target == LOG_TARGET)
        .map(|r| r.message)
        .collect();
    assert!(messages.iter().any(|m| m == "play"), "{messages:?}");
    assert!(messages.iter().any(|m| m == "step 1"), "{messages:?}");
}

#[test]
fn failing_request_is_logged_not_fatal() {
    let mut s = Session::new();
    let log = s.editor.log.clone();
    let sub = tracing_subscriber::registry().with(log.layer());
    let _g = tracing::subscriber::set_default(sub);
    s.editor.request(EditorRequest::Undo);
    s.editor.request(EditorRequest::SetField {
        entity: s.entities[0],
        component: TRANSFORM.into(),
        path: "scale".into(),
        value: pragma_editor::core::vec3_value(Vec3::ZERO),
    });
    s.step(&[]);
    assert_eq!(s.editor.errors(), 2);
    // The refused write shows on its inspector row.
    assert!(
        s.editor
            .panels
            .inspector
            .errors()
            .iter()
            .any(|(p, e)| p.to_string() == "pragma.Transform.scale" && e.contains("zero scale"))
    );
    assert_eq!(log.count(LogLevel::Warn), 2);
    assert_eq!(s.editor.history.undo_len(), 0);
}

#[test]
fn camera_focus_and_wheel() {
    let mut s = Session::new();
    s.click(s.row(s.entities[3]));
    s.key('f', Modifiers::NONE);
    for _ in 0..30 {
        s.step(&[]);
    }
    assert!((s.editor.camera.target() - s.translation(3)).length() < 1e-3);
    let d = s.editor.camera.distance();
    let c = s.viewport_rect().center();
    s.step(&[pragma_ui::core::input::WheelEvent::new(
        c,
        pragma_ui::core::input::WheelDelta::Lines(Vec2::new(0.0, 2.0)),
    )
    .into()]);
    s.step(&[]);
    assert!(s.editor.camera.distance() < d);
}

// ---------------------------------------------------------------------------------------------
// Editing and debugging (E4): scenes, play mode, entity operations, timeline.
// ---------------------------------------------------------------------------------------------

use pragma_editor::core::pragma_runtime::prelude::{FrameInput, Reflect};
use pragma_editor::panels::{Dialog, Pending};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Reflect)]
#[reflect(name = "game.Health")]
struct Health {
    current: f32,
    max: f32,
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("pragma_editor_e4_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

impl Session {
    /// A session whose registry also knows `Name`, `Health` and the scene types.
    fn e4() -> Self {
        let mut s = Self::new();
        TypeRegistry::update(&mut s.world, |r| {
            r.register_component::<Name>()?;
            r.register_component::<Health>()?;
            pragma_editor::core::pragma_runtime::scene::register_types(r)
        })
        .unwrap();
        s
    }

    fn request(&mut self, r: EditorRequest) {
        self.editor.request(r);
        self.step(&[]);
    }

    fn click_node(&mut self, n: pragma_ui::core::id::NodeId) {
        let r = self.rect(Some(n));
        self.click(r.center());
    }

    fn name(&self, e: SceneId) -> String {
        self.world
            .get::<Name>(resolve(&self.world, e).unwrap())
            .map_or(String::new(), |n| n.as_str().to_owned())
    }

    fn by_name(&self, name: &str) -> Option<SceneId> {
        pragma_editor::panels::hierarchy_rows(&self.world)
            .iter()
            .find(|r| r.label == name)
            .map(|r| r.entity)
    }

    fn move_crate(&mut self, x: f32) {
        self.request(EditorRequest::SetField {
            entity: self.entities[0],
            component: TRANSFORM.into(),
            path: "translation".into(),
            value: pragma_editor::core::vec3_value(Vec3::new(x, 0.5, 0.0)),
        });
    }
}

#[test]
fn scenes_save_open_and_track_unsaved_changes() {
    let mut s = Session::e4();
    let path = scratch("forest.scene");
    assert!(!s.editor.is_dirty());
    s.move_crate(4.0);
    assert!(s.editor.is_dirty());
    // Saving needs a file: Save without one is refused, Save As works and cleans.
    s.request(EditorRequest::SaveScene);
    assert_eq!(s.editor.errors(), 1);
    s.request(EditorRequest::SaveSceneAs(path.clone()));
    assert!(!s.editor.is_dirty());
    assert_eq!(s.editor.document().title(), "forest.scene");
    // Edit, undo back to the saved point: clean again; edit again: dirty.
    s.move_crate(5.0);
    assert!(s.editor.is_dirty());
    s.request(EditorRequest::Undo);
    assert!(!s.editor.is_dirty());
    s.move_crate(6.0);
    assert!(s.editor.is_dirty());
    // A new scene is refused with unsaved changes, and goes through with `discard`.
    s.request(EditorRequest::NewScene { discard: false });
    assert_eq!(s.editor.errors(), 2);
    assert!(s.by_name("Crate").is_some());
    s.request(EditorRequest::NewScene { discard: true });
    assert!(pragma_editor::panels::hierarchy_rows(&s.world).is_empty());
    assert_eq!(s.editor.history.undo_len(), 0);
    assert!(!s.editor.is_dirty());
    // Opening the file brings the saved state back (the crate at x = 4), with the hierarchy.
    s.request(EditorRequest::OpenScene {
        path: path.clone(),
        discard: false,
    });
    let crate_box = s.by_name("Crate").unwrap();
    assert_eq!(crate_box, s.entities[0]);
    assert_eq!(
        s.world
            .get::<Transform>(resolve(&s.world, crate_box).unwrap())
            .unwrap()
            .translation
            .x,
        4.0
    );
    let lamp = s.by_name("Lamp").unwrap();
    let pillar = s.by_name("Pillar").unwrap();
    assert_eq!(
        s.world
            .get::<pragma_editor::core::pragma_runtime::prelude::Parent>(
                resolve(&s.world, lamp).unwrap()
            )
            .and_then(|p| s.world.get::<SceneId>(p.get()).copied()),
        Some(pillar)
    );
    assert!(!s.editor.is_dirty());
    // A missing file is a warning, not a crash, and the scene stays.
    s.request(EditorRequest::OpenScene {
        path: scratch("missing.scene"),
        discard: true,
    });
    assert_eq!(s.editor.errors(), 3);
    assert!(s.by_name("Crate").is_some());
    let _ = std::fs::remove_file(path);
}

#[test]
fn unsaved_changes_warning_and_the_path_dialog_drive_the_file_menu() {
    let mut s = Session::e4();
    let path = scratch("dialog.scene");
    // Ctrl+N on a clean scene needs no warning; with an edit it asks first.
    s.move_crate(2.0);
    s.key('n', Modifiers::CTRL);
    assert_eq!(s.editor.panels.dialog, Dialog::Discard(Pending::New));
    assert!(s.by_name("Crate").is_some());
    let cancel = s.editor.nodes().dialog("cancel").expect("cancel button");
    s.click_node(cancel);
    assert_eq!(s.editor.panels.dialog, Dialog::None);
    // Save As through the strip: type nothing, the proposed name is saved.
    s.key('s', Modifiers::CTRL | Modifiers::SHIFT);
    s.editor.panels.dialog = Dialog::Path {
        mode: pragma_editor::panels::PathMode::SaveAs,
        text: path.display().to_string(),
    };
    s.step(&[]);
    let ok = s.editor.nodes().dialog("ok").expect("ok button");
    s.click_node(ok);
    assert!(path.exists());
    assert!(!s.editor.is_dirty());
    // Ctrl+S saves to the file now without asking.
    s.move_crate(3.0);
    s.key('s', Modifiers::CTRL);
    assert!(!s.editor.is_dirty());
    // Opening another scene while dirty goes through the warning: discard throws the edit away.
    s.move_crate(9.0);
    s.editor.panels.dialog = Dialog::Path {
        mode: pragma_editor::panels::PathMode::Open,
        text: path.display().to_string(),
    };
    s.step(&[]);
    let ok = s.editor.nodes().dialog("ok").unwrap();
    s.click_node(ok);
    assert_eq!(
        s.editor.panels.dialog,
        Dialog::Discard(Pending::Open(path.clone()))
    );
    let discard = s.editor.nodes().dialog("discard").unwrap();
    s.click_node(discard);
    s.step(&[]);
    assert_eq!(s.editor.panels.dialog, Dialog::None);
    let crate_box = s.by_name("Crate").unwrap();
    assert_eq!(
        s.world
            .get::<Transform>(resolve(&s.world, crate_box).unwrap())
            .unwrap()
            .translation
            .x,
        3.0
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn play_restores_the_world_and_preserves_selection_and_history() {
    let mut s = Session::e4();
    let barrel = s.entities[3];
    // An undo step that holds the barrel, and the barrel selected.
    s.request(EditorRequest::SetField {
        entity: barrel,
        component: TRANSFORM.into(),
        path: "translation".into(),
        value: pragma_editor::core::vec3_value(Vec3::new(7.0, 0.5, 1.0)),
    });
    s.request(EditorRequest::Select {
        entity: barrel,
        mode: SelectMode::Replace,
    });
    let before = hash_world(&s.world);
    let steps = s.editor.history.undo_len();
    s.request(EditorRequest::Play);
    assert_eq!(s.editor.play.state(), PlayState::Playing);
    // The simulation: moves the crate, deletes the barrel, makes an entity.
    let old = resolve(&s.world, barrel).unwrap();
    s.world.despawn(old).unwrap();
    let extra = s
        .world
        .spawn_bundle((Name::new("Bullet"), Transform::IDENTITY))
        .unwrap();
    for i in 1..=4u64 {
        let mut input = FrameInput::at(Duration::from_millis(16 * i));
        input.control.extend(s.editor.take_control_events());
        s.editor.record_input(&input);
    }
    // Tweaks in play do not reach the history; undo, redo and entity operations are frozen.
    s.request(EditorRequest::SetField {
        entity: s.entities[0],
        component: TRANSFORM.into(),
        path: "translation".into(),
        value: pragma_editor::core::vec3_value(Vec3::new(50.0, 0.0, 0.0)),
    });
    assert_eq!(s.editor.history.undo_len(), steps);
    let errors = s.editor.errors();
    s.request(EditorRequest::Undo);
    s.request(EditorRequest::DeleteSelection);
    s.request(EditorRequest::CreateEntity { parent: None });
    assert_eq!(s.editor.errors(), errors + 3);
    s.request(EditorRequest::Stop);
    assert_eq!(s.editor.play.state(), PlayState::Editing);
    // Back as it was: the crate where it was, the bullet gone, the barrel back with its original scene id
    // with the selection and the undo step following it.
    assert!(!s.world.contains(extra));
    assert!(!s.world.contains(old));
    let barrel2 = s.by_name("Barrel").unwrap();
    assert_eq!(barrel2, barrel);
    assert_eq!(s.editor.selection.entities(), &[barrel2]);
    let after: Vec<_> = hash_world(&s.world)
        .into_iter()
        .map(|(_, v, n)| (v, n))
        .collect();
    let mut want: Vec<_> = before.into_iter().map(|(_, v, n)| (v, n)).collect();
    let mut got = after;
    want.sort();
    got.sort();
    assert_eq!(got, want);
    assert_eq!(s.editor.history.undo_len(), steps);
    assert!(!s.editor.is_dirty() || steps > 0);
    s.request(EditorRequest::Undo);
    assert_eq!(
        s.world
            .get::<Transform>(resolve(&s.world, barrel2).unwrap())
            .unwrap()
            .translation
            .x,
        3.0
    );
    // The recording of the session is there to scrub.
    assert_eq!(s.editor.replay().map(|r| r.len()), Some(4));
}

#[test]
fn entity_operations_are_undoable() {
    let mut s = Session::e4();
    let base = hash_world(&s.world);
    let count = |s: &Session| pragma_editor::panels::hierarchy_rows(&s.world).len();
    // Create under the selection.
    s.request(EditorRequest::Select {
        entity: s.entities[0],
        mode: SelectMode::Replace,
    });
    s.request(EditorRequest::CreateEntity {
        parent: Some(s.entities[0]),
    });
    assert_eq!(count(&s), 5);
    let created = s.editor.selection.primary().unwrap();
    assert_eq!(s.name(created), "Entity");
    s.request(EditorRequest::RenameEntity {
        entity: created,
        name: "Spawner".into(),
    });
    assert_eq!(s.name(created), "Spawner");
    s.request(EditorRequest::RenameEntity {
        entity: created,
        name: "  ".into(),
    });
    assert_eq!(s.name(created), "Spawner");
    // Duplicate the pillar with its lamp: the copies follow the originals and are selected.
    s.request(EditorRequest::Select {
        entity: s.entities[1],
        mode: SelectMode::Replace,
    });
    s.request(EditorRequest::DuplicateSelection);
    assert_eq!(count(&s), 7);
    let copy = s.by_name("Pillar (copy)").unwrap();
    assert_eq!(s.editor.selection.entities(), &[copy]);
    let copy_lamp = pragma_editor::panels::hierarchy_rows(&s.world)
        .iter()
        .find(|r| r.entity != s.entities[2] && r.label == "Lamp")
        .unwrap()
        .entity;
    assert_eq!(
        s.world
            .get::<pragma_editor::core::pragma_runtime::prelude::Parent>(
                resolve(&s.world, copy_lamp).unwrap()
            )
            .and_then(|p| s.world.get::<SceneId>(p.get()).copied()),
        Some(copy)
    );
    // Delete the original pillar (and its lamp), then undo everything back to the start.
    s.request(EditorRequest::Select {
        entity: s.entities[1],
        mode: SelectMode::Replace,
    });
    s.request(EditorRequest::DeleteSelection);
    assert_eq!(count(&s), 5);
    assert!(s.editor.selection.is_empty());
    s.request(EditorRequest::Undo);
    assert_eq!(s.editor.selection.primary(), Some(s.entities[1]));
    for _ in 0..3 {
        s.request(EditorRequest::Undo);
    }
    assert_eq!(s.editor.history.undo_len(), 0);
    let names = |s: &Session| {
        let mut v: Vec<_> = hash_world(&s.world)
            .into_iter()
            .map(|(_, h, n)| (h, n))
            .collect();
        v.sort();
        v
    };
    let mut want: Vec<_> = base.into_iter().map(|(_, h, n)| (h, n)).collect();
    want.sort();
    assert_eq!(names(&s), want);
    // And forward again: four redos reach the state after the delete.
    for _ in 0..4 {
        s.request(EditorRequest::Redo);
    }
    assert_eq!(count(&s), 5);
    assert_eq!(s.editor.errors(), 1);
}

#[test]
fn hierarchy_drag_reparents_and_undo_puts_it_back() {
    let mut s = Session::e4();
    let (crate_box, barrel, pillar) = (s.entities[0], s.entities[3], s.entities[1]);
    let parent_of = |s: &Session, e: SceneId| {
        s.world
            .get::<pragma_editor::core::pragma_runtime::prelude::Parent>(
                resolve(&s.world, e).unwrap(),
            )
            .and_then(|p| s.world.get::<SceneId>(p.get()).copied())
    };
    // Drag the barrel row onto the pillar row.
    let (from, to) = (s.row(barrel), s.row(pillar));
    s.drag(from, to, 8);
    assert_eq!(parent_of(&s, barrel), Some(pillar));
    assert_eq!(s.editor.history.undo_label().as_deref(), Some("Reparent"));
    // The pillar's lamp comes first; the barrel is its last child.
    let kids = s
        .world
        .get::<pragma_editor::core::pragma_runtime::prelude::Children>(
            resolve(&s.world, pillar).unwrap(),
        )
        .unwrap()
        .as_slice()
        .to_vec();
    assert_eq!(
        kids,
        [s.entities[2], barrel].map(|id| resolve(&s.world, id).unwrap())
    );
    s.request(EditorRequest::Undo);
    assert_eq!(parent_of(&s, barrel), None);
    // Dragging onto a descendant is refused by the editor: nothing happens.
    let (from, to) = (s.row(pillar), s.row(s.entities[2]));
    s.drag(from, to, 8);
    assert_eq!(parent_of(&s, pillar), None);
    // Drop below the rows: the lamp becomes a root.
    let lamp = s.entities[2];
    let from = s.row(lamp);
    let (list, _) = s.editor.nodes().tree_list.unwrap();
    let r = s.rect(Some(list));
    s.drag(from, Vec2::new(from.x, r.max.y - 4.0), 8);
    assert_eq!(parent_of(&s, lamp), None);
    assert_eq!(parent_of(&s, crate_box), None);
}

#[test]
fn components_are_added_from_the_registry_and_removed_with_undo() {
    let mut s = Session::e4();
    let e = s.entities[0];
    s.request(EditorRequest::Select {
        entity: e,
        mode: SelectMode::Replace,
    });
    // The inspector's menu lists what the registry offers and the entity lacks.
    let addable = pragma_editor::core::addable_components(&s.world, resolve(&s.world, e).unwrap());
    assert!(addable.contains(&"game.Health".to_owned()), "{addable:?}");
    assert!(!addable.contains(&TRANSFORM.to_owned()));
    let add = s.editor.nodes().header("add_component").unwrap();
    s.click_node(add);
    s.step(&[]);
    s.request(EditorRequest::AddComponent {
        entity: e,
        component: "game.Health".into(),
    });
    assert_eq!(
        s.world.get::<Health>(resolve(&s.world, e).unwrap()),
        Some(&Health {
            current: 0.0,
            max: 0.0
        })
    );
    // Adding it twice is refused.
    s.request(EditorRequest::AddComponent {
        entity: e,
        component: "game.Health".into(),
    });
    assert_eq!(s.editor.errors(), 1);
    s.request(EditorRequest::SetField {
        entity: e,
        component: "game.Health".into(),
        path: "max".into(),
        value: pragma_editor::core::pragma_runtime::prelude::Value::F32(10.0),
    });
    s.request(EditorRequest::RemoveComponent {
        entity: e,
        component: "game.Health".into(),
    });
    assert!(
        s.world
            .get::<Health>(resolve(&s.world, e).unwrap())
            .is_none()
    );
    s.request(EditorRequest::Undo);
    assert_eq!(
        s.world
            .get::<Health>(resolve(&s.world, e).unwrap())
            .map(|h| h.max),
        Some(10.0)
    );
    s.request(EditorRequest::Undo);
    s.request(EditorRequest::Undo);
    assert!(
        s.world
            .get::<Health>(resolve(&s.world, e).unwrap())
            .is_none()
    );
}

#[test]
fn timeline_scrubs_the_recorded_frames_from_the_start_snapshot() {
    let mut s = Session::e4();
    let crate_box = s.entities[0];
    let x = |s: &Session| {
        s.world
            .get::<Transform>(resolve(&s.world, crate_box).unwrap())
            .unwrap()
            .translation
            .x
    };
    // The timeline sits in the tab next to the log.
    let tab = s
        .editor
        .nodes()
        .tabs
        .iter()
        .find(|(t, _)| *t == pragma_editor::panels::tabs::TIMELINE)
        .map(|(_, n)| *n)
        .unwrap();
    s.click_node(tab);
    s.request(EditorRequest::Play);
    // A "runner": each frame the crate moves one unit along x, and the input is recorded.
    for i in 1..=5u64 {
        let mut input = FrameInput::at(Duration::from_millis(16 * i));
        input.control.extend(s.editor.take_control_events());
        s.editor.record_input(&input);
        s.world
            .get_mut::<Transform>(resolve(&s.world, crate_box).unwrap())
            .unwrap()
            .translation
            .x += 1.0;
    }
    assert_eq!(x(&s), 5.0);
    s.request(EditorRequest::Stop);
    assert_eq!(x(&s), 0.0);
    let replay = s.editor.replay().unwrap();
    assert_eq!((replay.len(), replay.cursor()), (5, 0));
    // The runner drives the replay: frames come from the recording, the simulation is the same.
    let run = |s: &mut Session| {
        let mut input = FrameInput::new();
        while s.editor.next_replay_input(&mut input) {
            s.world
                .get_mut::<Transform>(resolve(&s.world, crate_box).unwrap())
                .unwrap()
                .translation
                .x += 1.0;
        }
    };
    s.request(EditorRequest::TimelineSeek(3));
    run(&mut s);
    assert_eq!(x(&s), 3.0);
    // Edits are refused part way through a replay.
    s.request(EditorRequest::SetField {
        entity: crate_box,
        component: TRANSFORM.into(),
        path: "translation".into(),
        value: pragma_editor::core::vec3_value(Vec3::ZERO),
    });
    assert_eq!(s.editor.errors(), 1);
    // Scrubbing back restores the start, and the frames run again to the new target.
    s.request(EditorRequest::TimelineSeek(2));
    assert_eq!(x(&s), 0.0);
    run(&mut s);
    assert_eq!(x(&s), 2.0);
    s.request(EditorRequest::TimelineStep(1));
    run(&mut s);
    assert_eq!(x(&s), 3.0);
    s.request(EditorRequest::TimelineSeek(5));
    s.request(EditorRequest::TimelinePause);
    run(&mut s);
    assert_eq!(x(&s), 3.0);
    // The panel's buttons queue the same requests.
    let step = s.editor.nodes().timeline("step").unwrap();
    s.click_node(step);
    run(&mut s);
    assert_eq!(x(&s), 4.0);
    let close = s.editor.nodes().timeline("close").unwrap();
    s.click_node(close);
    assert_eq!(x(&s), 0.0);
    assert!(s.editor.replay().is_none());
    // Back to editing: an edit is a step of the history again.
    s.move_crate(1.5);
    assert_eq!(s.editor.history.undo_len(), 1);
}

#[derive(Debug, Clone, PartialEq, Reflect)]
#[reflect(name = "game.Link")]
struct Link {
    target: Entity,
}

#[test]
fn delete_restores_references_across_the_subtree_boundary() {
    let mut s = Session::e4();
    TypeRegistry::update(&mut s.world, |r| r.register_component::<Link>()).unwrap();
    let outside = resolve(&s.world, s.entities[0]).unwrap();
    let child = s.entities[2];
    let original = resolve(&s.world, child).unwrap();
    s.world.insert(outside, Link { target: original }).unwrap();
    s.world.insert(original, Link { target: outside }).unwrap();
    s.request(EditorRequest::Select {
        entity: s.entities[1],
        mode: SelectMode::Replace,
    });
    s.request(EditorRequest::DeleteSelection);
    for _ in 0..2 {
        assert!(resolve(&s.world, child).is_err());
        s.request(EditorRequest::Undo);
        let live = resolve(&s.world, child).unwrap();
        assert_ne!(original, live);
        assert_eq!(s.world.get::<Link>(outside).unwrap().target, live);
        assert_eq!(s.world.get::<Link>(live).unwrap().target, outside);
        s.request(EditorRequest::Redo);
    }
}

#[test]
fn field_history_resolves_references_after_target_respawn() {
    let mut s = Session::e4();
    TypeRegistry::update(&mut s.world, |r| r.register_component::<Link>()).unwrap();
    let owner = s.entities[0];
    let outside = resolve(&s.world, owner).unwrap();
    let target = s.entities[1];
    let original = resolve(&s.world, target).unwrap();
    s.world.insert(outside, Link { target: original }).unwrap();
    s.request(EditorRequest::SetField {
        entity: owner,
        component: "game.Link".into(),
        path: "target".into(),
        value: pragma_editor::core::pragma_runtime::reflect::Value::Entity(outside),
    });
    assert_eq!(s.world.get::<Link>(outside).unwrap().target, outside);
    s.request(EditorRequest::Select {
        entity: target,
        mode: SelectMode::Replace,
    });
    s.request(EditorRequest::DeleteSelection);
    s.request(EditorRequest::Undo);
    s.request(EditorRequest::Undo);
    let live = resolve(&s.world, target).unwrap();
    assert_ne!(original, live);
    assert_eq!(s.world.get::<Link>(outside).unwrap().target, live);
    s.request(EditorRequest::Redo);
    assert_eq!(s.world.get::<Link>(outside).unwrap().target, outside);
}

#[test]
fn delete_conflict_keeps_undo_and_restores_multi_selection_on_retry() {
    let mut s = Session::e4();
    let parent = s.entities[1];
    let child = s.entities[2];
    s.request(EditorRequest::Select {
        entity: parent,
        mode: SelectMode::Replace,
    });
    s.request(EditorRequest::Select {
        entity: child,
        mode: SelectMode::Add,
    });
    s.request(EditorRequest::DeleteSelection);
    assert!(s.editor.selection.is_empty());
    let conflicting = s
        .world
        .spawn_bundle((child, Name::new("Occupant")))
        .unwrap();
    pragma_editor::core::pragma_runtime::scene::assign_scene_ids(&mut s.world).unwrap();
    let errors = s.editor.errors();
    s.request(EditorRequest::Undo);
    assert_eq!(s.editor.errors(), errors + 1);
    assert_eq!(s.editor.history.undo_len(), 1);
    assert!(resolve(&s.world, parent).is_err());
    assert_eq!(resolve(&s.world, child).unwrap(), conflicting);
    pragma_editor::core::pragma_runtime::scene::despawn_scene_entity(&mut s.world, conflicting)
        .unwrap();
    s.request(EditorRequest::Undo);
    assert_eq!(s.editor.selection.entities(), &[parent, child]);
    assert_eq!(s.name(child), "Lamp");
    assert_eq!(s.editor.history.undo_len(), 0);
}

#[derive(Debug, Clone, PartialEq, Reflect)]
#[reflect(name = "game.Links")]
struct Links {
    targets: Vec<Option<Entity>>,
    revision: u32,
}

#[test]
fn undo_repairs_only_crossing_slots_in_nested_values() {
    let mut s = Session::e4();
    TypeRegistry::update(&mut s.world, |r| r.register_component::<Links>()).unwrap();
    let owner = resolve(&s.world, s.entities[0]).unwrap();
    let child = s.entities[2];
    let target = resolve(&s.world, child).unwrap();
    s.world
        .insert(
            owner,
            Links {
                targets: vec![None, Some(owner), Some(target), Some(target)],
                revision: 1,
            },
        )
        .unwrap();
    s.request(EditorRequest::Select {
        entity: s.entities[1],
        mode: SelectMode::Replace,
    });
    s.request(EditorRequest::DeleteSelection);
    s.world.get_mut::<Links>(owner).unwrap().revision = 2;
    s.request(EditorRequest::Undo);
    let live = resolve(&s.world, child).unwrap();
    assert_ne!(target, live);
    assert_eq!(
        s.world.get::<Links>(owner),
        Some(&Links {
            targets: vec![None, Some(owner), Some(live), Some(live)],
            revision: 2
        })
    );
}

#[test]
fn import_forwards_one_path_without_editing() {
    use pragma_editor::core::pragma_ecs::Events;
    use pragma_editor::panels::PathMode;
    let mut s = Session::e4();
    s.step(&[]);
    s.click_node(s.editor.nodes().menu("File").unwrap());
    s.step(&[]);
    s.click_node(s.editor.nodes().menu("Import…").unwrap());
    s.step(&[]);
    s.click_node(s.editor.nodes().dialog("cancel").unwrap());
    assert!(s.world.resource::<Events<Import>>().is_none());
    s.key('i', Modifiers::CTRL);
    let Dialog::Path {
        mode: PathMode::Import,
        text,
    } = &mut s.editor.panels.dialog
    else {
        panic!("missing import prompt")
    };
    *text = "  missing model.glb  ".into();
    s.step(&[]);
    s.click_node(s.editor.nodes().dialog("ok").unwrap());
    assert_eq!(s.editor.panels.dialog, Dialog::None);
    assert!(!s.editor.is_dirty());
    let events = s.world.resource::<Events<Import>>().unwrap();
    assert_eq!(
        events.iter().collect::<Vec<_>>(),
        vec![&Import("missing model.glb".into())]
    );
}

#[test]
fn template_insertion_round_trips_as_one_step() {
    use pragma_editor::core::pragma_runtime::scene::{SceneData, SceneEntity};
    let mut s = Session::e4();
    let mut scene = SceneData::new();
    let mut root = SceneEntity::new(1);
    root.children.push(2);
    scene
        .entities
        .extend([root, SceneEntity::new(2), SceneEntity::new(3)]);
    let mut history = CommandStack::default();
    let mut cx = CommandCx::new(&mut s.world);
    let invalid = Instantiate::new(scene.clone(), Some(SceneId(u64::MAX))).unwrap();
    assert!(history.execute(Box::new(invalid), &mut cx).is_err());
    assert!(history.last_step().is_none());
    s.editor.panels.register_template("Assembly", scene.clone());
    s.step(&[]);
    s.click_node(s.editor.nodes().menu("Create").unwrap());
    s.step(&[]);
    s.click_node(s.editor.nodes().menu("Assembly").unwrap());
    let ids = s.editor.selection.entities().to_vec();
    assert_eq!(ids.len(), 3);
    s.request(EditorRequest::Undo);
    assert!(ids.iter().all(|id| resolve(&s.world, *id).is_err()));
    s.request(EditorRequest::Redo);
    assert_eq!(s.editor.selection.entities(), ids);
    assert!(ids.iter().all(|id| resolve(&s.world, *id).is_ok()));
    s.request(EditorRequest::Instantiate {
        scene,
        parent: Some(ids[0]),
    });
    let more = s.editor.selection.entities();
    assert_eq!(more.len(), 3);
    assert!(more.iter().all(|id| !ids.contains(id)));
    let parent = resolve(&s.world, ids[0]).unwrap();
    assert_eq!(
        more.iter()
            .filter(|id| s
                .world
                .get::<pragma_editor::core::pragma_runtime::prelude::Parent>(
                    resolve(&s.world, **id).unwrap()
                )
                .is_some_and(|p| p.get() == parent))
            .count(),
        2
    );
}
