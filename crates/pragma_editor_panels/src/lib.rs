//! The pragma editor's panels, built with the pragma UI's immediate facade and its tool widgets
//! (UI slice U5, engine DECISIONS #4).
//!
//! Each panel is a function of an `Im` scope and a [`PanelCx`]: it reads the editor's model and
//! the world, and queues [`EditorRequest`]s; it never changes the world (DECISIONS.md #4). [`dock`]
//! lays them out in docks (splits and tabs the user can rearrange) under a menu bar.
//!
//! | Panel | Widget | Requests |
//! |---|---|---|
//! | hierarchy | `tree_view` over the `Parent` / `Children` tree, a context menu | select (replace, add, toggle), focus, create, duplicate, delete |
//! | inspector | `property_grid` over the type registry ([`inspect_entity`]), a name field, add / remove component menus | set field, begin / end edit, rename, add / remove component |
//! | log | `virtual_list` of the log buffer, following the end | — |
//! | stats | frame and phase times, a frame-time graph | — |
//! | menu bar, toolbar | `menu_bar`, buttons | scenes (new, open, save), undo, redo, entities (create, duplicate, delete), play, pause, step, stop, gizmo mode, focus |
//! | timeline | slider and buttons over the last play session's recording | seek, step, pause, rewind, close |
//! | scene | `viewport` node on the engine's texture | — (its events go to the editor's tools) |
#![forbid(unsafe_code)]

mod inspect;
mod styles;

use std::collections::BTreeSet;
use std::path::PathBuf;

pub use inspect::{FieldWrite, InspectorModel, inspect_entity, pretty, split_path};

use pragma_editor_core::pragma_ecs::{Query, With, Without, World};
use pragma_editor_core::pragma_runtime::prelude::{Children, Name, Parent, Transform};
use pragma_editor_core::pragma_runtime::reflect::TypeRegistry;
use pragma_editor_core::{
    CommandStack, EditorRequest, Gizmo, GizmoMode, LogBuffer, LogFilter, LogLevel, PlayState,
    SelectMode, Selection, StatsHistory, addable_components, removable_components,
};
use pragma_editor_core::{SceneId, resolve};
use pragma_ui::core::geometry::Rect;
use pragma_ui::core::id::NodeId;
use pragma_ui::core::texture::ExternalTexture;
use pragma_ui::prelude::Im;
use pragma_ui::widgets::dock::{Axis, DockLayout, DockNode, TabId};
use pragma_ui::widgets::inspect::{EditPhase, PropertyPath};
use pragma_ui::widgets::list::{TreeItem, TreeModel, TreeState};
use pragma_ui::widgets::{ImWidgets, ViewportResponse, scroll_list_to_end};

use styles::{BAR_LEVELS, PanelStyles};

/// The dock tabs of the editor.
pub mod tabs {
    use pragma_ui::widgets::dock::TabId;

    /// The hierarchy.
    pub const HIERARCHY: TabId = TabId(1);
    /// The scene view.
    pub const SCENE: TabId = TabId(2);
    /// The inspector.
    pub const INSPECTOR: TabId = TabId(3);
    /// The log.
    pub const LOG: TabId = TabId(4);
    /// The stats.
    pub const STATS: TabId = TabId(5);
    /// The replay timeline.
    pub const TIMELINE: TabId = TabId(6);
}

/// A tab's title.
#[must_use]
pub fn tab_title(tab: TabId) -> String {
    match tab {
        tabs::HIERARCHY => "Hierarchy",
        tabs::SCENE => "Scene",
        tabs::INSPECTOR => "Inspector",
        tabs::LOG => "Log",
        tabs::STATS => "Stats",
        tabs::TIMELINE => "Timeline",
        _ => "?",
    }
    .to_owned()
}

/// The default docked layout: the hierarchy on the left; the scene over the log in the middle;
/// the inspector over the stats on the right.
#[must_use]
pub fn default_layout() -> DockLayout {
    DockLayout::new(DockNode::split(
        Axis::Horizontal,
        0.18,
        DockNode::tabs(&[tabs::HIERARCHY]),
        DockNode::split(
            Axis::Horizontal,
            0.62,
            DockNode::split(
                Axis::Vertical,
                0.72,
                DockNode::tabs(&[tabs::SCENE]),
                DockNode::tabs(&[tabs::LOG, tabs::TIMELINE]),
            ),
            DockNode::split(
                Axis::Vertical,
                0.66,
                DockNode::tabs(&[tabs::INSPECTOR]),
                DockNode::tabs(&[tabs::STATS]),
            ),
        ),
    ))
}

/// The open scene, for the title and the unsaved-changes warning.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileInfo {
    /// The file name, or `Untitled`.
    pub title: String,
    /// The file, if the scene has one.
    pub path: Option<PathBuf>,
    /// Edits since the last save or load.
    pub dirty: bool,
}

/// Where a dragged hierarchy row would land.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropTarget {
    /// As a child of this entity.
    Entity(SceneId),
    /// At the top level.
    Root,
}

/// A drag in the hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DragHint {
    /// The dragged entity.
    pub entity: SceneId,
    /// The drop target under the pointer, if it is a valid one.
    pub target: Option<DropTarget>,
}

/// The recorded session as the timeline shows it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TimelineInfo {
    /// Frames recorded by the running session.
    pub recording: Option<u64>,
    /// The replay of the last session: `(frames, cursor, target)`.
    pub replay: Option<(usize, usize, usize)>,
}

/// Purpose of the path strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathMode {
    /// Replace the scene.
    Open,
    /// Write the current scene.
    SaveAs,
    /// Forward a path to the host.
    Import,
}

/// What the dialog strip under the toolbar asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Dialog {
    /// No dialog.
    #[default]
    None,
    /// A path to type: open, import or save as.
    Path {
        /// What the path is for.
        mode: PathMode,
        /// The text of the field.
        text: String,
    },
    /// Unsaved changes stand in the way of another action.
    Discard(Pending),
}

/// The action a [`Dialog::Discard`] holds back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pending {
    /// A new scene.
    New,
    /// Opening a file.
    Open(PathBuf),
}

/// What a panel reads and where it queues its requests.
#[derive(Debug)]
pub struct PanelCx<'a> {
    /// The edited world (read only).
    pub world: &'a World,
    /// The world's type registry (the inspector's reflection).
    pub registry: &'a TypeRegistry,
    /// The selection.
    pub selection: &'a Selection,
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
    /// The engine's viewport texture and its size in pixels.
    pub viewport: (ExternalTexture, (u32, u32)),
    /// The open scene.
    pub file: &'a FileInfo,
    /// The recording and the replay.
    pub timeline: TimelineInfo,
    /// A hierarchy drag in progress.
    pub drag: Option<DragHint>,
    /// The last refused request, for the status line.
    pub notice: Option<&'a str>,
    /// The queue the panels push to.
    pub requests: &'a mut Vec<EditorRequest>,
}

impl PanelCx<'_> {
    /// Whether the world may be edited: not playing, and not part way through a replay.
    #[must_use]
    pub fn can_edit(&self) -> bool {
        self.play == PlayState::Editing
            && self
                .timeline
                .replay
                .is_none_or(|(_, cursor, _)| cursor == 0)
    }
}

/// The inspector's state across frames: whether a grid drag holds an edit group open, and the
/// properties whose last write the registry refused.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InspectorState {
    open: bool,
    entity: Option<SceneId>,
    errors: Vec<(PropertyPath, String)>,
    name: String,
    renaming: bool,
}

impl InspectorState {
    /// Whether a grid drag holds an edit group open.
    #[must_use]
    pub fn is_editing(&self) -> bool {
        self.open
    }

    /// Marks a refused write of `component.path` (shown on its row until the next edit of it or
    /// another selection).
    pub fn set_error(&mut self, component: &str, path: &str, error: String) {
        let p = property_path(component, path);
        self.errors.retain(|(q, _)| *q != p);
        self.errors.push((p, error));
    }

    /// The refused writes.
    #[must_use]
    pub fn errors(&self) -> &[(PropertyPath, String)] {
        &self.errors
    }
}

/// The property path of a component's field path (`pragma.Transform`, `translation.x`).
#[must_use]
pub fn property_path(component: &str, path: &str) -> PropertyPath {
    let mut p = PropertyPath::root().field(component);
    for part in path.split('.').filter(|s| !s.is_empty()) {
        let (name, rest) = part.split_once('[').map_or((part, ""), |(n, r)| (n, r));
        if !name.is_empty() {
            p = p.field(name);
        }
        for idx in rest.split('[') {
            if let Ok(i) = idx.trim_end_matches(']').parse::<u32>() {
                p = p.index(i);
            }
        }
    }
    p
}

/// The panels' own state: the dock layout, the hierarchy's expansion, the log's filter.
#[derive(Debug, Clone)]
pub struct PanelState {
    templates:
        std::collections::BTreeMap<String, pragma_editor_core::pragma_runtime::scene::SceneData>,
    /// The docks.
    pub layout: DockLayout,
    /// The hierarchy's expanded items.
    pub tree: TreeState,
    /// Items seen once (new parents start expanded).
    seen: BTreeSet<TreeItem>,
    /// The inspector.
    pub inspector: InspectorState,
    /// What the log shows (from `DEBUG` up by default).
    pub log_filter: LogFilter,
    log_seen: u64,
    follow_log: bool,
    /// The grid is drawn in the scene view (View menu).
    pub show_grid: bool,
    /// The dialog strip under the toolbar.
    pub dialog: Dialog,
    /// The last refused request (shown in the status line until the next one succeeds).
    pub notice: Option<String>,
}

impl PanelState {
    /// Add or replace a named Create menu entry. Templates are cloned only on click.
    pub fn register_template(
        &mut self,
        name: impl Into<String>,
        scene: pragma_editor_core::pragma_runtime::scene::SceneData,
    ) {
        self.templates.insert(name.into(), scene);
    }

    /// Prompt for an asset path without changing the open document.
    pub fn ask_import(&mut self) {
        self.dialog = Dialog::Path {
            mode: PathMode::Import,
            text: String::new(),
        };
    }

    /// Opens the strip that asks for a scene file to open (`open`) or to save to.
    pub fn ask_path(&mut self, open: bool, current: Option<&std::path::Path>) {
        let text = current.map_or_else(|| "scene.scene".to_owned(), |p| p.display().to_string());
        self.dialog = Dialog::Path {
            mode: if open {
                PathMode::Open
            } else {
                PathMode::SaveAs
            },
            text,
        };
    }

    /// Asks for a new scene, with the unsaved-changes warning when `dirty`.
    pub fn ask_new(&mut self, dirty: bool, requests: &mut Vec<EditorRequest>) {
        if dirty {
            self.dialog = Dialog::Discard(Pending::New);
        } else {
            requests.push(EditorRequest::NewScene { discard: false });
        }
    }

    /// Asks to save: straight to the file, or the path strip for a scene without one.
    pub fn ask_save(&mut self, path: Option<&std::path::Path>, requests: &mut Vec<EditorRequest>) {
        match path {
            Some(_) => requests.push(EditorRequest::SaveScene),
            None => self.ask_path(false, None),
        }
    }
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            templates: Default::default(),
            layout: default_layout(),
            tree: TreeState::new(),
            seen: BTreeSet::new(),
            inspector: InspectorState::default(),
            log_filter: LogFilter::at_least(LogLevel::Debug),
            log_seen: 0,
            follow_log: true,
            show_grid: true,
            dialog: Dialog::None,
            notice: None,
        }
    }
}

/// One row of the hierarchy (fully expanded): an entity at a depth.
///
/// ```
/// use pragma_editor_core::pragma_ecs::World;
/// use pragma_editor_core::pragma_runtime::prelude::{Name, Transform, set_parent};
/// use pragma_editor_panels::hierarchy_rows;
///
/// let mut world = World::new();
/// let root = world.spawn_bundle((Name::new("Root"), Transform::IDENTITY))?;
/// let child = world.spawn_bundle((Name::new("Child"), Transform::IDENTITY))?;
/// pragma_editor_core::pragma_runtime::scene::assign_scene_ids(&mut world)?;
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
    pub entity: SceneId,
    /// 0 for roots.
    pub depth: usize,
    /// Its `Name`, or `Entity <scene id>`.
    pub label: String,
    /// Its child count.
    pub children: usize,
}

/// The label of an entity: its `Name` or `Entity <scene id>`.
#[must_use]
pub fn entity_label(world: &World, entity: SceneId) -> String {
    resolve(world, entity)
        .ok()
        .and_then(|e| world.get::<Name>(e))
        .map_or_else(
            || format!("Entity {}", entity.get()),
            |n| n.as_str().to_owned(),
        )
}

/// The roots of the hierarchy: entities with a `Transform` or a `Name` and no `Parent`, in
/// entity order.
#[must_use]
pub fn hierarchy_roots(world: &World) -> Vec<SceneId> {
    let mut roots: Vec<SceneId> = Vec::new();
    if let Ok(mut q) = Query::<&SceneId, (With<Transform>, Without<Parent>)>::new()
        && let Ok(it) = q.iter(world)
    {
        roots.extend(it.copied());
    }
    if let Ok(mut q) = Query::<&SceneId, (With<Name>, Without<Transform>, Without<Parent>)>::new()
        && let Ok(it) = q.iter(world)
    {
        roots.extend(it.copied());
    }
    roots.sort_unstable();
    roots
}

fn children_of(world: &World, e: SceneId) -> Vec<SceneId> {
    resolve(world, e)
        .ok()
        .and_then(|e| world.get::<Children>(e))
        .map(|c| {
            c.as_slice()
                .iter()
                .filter_map(|&e| world.get::<SceneId>(e).copied())
                .collect()
        })
        .unwrap_or_default()
}

/// The hierarchy as rows, depth first, every parent expanded.
#[must_use]
pub fn hierarchy_rows(world: &World) -> Vec<HierarchyRow> {
    rows_where(world, &|_| true)
}

/// The rows the hierarchy tree shows: depth first, the children of expanded items only.
#[must_use]
pub fn visible_rows(world: &World, tree: &TreeState) -> Vec<HierarchyRow> {
    rows_where(world, &|e| tree.is_expanded(TreeItem(e.get())))
}

fn rows_where(world: &World, expanded: &dyn Fn(SceneId) -> bool) -> Vec<HierarchyRow> {
    let mut rows = Vec::new();
    let mut stack: Vec<(SceneId, usize)> = hierarchy_roots(world)
        .into_iter()
        .rev()
        .map(|e| (e, 0))
        .collect();
    let mut seen = std::collections::HashSet::new();
    while let Some((e, depth)) = stack.pop() {
        if !seen.insert(e) {
            continue;
        }
        let kids = children_of(world, e);
        rows.push(HierarchyRow {
            entity: e,
            depth,
            label: entity_label(world, e),
            children: kids.len(),
        });
        if expanded(e) {
            for k in kids.into_iter().rev() {
                stack.push((k, depth.saturating_add(1)));
            }
        }
    }
    rows
}

/// The world as a tree model: items are `SceneId::get`.
struct WorldTree<'a> {
    world: &'a World,
}

impl TreeModel for WorldTree<'_> {
    fn roots(&mut self, out: &mut Vec<TreeItem>) {
        out.extend(
            hierarchy_roots(self.world)
                .into_iter()
                .map(|e| TreeItem(e.get())),
        );
    }

    fn children(&mut self, item: TreeItem, out: &mut Vec<TreeItem>) {
        out.extend(
            children_of(self.world, SceneId(item.0))
                .into_iter()
                .map(|e| TreeItem(e.get())),
        );
    }

    fn has_children(&self, item: TreeItem) -> bool {
        resolve(self.world, SceneId(item.0))
            .ok()
            .and_then(|e| self.world.get::<Children>(e))
            .is_some_and(|c| !c.is_empty())
    }

    fn label(&self, item: TreeItem) -> String {
        entity_label(self.world, SceneId(item.0))
    }
}

/// The height of a hierarchy row in logical pixels (the tree widget's).
pub const TREE_ROW_HEIGHT: f32 = 20.0;

#[track_caller]
fn text(im: &mut Im<'_>, rules: &std::sync::Arc<pragma_ui::style::StyleRules>, s: &str) -> NodeId {
    let n = im.text_node();
    im.style(n, rules);
    im.text(n, s);
    n
}

/// The nodes a frame of the panels produced, for routing input and for scripts.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct DockNodes {
    /// The scene view.
    pub viewport: Option<ViewportResponse>,
    /// The hierarchy's list node and scroll offset.
    pub tree_list: Option<(NodeId, f64)>,
    /// The inspector's rows by property path (`pragma.Transform.translation`).
    pub fields: Vec<(String, NodeId)>,
    /// The toolbar's buttons by name.
    pub buttons: Vec<(&'static str, NodeId)>,
    /// The menu titles and items by text.
    pub menus: Vec<(String, NodeId)>,
    /// The dialog strip's fields and buttons by name (`path`, `ok`, `cancel`, `save`, `discard`).
    pub dialog: Vec<(&'static str, NodeId)>,
    /// The timeline's slider and buttons by name (`scrub`, `rewind`, `step`, `play`, `close`).
    pub timeline: Vec<(&'static str, NodeId)>,
    /// The inspector header's name field and buttons (`name`, `add_component`,
    /// `remove_component`).
    pub header: Vec<(&'static str, NodeId)>,
    /// The dock tabs' nodes.
    pub tabs: Vec<(TabId, NodeId)>,
    /// The docks' content rectangles by shown tab.
    pub shown: Vec<(TabId, Rect)>,
}

impl DockNodes {
    /// An inspector row's node (`pragma.Transform.translation`).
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

    /// A dialog strip node (`ok`).
    #[must_use]
    pub fn dialog(&self, name: &str) -> Option<NodeId> {
        self.dialog
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, id)| *id)
    }

    /// A timeline node (`step`).
    #[must_use]
    pub fn timeline(&self, name: &str) -> Option<NodeId> {
        self.timeline
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, id)| *id)
    }

    /// An inspector header node (`add_component`).
    #[must_use]
    pub fn header(&self, name: &str) -> Option<NodeId> {
        self.header
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, id)| *id)
    }

    /// A menu title's or item's node.
    #[must_use]
    pub fn menu(&self, text: &str) -> Option<NodeId> {
        self.menus
            .iter()
            .find(|(n, _)| n == text)
            .map(|(_, id)| *id)
    }

    /// The rectangle of a hierarchy row by index in `rows` (all expanded), given the list's rect.
    #[must_use]
    pub fn tree_row_rect(&self, list: Rect, index: usize) -> Rect {
        let scroll = self.tree_list.map_or(0.0, |t| t.1);
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let y = list.min.y + index as f32 * TREE_ROW_HEIGHT - scroll as f32;
        Rect::new(
            pragma_ui::core::geometry::Vec2::new(list.min.x, y),
            pragma_ui::core::geometry::Vec2::new(list.max.x, y + TREE_ROW_HEIGHT),
        )
    }
}

/// The hierarchy: a tree of the entities; parents start expanded; a click selects by
/// [`PanelCx::select_mode`], a double click focuses, a secondary click opens a context menu.
pub fn hierarchy(im: &mut Im<'_>, cx: &mut PanelCx<'_>, state: &mut PanelState) -> (NodeId, f64) {
    // New parents start expanded.
    for row in hierarchy_rows(cx.world) {
        let item = TreeItem(row.entity.get());
        if row.children > 0 && state.seen.insert(item) {
            state.tree.set_expanded(item, true);
        }
    }
    state.tree.selected = cx.selection.primary().map(|e| TreeItem(e.get()));
    let st = PanelStyles::of(im);
    match cx.drag {
        Some(DragHint {
            entity,
            target: Some(target),
        }) => {
            let what = entity_label(cx.world, entity);
            let to = match target {
                DropTarget::Entity(t) => format!("into {}", entity_label(cx.world, t)),
                DropTarget::Root => "to the top level".to_owned(),
            };
            text(im, &st.badge, &format!("Move {what} {to}"));
        }
        Some(DragHint { entity, .. }) => {
            let what = entity_label(cx.world, entity);
            text(
                im,
                &st.tree_text_muted,
                &format!("Moving {what}: no drop here"),
            );
        }
        // The line is always there: a line that came and went would shift the rows under a drag.
        None => {
            text(
                im,
                &st.tree_text_muted,
                "Drag a row onto another to reparent it",
            );
        }
    }
    let mut model = WorldTree { world: cx.world };
    let r = im.tree_view(&mut state.tree, &mut model);
    if let Some(item) = r.selected {
        cx.requests.push(EditorRequest::Select {
            entity: SceneId(item.0),
            mode: cx.select_mode,
        });
    }
    if r.activated.is_some() {
        cx.requests.push(EditorRequest::FocusSelection);
    }
    if let Some((item, at)) = r.context_menu {
        cx.requests.push(EditorRequest::Select {
            entity: SceneId(item.0),
            mode: SelectMode::Replace,
        });
        im.open_context_menu("hierarchy", at);
    }
    let edit = cx.can_edit();
    let selected = cx.selection.primary();
    im.context_menu("hierarchy", |im| {
        let mut item =
            |im: &mut Im<'_>, text: &str, key: Option<&str>, on: bool, req: EditorRequest| {
                if im.id(text).menu_item_with(text, key, on).clicked {
                    cx.requests.push(req);
                }
            };
        item(
            im,
            "Create empty",
            None,
            edit,
            EditorRequest::CreateEntity { parent: None },
        );
        item(
            im,
            "Create child",
            None,
            edit && selected.is_some(),
            EditorRequest::CreateEntity { parent: selected },
        );
        item(
            im,
            "Duplicate",
            Some("Ctrl+D"),
            edit && selected.is_some(),
            EditorRequest::DuplicateSelection,
        );
        item(
            im,
            "Delete",
            Some("Del"),
            edit && selected.is_some(),
            EditorRequest::DeleteSelection,
        );
        im.menu_separator();
        item(im, "Focus", Some("F"), true, EditorRequest::FocusSelection);
        item(im, "Deselect", None, true, EditorRequest::ClearSelection);
    });
    (r.list.node, r.list.scroll)
}

/// The inspector: the primary selected entity's reflected components in a property grid. A drag
/// opens an edit group at its first preview and closes it at its commit, so the whole interaction
/// undoes as one step; a refused write shows its error on the row. Returns the rows' nodes by
/// property path.
pub fn inspector(
    im: &mut Im<'_>,
    cx: &mut PanelCx<'_>,
    state: &mut InspectorState,
    header: &mut Vec<(&'static str, NodeId)>,
) -> Vec<(String, NodeId)> {
    let s = PanelStyles::of(im);
    let Some(e) = cx.selection.primary() else {
        text(im, &s.tree_text_muted, "Nothing selected");
        return Vec::new();
    };
    let Ok(handle) = resolve(cx.world, e) else {
        return Vec::new();
    };
    if state.entity != Some(e) {
        state.entity = Some(e);
        state.errors.clear();
        state.renaming = false;
    }
    let more = cx.selection.len().saturating_sub(1);
    let edit = cx.can_edit();
    let name = cx.world.get::<Name>(handle).map(|n| n.as_str().to_owned());
    im.row(|im| {
        match &name {
            Some(n) => {
                if !state.renaming {
                    n.clone_into(&mut state.name);
                }
                let r = im.id("rename").text_field(&mut state.name);
                header.push(("name", r.node));
                if r.changed {
                    state.renaming = true;
                }
                // The name is committed when the field loses the keyboard.
                if state.renaming && !r.focused {
                    state.renaming = false;
                    let new = state.name.trim().to_owned();
                    if edit && !new.is_empty() && new != *n {
                        cx.requests.push(EditorRequest::RenameEntity {
                            entity: e,
                            name: new,
                        });
                    } else {
                        n.clone_into(&mut state.name);
                    }
                }
            }
            None => {
                text(im, &s.tree_text, &entity_label(cx.world, e));
            }
        }
        text(im, &s.tree_text_muted, &format!("{}", e.get()));
        if more > 0 {
            text(im, &s.badge, &format!("+{more} selected"));
        }
    });
    im.row(|im| {
        for (key, label, names) in [
            (
                "add_component",
                "Add component",
                addable_components(cx.world, handle),
            ),
            (
                "remove_component",
                "Remove component",
                removable_components(cx.world, handle),
            ),
        ] {
            let r = im.id(key).button(label);
            header.push((key, r.node));
            if r.clicked && edit {
                let at = im
                    .ui()
                    .rect(r.node)
                    .map_or(pragma_ui::core::geometry::Vec2::new(0.0, 0.0), |b| {
                        pragma_ui::core::geometry::Vec2::new(b.min.x, b.max.y)
                    });
                im.open_context_menu(key, at);
            }
            im.context_menu(key, |im| {
                if names.is_empty() {
                    im.id("none").menu_item_with("(none)", None, false);
                }
                for n in &names {
                    if im.id(n).menu_item(&pretty(n)).clicked {
                        cx.requests.push(if key == "add_component" {
                            EditorRequest::AddComponent {
                                entity: e,
                                component: n.clone(),
                            }
                        } else {
                            EditorRequest::RemoveComponent {
                                entity: e,
                                component: n.clone(),
                            }
                        });
                    }
                }
            });
        }
    });
    let model = inspect_entity(cx.world, cx.registry, handle, &state.errors);
    let r = im.property_grid(&model.tree);
    for edit in &r.edits {
        let Some(w) = model.write_for(&edit.path, &edit.new) else {
            continue;
        };
        let p = property_path(&w.component, &w.path);
        state.errors.retain(|(q, _)| *q != p);
        match edit.phase {
            EditPhase::Preview => {
                if !state.open {
                    state.open = true;
                    cx.requests
                        .push(EditorRequest::BeginEdit(format!("Edit {}", edit.path)));
                }
                cx.requests.push(EditorRequest::SetField {
                    entity: e,
                    component: w.component,
                    path: w.path,
                    value: w.value,
                });
            }
            _ => {
                cx.requests.push(EditorRequest::SetField {
                    entity: e,
                    component: w.component,
                    path: w.path,
                    value: w.value,
                });
                if state.open {
                    state.open = false;
                    cx.requests.push(EditorRequest::EndEdit);
                }
            }
        }
    }
    r.rows.iter().map(|(p, n)| (p.to_string(), *n)).collect()
}

/// The log: the records that pass the filter in a virtualized list that follows the end while
/// it is scrolled to the end; level toggles above.
pub fn log(im: &mut Im<'_>, cx: &PanelCx<'_>, state: &mut PanelState) {
    let filter = &mut state.log_filter;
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
        im.small(&format!(
            "{} kept · {} warnings · {} errors",
            cx.log.len(),
            cx.log.count(LogLevel::Warn),
            cx.log.count(LogLevel::Error)
        ));
    });
    let records = cx.log.snapshot(filter);
    let r = im.virtual_list(records.len(), 18.0, |im, i| {
        if let Some(r) = records.get(i) {
            im.id(r.seq).row_text(&format!(
                "{:>5}  {:<14} {}",
                r.level.name(),
                r.target,
                r.message
            ));
        }
    });
    let seq = cx.log.next_seq();
    if seq != state.log_seen {
        state.log_seen = seq;
        if state.follow_log {
            scroll_list_to_end(im.ui_mut(), &r);
        }
    } else {
        state.follow_log = r.at_end();
    }
}

/// The stats: frame and phase times, entity count, a frame-time graph.
pub fn stats(im: &mut Im<'_>, cx: &PanelCx<'_>) {
    let s = PanelStyles::of(im);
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
}

/// The menu bar: File, Create (host templates), Edit (undo, redo, entities), View (grid, focus),
/// Play, Gizmo. Returns the titles' and
/// items' nodes by text.
pub fn menu_bar(
    im: &mut Im<'_>,
    cx: &mut PanelCx<'_>,
    state: &mut PanelState,
) -> Vec<(String, NodeId)> {
    let mut nodes: Vec<(String, NodeId)> = Vec::new();
    im.menu_bar(|im| {
        let edit = cx.can_edit();
        let selected = cx.selection.primary();
        let entry = |im: &mut Im<'_>,
                     text: &str,
                     key: Option<&str>,
                     enabled: bool,
                     nodes: &mut Vec<(String, NodeId)>|
         -> bool {
            let r = im.id(text).menu_item_with(text, key, enabled);
            nodes.push((text.to_owned(), r.node));
            r.clicked
        };
        im.menu("File", |im| {
            if entry(im, "New", Some("Ctrl+N"), edit, &mut nodes) {
                state.ask_new(cx.file.dirty, cx.requests);
            }
            if entry(im, "Open…", Some("Ctrl+O"), edit, &mut nodes) {
                state.ask_path(true, cx.file.path.as_deref());
            }
            if entry(im, "Import…", Some("Ctrl+I"), edit, &mut nodes) {
                state.ask_import();
            }
            im.menu_separator();
            if entry(im, "Save", Some("Ctrl+S"), edit, &mut nodes) {
                state.ask_save(cx.file.path.as_deref(), cx.requests);
            }
            if entry(im, "Save As…", Some("Ctrl+Shift+S"), edit, &mut nodes) {
                state.ask_path(false, cx.file.path.as_deref());
            }
        });
        im.menu("Create", |im| {
            if entry(im, "Empty entity", None, edit, &mut nodes) {
                cx.requests
                    .push(EditorRequest::CreateEntity { parent: None });
            }
            im.menu_separator();
            for (name, scene) in &state.templates {
                let r = im
                    .id(("template", name.as_str()))
                    .menu_item_with(name, None, edit);
                nodes.push((name.clone(), r.node));
                if r.clicked {
                    cx.requests.push(EditorRequest::Instantiate {
                        scene: scene.clone(),
                        parent: None,
                    });
                }
            }
        });
        let mut item = |im: &mut Im<'_>,
                        text: &str,
                        key: Option<&str>,
                        enabled: bool,
                        req: EditorRequest,
                        nodes: &mut Vec<(String, NodeId)>| {
            let r = im.id(text).menu_item_with(text, key, enabled);
            nodes.push((text.to_owned(), r.node));
            if r.clicked {
                cx.requests.push(req);
            }
        };
        let undo = cx.history.undo_len() > 0;
        let redo = cx.history.redo_len() > 0;
        im.menu("Edit", |im| {
            item(
                im,
                "Undo",
                Some("Ctrl+Z"),
                undo,
                EditorRequest::Undo,
                &mut nodes,
            );
            item(
                im,
                "Redo",
                Some("Ctrl+Y"),
                redo,
                EditorRequest::Redo,
                &mut nodes,
            );
            im.menu_separator();
            item(
                im,
                "Create empty",
                None,
                edit,
                EditorRequest::CreateEntity { parent: None },
                &mut nodes,
            );
            item(
                im,
                "Create child",
                None,
                edit && selected.is_some(),
                EditorRequest::CreateEntity { parent: selected },
                &mut nodes,
            );
            item(
                im,
                "Duplicate",
                Some("Ctrl+D"),
                edit && selected.is_some(),
                EditorRequest::DuplicateSelection,
                &mut nodes,
            );
            item(
                im,
                "Delete",
                Some("Del"),
                edit && selected.is_some(),
                EditorRequest::DeleteSelection,
                &mut nodes,
            );
            im.menu_separator();
            item(
                im,
                "Deselect",
                Some("Esc"),
                true,
                EditorRequest::ClearSelection,
                &mut nodes,
            );
        });
        im.menu("View", |im| {
            let r = im.menu_check("Show grid", &mut state.show_grid);
            nodes.push(("Show grid".to_owned(), r.node));
            item(
                im,
                "Focus selection",
                Some("F"),
                true,
                EditorRequest::FocusSelection,
                &mut nodes,
            );
        });
        im.menu("Play", |im| {
            item(
                im,
                "Play",
                None,
                cx.play != PlayState::Playing,
                EditorRequest::Play,
                &mut nodes,
            );
            item(
                im,
                "Pause",
                None,
                cx.play == PlayState::Playing,
                EditorRequest::Pause,
                &mut nodes,
            );
            item(im, "Step", None, true, EditorRequest::Step(1), &mut nodes);
            item(
                im,
                "Stop",
                None,
                cx.play != PlayState::Editing,
                EditorRequest::Stop,
                &mut nodes,
            );
        });
        im.menu("Gizmo", |im| {
            let translate = EditorRequest::SetGizmoMode(GizmoMode::Translate);
            let rotate = EditorRequest::SetGizmoMode(GizmoMode::Rotate);
            item(im, "Move", Some("W"), true, translate, &mut nodes);
            item(im, "Rotate", Some("E"), true, rotate, &mut nodes);
        });
        if let Some(bar) = im.parent() {
            let mut n = im.ui().tree().first_child(bar);
            for name in ["File", "Create", "Edit", "View", "Play", "Gizmo"] {
                let Some(c) = n else { break };
                nodes.push((name.to_owned(), c));
                n = im.ui().tree().next_sibling(c);
            }
        }
    });
    nodes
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
        let mut button = |im: &mut Im<'_>, name: &'static str, label: &str, req: EditorRequest| {
            let r = im.id(name).button(label);
            nodes.push((name, r.node));
            if r.clicked {
                cx.requests.push(req);
            }
        };
        button(im, "play", play_label, play_req);
        button(im, "step", "Step", EditorRequest::Step(1));
        button(im, "stop", "Stop", EditorRequest::Stop);
        let state = match cx.play {
            PlayState::Editing => "editing",
            PlayState::Playing => "playing",
            _ => "paused",
        };
        text(im, &s.badge, state);
        text(
            im,
            &s.tree_text,
            &format!("{}{}", cx.file.title, if cx.file.dirty { " •" } else { "" }),
        );
        let undo = cx
            .history
            .undo_label()
            .map_or_else(|| "Undo".to_owned(), |l| format!("Undo {l}"));
        button(im, "undo", &undo, EditorRequest::Undo);
        button(im, "redo", "Redo", EditorRequest::Redo);
        let (mode, next) = match cx.gizmo.mode {
            GizmoMode::Translate => ("Move (W)", GizmoMode::Rotate),
            _ => ("Rotate (E)", GizmoMode::Translate),
        };
        button(im, "mode", mode, EditorRequest::SetGizmoMode(next));
        button(im, "focus", "Focus (F)", EditorRequest::FocusSelection);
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

/// The dialog strip under the toolbar: a path to type for open / import / save as, or the warning about
/// unsaved changes. Returns its fields' and buttons' nodes by name.
pub fn dialog_strip(
    im: &mut Im<'_>,
    cx: &mut PanelCx<'_>,
    state: &mut PanelState,
) -> Vec<(&'static str, NodeId)> {
    let s = PanelStyles::of(im);
    let mut nodes: Vec<(&'static str, NodeId)> = Vec::new();
    let mut dialog = std::mem::take(&mut state.dialog);
    let mut next: Option<Dialog> = None;
    match &mut dialog {
        Dialog::None => {}
        Dialog::Path { mode, text: path } => {
            let bar = im.node();
            im.style(bar, &s.toolbar);
            im.children(bar, |im| {
                text(
                    im,
                    &s.tree_text,
                    match mode {
                        PathMode::Open => "Open scene:",
                        PathMode::SaveAs => "Save scene as:",
                        PathMode::Import => "Import asset:",
                    },
                );
                let field = im.id("path").text_field(path);
                nodes.push(("path", field.node));
                let ok = im.id("ok").button(match mode {
                    PathMode::Open => "Open",
                    PathMode::SaveAs => "Save",
                    PathMode::Import => "Import",
                });
                nodes.push(("ok", ok.node));
                let cancel = im.id("cancel").button("Cancel");
                nodes.push(("cancel", cancel.node));
                let target = PathBuf::from(path.trim());
                if ok.clicked && !path.trim().is_empty() {
                    if *mode == PathMode::Import {
                        cx.requests.push(EditorRequest::Import(target));
                        next = Some(Dialog::None);
                    } else if *mode == PathMode::Open && cx.file.dirty {
                        next = Some(Dialog::Discard(Pending::Open(target)));
                    } else if *mode == PathMode::Open {
                        cx.requests.push(EditorRequest::OpenScene {
                            path: target,
                            discard: false,
                        });
                        next = Some(Dialog::None);
                    } else {
                        cx.requests.push(EditorRequest::SaveSceneAs(target));
                        next = Some(Dialog::None);
                    }
                }
                if cancel.clicked {
                    next = Some(Dialog::None);
                }
            });
        }
        Dialog::Discard(pending) => {
            let bar = im.node();
            im.style(bar, &s.toolbar);
            im.children(bar, |im| {
                text(
                    im,
                    &s.tree_text,
                    &format!("{} has unsaved changes.", cx.file.title),
                );
                let request = |discard: bool| match &*pending {
                    Pending::New => EditorRequest::NewScene { discard },
                    Pending::Open(path) => EditorRequest::OpenScene {
                        path: path.clone(),
                        discard,
                    },
                };
                if cx.file.path.is_some() {
                    let save = im.id("save").button("Save and continue");
                    nodes.push(("save", save.node));
                    if save.clicked {
                        cx.requests.push(EditorRequest::SaveScene);
                        cx.requests.push(request(false));
                        next = Some(Dialog::None);
                    }
                }
                let discard = im.id("discard").button("Discard changes");
                nodes.push(("discard", discard.node));
                if discard.clicked {
                    cx.requests.push(request(true));
                    next = Some(Dialog::None);
                }
                let cancel = im.id("cancel").button("Cancel");
                nodes.push(("cancel", cancel.node));
                if cancel.clicked {
                    next = Some(Dialog::None);
                }
            });
        }
    }
    state.dialog = next.unwrap_or(dialog);
    if let Some(n) = cx.notice {
        text(im, &s.error, n);
    }
    nodes
}

/// The timeline: while a session runs, its frame count; afterwards a slider over the recorded
/// frames with rewind, step, play / pause and close. The runner replays the frames
/// (`Editor::next_replay_input`). Returns the nodes by name.
pub fn timeline(im: &mut Im<'_>, cx: &mut PanelCx<'_>) -> Vec<(&'static str, NodeId)> {
    let s = PanelStyles::of(im);
    let mut nodes: Vec<(&'static str, NodeId)> = Vec::new();
    if let Some(n) = cx.timeline.recording {
        text(im, &s.badge, &format!("recording · {n} frames"));
        text(
            im,
            &s.tree_text_muted,
            "Stop the simulation to scrub through the recorded frames.",
        );
        return nodes;
    }
    let Some((len, cursor, target)) = cx.timeline.replay else {
        text(
            im,
            &s.tree_text_muted,
            "Nothing recorded: press Play, then Stop.",
        );
        return nodes;
    };
    let running = cursor < target;
    text(
        im,
        &s.mono,
        &format!(
            "frame {cursor} / {len}{}",
            if running {
                format!(" · going to {target}")
            } else {
                String::new()
            }
        ),
    );
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    {
        let mut at = target as f32;
        let r = im
            .id("scrub")
            .slider("", &mut at, 0.0..=(len as f32).max(1.0));
        nodes.push(("scrub", r.node));
        if r.changed {
            cx.requests
                .push(EditorRequest::TimelineSeek(at.round().max(0.0) as usize));
        }
    }
    im.row(|im| {
        let mut button = |im: &mut Im<'_>, name: &'static str, label: &str, req: EditorRequest| {
            let r = im.id(name).button(label);
            nodes.push((name, r.node));
            if r.clicked {
                cx.requests.push(req);
            }
        };
        button(im, "rewind", "Rewind", EditorRequest::TimelineRewind);
        button(im, "step", "Step", EditorRequest::TimelineStep(1));
        if running {
            button(im, "play", "Pause", EditorRequest::TimelinePause);
        } else {
            button(im, "play", "Play", EditorRequest::TimelineSeek(len));
        }
        button(im, "close", "Close", EditorRequest::TimelineClose);
    });
    text(
        im,
        &s.tree_text_muted,
        "Editing resumes at frame 0; Close puts the world back to the start.",
    );
    nodes
}

/// Marks a UI whose widget theme the editor set.
#[derive(Debug)]
struct CompactTheme;

/// The editor's widget theme: the default dark theme, denser.
#[must_use]
pub fn compact_theme() -> pragma_ui::widgets::Theme {
    let mut t = pragma_ui::widgets::Theme::dark();
    t.field_width = 200.0;
    // The name column holds the longest field labels ("Linear damping") and the slider's track
    // plus its number and unit fit the value column of a docked inspector (DECISIONS.md #19).
    t.property_name_width = 132.0;
    t.slider_width = 84.0;
    t.widget_padding_x = 8.0;
    t.spacing = 5.0;
    t
}

/// The editor's UI: the menu bar, the toolbar and the docks. Call it at the top level of a UI
/// frame (it builds the application root that holds menus and popups).
pub fn dock(im: &mut Im<'_>, cx: &mut PanelCx<'_>, state: &mut PanelState) -> DockNodes {
    let mut nodes = DockNodes::default();
    if im.ui().resource::<CompactTheme>().is_none() {
        pragma_ui::widgets::set_theme(im.ui_mut(), &compact_theme());
        im.ui_mut().insert_resource(CompactTheme);
    }
    im.app_root(|im| {
        nodes.menus = menu_bar(im, cx, state);
        nodes.buttons = toolbar(im, cx);
        nodes.dialog = dialog_strip(im, cx, state);
        let mut layout = std::mem::replace(&mut state.layout, DockLayout::new(DockNode::tabs(&[])));
        let r = im.dock(&mut layout, &tab_title, |im, tab| match tab {
            tabs::HIERARCHY => nodes.tree_list = Some(hierarchy(im, cx, state)),
            tabs::SCENE => {
                let (texture, size) = cx.viewport;
                nodes.viewport = Some(im.viewport(texture, size));
            }
            tabs::INSPECTOR => {
                nodes.fields = inspector(im, cx, &mut state.inspector, &mut nodes.header);
            }
            tabs::LOG => log(im, cx, state),
            tabs::STATS => stats(im, cx),
            tabs::TIMELINE => nodes.timeline = timeline(im, cx),
            _ => {}
        });
        state.layout = layout;
        nodes.tabs = r.tab_nodes;
        nodes.shown = r.shown;
    });
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;
    use pragma_editor_core::pragma_runtime::prelude::set_parent;
    use pragma_ui::widgets::inspect::PathSegment;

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
        pragma_editor_core::pragma_runtime::scene::assign_scene_ids(&mut w).unwrap();
        let [a, a1, a11, a2, b, named_only] =
            [a, a1, a11, a2, b, named_only].map(|e| *w.get::<SceneId>(e).unwrap());
        let rows = hierarchy_rows(&w);
        let got: Vec<_> = rows.iter().map(|r| (r.entity, r.depth)).collect();
        assert_eq!(
            got,
            [(a, 0), (a1, 1), (a11, 2), (a2, 1), (b, 0), (named_only, 0)]
        );
        assert_eq!(rows[1].label, format!("Entity {}", a1.get()));
        assert_eq!(rows[0].children, 2);
    }

    #[test]
    fn property_paths_round_trip() {
        for (c, p) in [
            ("pragma.Transform", "translation"),
            ("game.Light", "materials[2].color"),
            ("pragma.Name", ""),
            ("game.Grid", "cells[1][3]"),
        ] {
            let pp = property_path(c, p);
            assert_eq!(
                split_path(&pp),
                Some((c.to_owned(), p.to_owned())),
                "{pp:?}"
            );
        }
        assert!(matches!(
            property_path("x", "a").0.last(),
            Some(PathSegment::Field(f)) if f == "a"
        ));
    }
}
