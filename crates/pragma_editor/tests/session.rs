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
    boxes: Vec<(Entity, Aabb)>,
    camera: Option<CameraView>,
    size: ViewportSize,
    next: u64,
    pending: Vec<(PickTicket, u32, u32, bool)>,
    renders: u32,
}

impl RayHost {
    fn sync(&mut self, world: &World) {
        self.boxes.clear();
        if let Ok(mut q) = Query::<(Entity, &Transform)>::new()
            && let Ok(it) = q.iter(world)
        {
            for (e, t) in it {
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
    entities: Vec<Entity>,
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
    fn row(&self, e: Entity) -> Vec2 {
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
            .get::<Transform>(self.entities[i])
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
