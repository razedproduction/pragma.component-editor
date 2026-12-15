//! The pragma editor's panels, built with the pragma UI's immediate facade (engine DECISIONS #4).
//!
//! Each panel is a function of an `Im` scope and a [`PanelCx`]: it reads the editor's model and
//! the world, and queues [`EditorRequest`]s; it never changes the world (DECISIONS.md #4). The
//! [`dock`] function lays the panels out in the default docked layout.
//!
//! | Panel | Function | Requests |
//! |---|---|---|
//! | hierarchy | [`hierarchy`] | select (replace, add, toggle) |
//! | inspector | [`inspector`] | set field, begin / end edit (drags as one undo step) |
//! | log | [`log`] | — (level filters are panel state) |
//! | stats | [`stats`] | — |
//! | toolbar | [`toolbar`] | play, pause, step, stop, undo, redo, gizmo mode, focus |
//! | viewport | [`viewport`] | — (the editor routes pointer input over its node) |
//!
//! The tree, virtualized list, property grid and docking widgets of UI slice U5 replace the
//! simple versions here as they land; the panels' requests stay the same (DECISIONS.md #11).
#![forbid(unsafe_code)]

mod styles;

use pragma_editor_core::pragma_ecs::{Entity, Query, With, Without, World};
use pragma_editor_core::pragma_runtime::prelude::{Children, Parent, Transform};
use pragma_editor_core::{
    CommandStack, EditorRequest, FieldKind, FieldValue, Gizmo, GizmoMode, Inspectors, LogBuffer,
    LogFilter, LogLevel, Name, PlayState, SelectMode, Selection, StatsHistory, euler_degrees,
    from_euler_degrees,
};
use pragma_ui::core::id::{ImageId, NodeId};
use pragma_ui::core::tree::NodeKind;
use pragma_ui::prelude::{Im, StateFlags};
use pragma_ui::widgets::{DragInput, ImWidgets, Pressable};

use styles::{BAR_LEVELS, PanelStyles};

/// What a panel reads and where it queues its requests.
#[derive(Debug)]
pub struct PanelCx<'a> {
    /// The edited world (read only).
    pub world: &'a World,
    /// The selection.
    pub selection: &'a Selection,
    /// Field access for the inspector.
    pub inspectors: &'a Inspectors,
    /// The history (for the undo / redo labels).
    pub history: &'a CommandStack,
    /// Play state.
    pub play: PlayState,
    /// The gizmo (its mode for the toolbar).
    pub gizmo: &'a Gizmo,
    /// The log.
    pub log: &'a LogBuffer,
    /// Frame stats.
    pub stats: &'a StatsHistory,
    /// How a click in the hierarchy selects (from the held modifiers).
    pub select_mode: SelectMode,
    /// The queue the panels push to.
    pub requests: &'a mut Vec<EditorRequest>,
}

/// The inspector's interaction state across frames: the field being dragged or typed into, whose
/// edits form one undo step.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InspectorState {
    editing: Option<(Entity, String, String)>,
    touched: bool,
}

impl InspectorState {
    /// The field under an interaction (`entity`, component, field).
    #[must_use]
    pub fn editing(&self) -> Option<(Entity, &str, &str)> {
        self.editing
            .as_ref()
            .map(|(e, c, f)| (*e, c.as_str(), f.as_str()))
    }
}

/// The panels' own state (the log filter, the inspector's interaction).
#[derive(Debug, Clone)]
pub struct PanelState {
    /// The inspector's interaction.
    pub inspector: InspectorState,
    /// What the log shows (from `DEBUG` up by default).
    pub log_filter: LogFilter,
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            inspector: InspectorState::default(),
            log_filter: LogFilter::at_least(LogLevel::Debug),
        }
    }
}

/// One row of the hierarchy: an entity at a depth.
///
/// ```
/// use pragma_editor_core::Name;
/// use pragma_editor_core::pragma_ecs::World;
/// use pragma_editor_core::pragma_runtime::prelude::{Transform, set_parent};
/// use pragma_editor_panels::hierarchy_rows;
///
/// let mut world = World::new();
/// let root = world.spawn_bundle((Name::new("Root"), Transform::IDENTITY))?;
/// let child = world.spawn_bundle((Name::new("Child"), Transform::IDENTITY))?;
/// set_parent(&mut world, child, root)?;
/// let rows = hierarchy_rows(&world);
/// assert_eq!(rows.iter().map(|r| (r.label.as_str(), r.depth)).collect::<Vec<_>>(),
///            [("Root", 0), ("Child", 1)]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HierarchyRow {
    /// The entity.
    pub entity: Entity,
    /// 0 for roots.
    pub depth: usize,
    /// Its [`Name`], or `Entity <index>v<generation>`.
    pub label: String,
    /// Its child count.
    pub children: usize,
}

/// The label of an entity: its [`Name`] or `Entity <index>v<generation>`.
#[must_use]
pub fn entity_label(world: &World, entity: Entity) -> String {
    world.get::<Name>(entity).map_or_else(
        || format!("Entity {}v{}", entity.index(), entity.generation()),
        |n| n.as_str().to_owned(),
    )
}

/// The hierarchy as rows, depth first: roots are entities with a `Transform` or a [`Name`] and
/// no `Parent`, in entity order; children in attachment order.
#[must_use]
pub fn hierarchy_rows(world: &World) -> Vec<HierarchyRow> {
    let mut roots: Vec<Entity> = Vec::new();
    if let Ok(mut q) = Query::<Entity, (With<Transform>, Without<Parent>)>::new()
        && let Ok(it) = q.iter(world)
    {
        roots.extend(it);
    }
    if let Ok(mut q) = Query::<Entity, (With<Name>, Without<Transform>, Without<Parent>)>::new()
        && let Ok(it) = q.iter(world)
    {
        roots.extend(it);
    }
    roots.sort_unstable();
    let mut rows = Vec::new();
    // Depth first with an explicit stack (no recursion on user data); a cycle cannot happen in
    // the runtime's hierarchy, but the visited check keeps a corrupt one finite.
    let mut stack: Vec<(Entity, usize)> = roots.into_iter().rev().map(|e| (e, 0)).collect();
    let mut seen = std::collections::HashSet::new();
    while let Some((e, depth)) = stack.pop() {
        if !seen.insert(e) {
            continue;
        }
        let kids: Vec<Entity> = world
            .get::<Children>(e)
            .map(|c| c.as_slice().to_vec())
            .unwrap_or_default();
        rows.push(HierarchyRow {
            entity: e,
            depth,
            label: entity_label(world, e),
            children: kids.len(),
        });
        for k in kids.into_iter().rev() {
            stack.push((k, depth.saturating_add(1)));
        }
    }
    rows
}

#[track_caller]
fn text(im: &mut Im<'_>, rules: &std::sync::Arc<pragma_ui::style::StyleRules>, s: &str) -> NodeId {
    let n = im.text_node();
    im.style(n, rules);
    im.text(n, s);
    n
}

/// A pane: a titled column.
#[track_caller]
fn pane<R>(im: &mut Im<'_>, title: &str, f: impl FnOnce(&mut Im<'_>) -> R) -> R {
    let s = PanelStyles::of(im);
    let node = im.node();
    im.style(node, &s.pane);
    im.children(node, |im| {
        text(im, &s.pane_title, title);
        f(im)
    })
}

/// The hierarchy panel: the entity tree, the selected rows highlighted; a click selects by
/// [`PanelCx::select_mode`]. Returns the row nodes by entity (for tests and scripts).
pub fn hierarchy(im: &mut Im<'_>, cx: &mut PanelCx<'_>, height: f32) -> Vec<(Entity, NodeId)> {
    let s = PanelStyles::of(im);
    let rows = hierarchy_rows(cx.world);
    let mut nodes = Vec::with_capacity(rows.len());
    pane(im, &format!("Hierarchy · {} entities", rows.len()), |im| {
        im.scroll_area(height, |im| {
            let list = im.node();
            im.style(list, &s.log_list);
            im.children(list, |im| {
                for row in &rows {
                    let node = im.id(row.entity.to_bits()).node();
                    im.style(node, &s.tree_row);
                    im.attach_once(node, Pressable::default);
                    im.state(node, StateFlags::CHECKED, cx.selection.contains(row.entity));
                    im.children(node, |im| {
                        let indent = "    ".repeat(row.depth);
                        text(im, &s.tree_text, &format!("{indent}{}", row.label));
                        if row.children > 0 {
                            text(im, &s.tree_text_muted, &format!("({})", row.children));
                        }
                        if cx.selection.primary() == Some(row.entity) {
                            text(im, &s.tree_text_muted, "primary");
                        }
                    });
                    let frame = im.frame();
                    if im
                        .behavior::<Pressable>(node)
                        .is_some_and(|p| p.activated == frame)
                    {
                        cx.requests.push(EditorRequest::Select {
                            entity: row.entity,
                            mode: cx.select_mode,
                        });
                    }
                    nodes.push((row.entity, node));
                }
            });
        });
    });
    nodes
}

/// What an inspector field reported this frame.
struct FieldEdit {
    value: Option<FieldValue>,
    active: bool,
}

#[track_caller]
fn drag(
    im: &mut Im<'_>,
    key: (u64, &str, &str, u8),
    label: &str,
    v: &mut f32,
    speed: f32,
    nodes: &mut Vec<(String, NodeId)>,
) -> (bool, bool) {
    let r = im.id(key).drag_value(label, v, speed);
    let dragging = im.behavior::<DragInput>(r.node).is_some_and(|b| b.dragging);
    let name = if label.is_empty() {
        format!("{}.{}", key.1, key.2)
    } else {
        format!("{}.{}.{label}", key.1, key.2)
    };
    nodes.push((name, r.node));
    (r.changed, dragging || r.focused && r.changed)
}

fn field_editor(
    im: &mut Im<'_>,
    s: &PanelStyles,
    entity: Entity,
    component: &str,
    info: &pragma_editor_core::FieldInfo,
    value: &FieldValue,
    nodes: &mut Vec<(String, NodeId)>,
) -> FieldEdit {
    let key = entity.to_bits();
    let mut out = FieldEdit {
        value: None,
        active: false,
    };
    let row = im.id((key, component, info.name)).node();
    im.style(row, &s.field_row);
    im.children(row, |im| {
        text(im, &s.field_label, info.name);
        match (info.kind, value) {
            (FieldKind::Vec3, FieldValue::Vec3(v)) => {
                let mut v = *v;
                let mut changed = false;
                for (i, (label, c)) in [("X", &mut v.x), ("Y", &mut v.y), ("Z", &mut v.z)]
                    .into_iter()
                    .enumerate()
                {
                    #[allow(clippy::cast_possible_truncation)]
                    let (ch, act) = drag(
                        im,
                        (key, component, info.name, i as u8),
                        label,
                        c,
                        info.speed,
                        nodes,
                    );
                    changed |= ch;
                    out.active |= act;
                }
                if changed {
                    out.value = Some(FieldValue::Vec3(v));
                }
            }
            (FieldKind::Quat, FieldValue::Quat(q)) => {
                let mut a = euler_degrees(*q);
                let mut changed = false;
                let [y, p, r] = &mut a;
                for (i, (label, c)) in [("Yaw", y), ("Pitch", p), ("Roll", r)]
                    .into_iter()
                    .enumerate()
                {
                    #[allow(clippy::cast_possible_truncation)]
                    let (ch, act) = drag(
                        im,
                        (key, component, info.name, i as u8),
                        label,
                        c,
                        info.speed,
                        nodes,
                    );
                    changed |= ch;
                    out.active |= act;
                }
                if changed {
                    out.value = Some(FieldValue::Quat(from_euler_degrees(a)));
                }
            }
            (FieldKind::Float, FieldValue::Float(f)) => {
                let mut f = *f;
                let (ch, act) = drag(
                    im,
                    (key, component, info.name, 0),
                    "",
                    &mut f,
                    info.speed,
                    nodes,
                );
                out.active |= act;
                if ch {
                    out.value = Some(FieldValue::Float(f));
                }
            }
            (FieldKind::Int, FieldValue::Int(i)) => {
                #[allow(clippy::cast_precision_loss)]
                let mut f = *i as f32;
                let (ch, act) = drag(
                    im,
                    (key, component, info.name, 0),
                    "",
                    &mut f,
                    info.speed.max(0.05),
                    nodes,
                );
                out.active |= act;
                #[allow(clippy::cast_possible_truncation)]
                let n = pragma_editor_core::pragma_math::scalar::round(f) as i64;
                if ch && n != *i {
                    out.value = Some(FieldValue::Int(n));
                }
            }
            (FieldKind::Bool, FieldValue::Bool(b)) => {
                let mut b = *b;
                let r = im.id((key, component, info.name)).checkbox("", &mut b);
                nodes.push((format!("{component}.{}", info.name), r.node));
                if r.changed {
                    out.value = Some(FieldValue::Bool(b));
                }
            }
            (FieldKind::Text, FieldValue::Text(t)) => {
                let mut t = t.clone();
                let r = im.id((key, component, info.name)).text_field(&mut t);
                nodes.push((format!("{component}.{}", info.name), r.node));
                out.active = r.focused;
                if r.changed {
                    out.value = Some(FieldValue::Text(t));
                }
            }
            (_, other) => {
                text(im, &s.mono, &other.to_string());
            }
        }
    });
    out
}

/// The inspector: the primary selected entity's components through the [`Inspectors`]. A drag
/// (or typing into a field) opens an edit group, so the whole interaction undoes as one step.
/// Returns the field editors' nodes by name (`transform.translation.X`, `name.name`).
pub fn inspector(
    im: &mut Im<'_>,
    cx: &mut PanelCx<'_>,
    state: &mut InspectorState,
) -> Vec<(String, NodeId)> {
    let s = PanelStyles::of(im);
    let mut nodes = Vec::new();
    let mut active_now: Option<(Entity, String, String)> = None;
    let mut edits: Vec<(Entity, String, String, FieldValue)> = Vec::new();
    pane(im, "Inspector", |im| {
        let Some(e) = cx.selection.primary() else {
            text(im, &s.tree_text_muted, "Nothing selected");
            return;
        };
        let more = cx.selection.len().saturating_sub(1);
        im.row(|im| {
            text(im, &s.tree_text, &entity_label(cx.world, e));
            text(
                im,
                &s.tree_text_muted,
                &format!("{}v{}", e.index(), e.generation()),
            );
            if more > 0 {
                text(im, &s.badge, &format!("+{more} selected"));
            }
        });
        for access in cx.inspectors.on(cx.world, e) {
            let comp = access.name();
            text(im, &s.component_title, comp);
            for info in access.fields() {
                let Ok(value) = access.get(cx.world, e, info.name) else {
                    continue;
                };
                let edit = field_editor(im, &s, e, comp, info, &value, &mut nodes);
                if edit.active {
                    active_now = Some((e, comp.to_owned(), info.name.to_owned()));
                }
                if let Some(v) = edit.value {
                    edits.push((e, comp.to_owned(), info.name.to_owned(), v));
                }
            }
        }
    });
    // The edit group: open while a field is under an interaction, closed when it ends.
    if state.editing.is_some() && state.editing != active_now {
        if state.touched {
            cx.requests.push(EditorRequest::EndEdit);
        }
        state.editing = None;
        state.touched = false;
    }
    for (entity, component, field, value) in edits {
        let target = Some((entity, component.clone(), field.clone()));
        let grouped = active_now == target;
        if grouped && state.editing.is_none() {
            cx.requests.push(EditorRequest::BeginEdit(format!(
                "Edit {component}.{field}"
            )));
            state.editing = target;
            state.touched = true;
        }
        cx.requests.push(EditorRequest::SetField {
            entity,
            component,
            field,
            value,
        });
    }
    nodes
}

/// The log: the last `lines` records that pass the panel's filter, newest at the bottom, with
/// level toggles; `height` is the list's height in logical pixels.
pub fn log(im: &mut Im<'_>, cx: &PanelCx<'_>, filter: &mut LogFilter, height: f32, lines: usize) {
    let s = PanelStyles::of(im);
    let records = cx.log.tail(filter, lines);
    let title = format!(
        "Log · {} kept · {} warnings · {} errors",
        cx.log.len(),
        cx.log.count(LogLevel::Warn),
        cx.log.count(LogLevel::Error)
    );
    pane(im, &title, |im| {
        im.row(|im| {
            for level in [
                LogLevel::Debug,
                LogLevel::Info,
                LogLevel::Warn,
                LogLevel::Error,
            ] {
                let mut on = filter.shows(level);
                if im.id(level.name()).checkbox(level.name(), &mut on).changed {
                    filter.set_level(level, on);
                }
            }
        });
        // The newest records at the bottom (the virtualized list of UI slice U5 adds scrolling
        // back through the whole buffer).
        let list = im.node();
        im.style(list, &s.log_list);
        let _ = height;
        im.children(list, |im| {
            for r in &records {
                let rules = match r.level {
                    LogLevel::Trace => &s.log_line[0],
                    LogLevel::Debug => &s.log_line[1],
                    LogLevel::Info => &s.log_line[2],
                    LogLevel::Warn => &s.log_line[3],
                    _ => &s.log_line[4],
                };
                let line = format!("{:>5}  {:<14} {}", r.level.name(), r.target, r.message);
                text(im, rules, &line);
            }
        });
    });
}

/// The stats: frame and phase times, entity count, a frame-time graph.
pub fn stats(im: &mut Im<'_>, cx: &PanelCx<'_>) {
    let s = PanelStyles::of(im);
    pane(im, "Stats", |im| {
        let avg = cx.stats.average_frame_time();
        let max = cx.stats.max_frame_time();
        text(
            im,
            &s.mono,
            &format!(
                "frame {:.2} ms avg · {:.2} ms max",
                avg.as_secs_f64() * 1e3,
                max.as_secs_f64() * 1e3
            ),
        );
        if let Some(last) = cx.stats.last() {
            text(
                im,
                &s.mono,
                &format!(
                    "entities {} · fixed steps {} · faults {}",
                    last.entities, last.fixed_steps, last.faults
                ),
            );
            for (name, d) in &last.phases {
                text(
                    im,
                    &s.tree_text_muted,
                    &format!("{name:<12} {:>7.3} ms", d.as_secs_f64() * 1e3),
                );
            }
        }
        let graph = im.node();
        im.style(graph, &s.graph);
        let peak = max.as_secs_f64().max(1e-6);
        im.children(graph, |im| {
            for t in cx.stats.frame_times() {
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    clippy::cast_precision_loss
                )]
                let k = ((t.as_secs_f64() / peak) * BAR_LEVELS as f64).round() as usize;
                let bar = im.node();
                if let Some(rules) = s.bars.get(k.min(BAR_LEVELS)) {
                    im.style(bar, rules);
                }
            }
        });
    });
}

/// The toolbar: play controls, undo / redo with the step's label, the gizmo mode, focus.
/// Returns the buttons' nodes by name (`play`, `step`, `stop`, `undo`, `redo`, `mode`, `focus`).
pub fn toolbar(im: &mut Im<'_>, cx: &mut PanelCx<'_>) -> Vec<(&'static str, NodeId)> {
    let s = PanelStyles::of(im);
    let bar = im.node();
    let mut nodes = Vec::new();
    im.style(bar, &s.toolbar);
    im.children(bar, |im| {
        let (play_label, play_req) = match cx.play {
            PlayState::Playing => ("Pause", EditorRequest::Pause),
            _ => ("Play", EditorRequest::Play),
        };
        let r = im.button(play_label);
        nodes.push(("play", r.node));
        if r.clicked {
            cx.requests.push(play_req);
        }
        let r = im.button("Step");
        nodes.push(("step", r.node));
        if r.clicked {
            cx.requests.push(EditorRequest::Step(1));
        }
        let r = im.button("Stop");
        nodes.push(("stop", r.node));
        if r.clicked {
            cx.requests.push(EditorRequest::Stop);
        }
        let state = match cx.play {
            PlayState::Editing => "editing",
            PlayState::Playing => "playing",
            _ => "paused",
        };
        text(im, &s.badge, state);
        let undo = cx
            .history
            .undo_label()
            .map_or_else(|| "Undo".to_owned(), |l| format!("Undo {l}"));
        let r = im.button(&undo);
        nodes.push(("undo", r.node));
        if r.clicked {
            cx.requests.push(EditorRequest::Undo);
        }
        let r = im.button("Redo");
        nodes.push(("redo", r.node));
        if r.clicked {
            cx.requests.push(EditorRequest::Redo);
        }
        let mode = match cx.gizmo.mode {
            GizmoMode::Translate => "Move (W)",
            _ => "Rotate (E)",
        };
        let r = im.button(mode);
        nodes.push(("mode", r.node));
        if r.clicked {
            let next = match cx.gizmo.mode {
                GizmoMode::Translate => GizmoMode::Rotate,
                _ => GizmoMode::Translate,
            };
            cx.requests.push(EditorRequest::SetGizmoMode(next));
        }
        let r = im.button("Focus (F)");
        nodes.push(("focus", r.node));
        if r.clicked {
            cx.requests.push(EditorRequest::FocusSelection);
        }
        let spacer = im.node();
        im.style(spacer, &s.spacer);
        text(
            im,
            &s.tree_text_muted,
            &format!(
                "history {} · redo {}",
                cx.history.undo_len(),
                cx.history.redo_len()
            ),
        );
    });
    nodes
}

/// The viewport: the engine's texture (`image`) in a frame of `width` × `height` logical pixels.
/// Returns the image node: the editor routes pointer input over it to the viewport tools.
pub fn viewport(im: &mut Im<'_>, image: Option<ImageId>, width: f32, height: f32) -> NodeId {
    let s = PanelStyles::of(im);
    let frame = im.node();
    im.style(frame, &s.viewport_frame);
    im.children(frame, |im| {
        let node = im.node_kind(NodeKind::Image);
        let rules = match im.resource_or_insert_with(ViewportStyle::default) {
            Some(cache) => cache.get(width, height),
            None => ViewportStyle::default().get(width, height),
        };
        im.style(node, &rules);
        if let Some(id) = image {
            let _ = im.ui_mut().set_image(node, id);
        }
        node
    })
}

/// The viewport image's size style, rebuilt only when the size changes.
#[derive(Debug, Default)]
struct ViewportStyle {
    size: (f32, f32),
    rules: Option<std::sync::Arc<pragma_ui::style::StyleRules>>,
}

impl ViewportStyle {
    fn get(&mut self, w: f32, h: f32) -> std::sync::Arc<pragma_ui::style::StyleRules> {
        match &self.rules {
            Some(r) if self.size == (w, h) => std::sync::Arc::clone(r),
            _ => {
                let r = std::sync::Arc::new(pragma_ui::style::StyleRules::new(
                    pragma_ui::style::Style::new().size(w, h).shrink(0.0),
                ));
                self.size = (w, h);
                self.rules = Some(std::sync::Arc::clone(&r));
                r
            }
        }
    }
}

/// The sizes of the default docked layout, in logical pixels.
///
/// ```
/// use pragma_editor_panels::DockLayout;
/// let d = DockLayout::for_window(1600.0, 900.0);
/// assert!(d.viewport.0 > 600.0 && d.left > 0.0 && d.right > 0.0);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct DockLayout {
    /// The left column (hierarchy).
    pub left: f32,
    /// The right column (inspector, stats).
    pub right: f32,
    /// The viewport's size.
    pub viewport: (f32, f32),
    /// The log's list height.
    pub log: f32,
    /// The hierarchy's list height.
    pub hierarchy: f32,
}

impl DockLayout {
    /// The default layout of a window: hierarchy left, inspector and stats right, toolbar, viewport
    /// and log in the middle.
    #[must_use]
    pub fn for_window(width: f32, height: f32) -> Self {
        let left = (width * 0.16).clamp(180.0, 300.0);
        let right = (width * 0.28).clamp(300.0, 440.0);
        let gaps = 4.0 * 8.0;
        let vw = (width - left - right - gaps).max(64.0);
        let log = (height * 0.17).clamp(80.0, 220.0);
        let vh = (height - log - 150.0).max(64.0);
        Self {
            left,
            right,
            viewport: (vw, vh),
            log,
            hierarchy: (height - 90.0).max(60.0),
        }
    }
}

/// The nodes a frame of [`dock`] produced, for routing input and for scripts.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct DockNodes {
    /// The viewport image.
    pub viewport: Option<NodeId>,
    /// The hierarchy rows.
    pub rows: Vec<(Entity, NodeId)>,
    /// The inspector's field editors by name.
    pub fields: Vec<(String, NodeId)>,
    /// The toolbar's buttons by name.
    pub buttons: Vec<(&'static str, NodeId)>,
}

impl DockNodes {
    /// A field editor's node (`transform.translation.X`).
    #[must_use]
    pub fn field(&self, name: &str) -> Option<NodeId> {
        self.fields
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, id)| *id)
    }

    /// A toolbar button's node (`undo`).
    #[must_use]
    pub fn button(&self, name: &str) -> Option<NodeId> {
        self.buttons
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, id)| *id)
    }

    /// A hierarchy row's node.
    #[must_use]
    pub fn row(&self, entity: Entity) -> Option<NodeId> {
        self.rows
            .iter()
            .find(|(e, _)| *e == entity)
            .map(|(_, id)| *id)
    }
}

/// The default docked layout: toolbar on top; hierarchy | viewport over log | inspector over
/// stats.
pub fn dock(
    im: &mut Im<'_>,
    cx: &mut PanelCx<'_>,
    state: &mut PanelState,
    layout: &DockLayout,
    viewport_image: Option<ImageId>,
) -> DockNodes {
    let mut nodes = DockNodes::default();
    if im.ui().resource::<CompactTheme>().is_none() {
        pragma_ui::widgets::set_theme(im.ui_mut(), &compact_theme());
        im.ui_mut().insert_resource(CompactTheme);
    }
    let columns = match im.resource_or_insert_with(DockStyles::default) {
        Some(cache) => cache.get(layout),
        None => DockStyles::default().get(layout),
    };
    im.root(|im| {
        nodes.buttons = toolbar(im, cx);
        let row = im.node();
        im.style(row, &columns.row);
        im.children(row, |im| {
            let left = im.node();
            im.style(left, &columns.left);
            im.children(left, |im| {
                nodes.rows = hierarchy(im, cx, layout.hierarchy);
            });
            let center = im.node();
            im.style(center, &columns.center);
            im.children(center, |im| {
                nodes.viewport = Some(viewport(
                    im,
                    viewport_image,
                    layout.viewport.0,
                    layout.viewport.1,
                ));
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let lines = (layout.log / 16.0).max(1.0) as usize;
                log(im, cx, &mut state.log_filter, layout.log, lines);
            });
            let right = im.node();
            im.style(right, &columns.right);
            im.children(right, |im| {
                nodes.fields = inspector(im, cx, &mut state.inspector);
                stats(im, cx);
            });
        });
    });
    nodes
}

/// Marks a UI whose widget theme the editor set.
#[derive(Debug)]
struct CompactTheme;

/// The editor's widget theme: the default dark theme, denser (narrower fields and drag values,
/// so a vector's three components fit in the inspector).
#[must_use]
pub fn compact_theme() -> pragma_ui::widgets::Theme {
    let mut t = pragma_ui::widgets::Theme::dark();
    t.field_width = 140.0;
    t.widget_padding_x = 8.0;
    t.spacing = 5.0;
    t
}

#[derive(Debug, Default)]
struct DockStyles {
    key: (f32, f32, f32),
    cached: Option<std::sync::Arc<DockColumns>>,
}

#[derive(Debug)]
struct DockColumns {
    row: std::sync::Arc<pragma_ui::style::StyleRules>,
    left: std::sync::Arc<pragma_ui::style::StyleRules>,
    center: std::sync::Arc<pragma_ui::style::StyleRules>,
    right: std::sync::Arc<pragma_ui::style::StyleRules>,
}

impl DockStyles {
    fn get(&mut self, l: &DockLayout) -> std::sync::Arc<DockColumns> {
        use pragma_ui::core::props::Align;
        use pragma_ui::style::{Style, StyleRules};
        use std::sync::Arc;
        let key = (l.left, l.right, l.viewport.0);
        if let Some(c) = &self.cached
            && self.key == key
        {
            return Arc::clone(c);
        }
        let col = |w: f32| {
            Arc::new(StyleRules::new(
                Style::new()
                    .column()
                    .gap(8.0)
                    .width(w)
                    .shrink(0.0)
                    .align_items(Align::Stretch),
            ))
        };
        let c = Arc::new(DockColumns {
            row: Arc::new(StyleRules::new(
                Style::new().row().gap(8.0).align_items(Align::Start),
            )),
            left: col(l.left),
            center: Arc::new(StyleRules::new(
                Style::new()
                    .column()
                    .gap(8.0)
                    .width(l.viewport.0 + 2.0)
                    .shrink(0.0)
                    .align_items(Align::Stretch),
            )),
            right: col(l.right),
        });
        self.key = key;
        self.cached = Some(Arc::clone(&c));
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pragma_editor_core::pragma_runtime::prelude::set_parent;

    #[test]
    fn rows_are_depth_first_in_order() {
        let mut w = World::new();
        let a = w
            .spawn_bundle((Name::new("A"), Transform::IDENTITY))
            .unwrap();
        let b = w
            .spawn_bundle((Name::new("B"), Transform::IDENTITY))
            .unwrap();
        let a1 = w.spawn_bundle((Transform::IDENTITY,)).unwrap();
        let a2 = w
            .spawn_bundle((Name::new("A2"), Transform::IDENTITY))
            .unwrap();
        let a11 = w
            .spawn_bundle((Name::new("A11"), Transform::IDENTITY))
            .unwrap();
        let named_only = w.spawn_bundle((Name::new("Settings"),)).unwrap();
        let _bare = w.spawn().unwrap();
        set_parent(&mut w, a1, a).unwrap();
        set_parent(&mut w, a2, a).unwrap();
        set_parent(&mut w, a11, a1).unwrap();
        let rows = hierarchy_rows(&w);
        let got: Vec<_> = rows.iter().map(|r| (r.entity, r.depth)).collect();
        assert_eq!(
            got,
            [(a, 0), (a1, 1), (a11, 2), (a2, 1), (b, 0), (named_only, 0)]
        );
        assert_eq!(rows[1].label, format!("Entity {}v0", a1.index()));
        assert_eq!(rows[0].children, 2);
    }

    #[test]
    fn dock_layout_is_positive() {
        for (w, h) in [(640.0, 360.0), (1280.0, 720.0), (3840.0, 2160.0)] {
            let d = DockLayout::for_window(w, h);
            assert!(d.viewport.0 >= 64.0 && d.viewport.1 >= 64.0);
            assert!(d.left + d.right + d.viewport.0 <= w.max(d.left + d.right + 64.0 + 32.0));
        }
    }
}
