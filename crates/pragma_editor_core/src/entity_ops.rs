//! Commands over entities and components: create, delete, duplicate, reparent, add and remove a
//! component (DECISIONS.md #16).
//!
//! History stores scene ids. Only world operations need ECS handles.

use crate::command::{decode_refs, encode_refs};
use crate::resolve;
use std::any::Any;
use std::collections::BTreeSet;

use pragma_ecs::{Entity, World};
use pragma_math::Vec3;
use pragma_runtime::prelude::{Children, GlobalTransform, Name, Parent, Transform};
use pragma_runtime::reflect::{PrimitiveKind, TypeInfo, TypeKind, TypeRegistry, Value};
use pragma_runtime::scene::{
    Capture, DANGLING, LoadMode, SCENE_ID_NAME, SceneData, SceneId, assign_scene_ids, capture,
    instantiate, with_descendants,
};
use pragma_runtime::transform::{despawn_recursive, remove_parent, set_parent};

use crate::{CommandCx, EditorCommand, EditorError};

fn ecs(e: impl std::fmt::Display) -> EditorError {
    EditorError::Ecs(e.to_string())
}

/// The entities of `roots` that are not below another of them, in the order given.
fn top_level(world: &World, roots: &[Entity]) -> Vec<Entity> {
    let set: BTreeSet<Entity> = roots.iter().copied().collect();
    let mut out = Vec::new();
    for &r in roots {
        let mut up = world.get::<Parent>(r).map(Parent::get);
        let mut below = false;
        // The hierarchy is acyclic and bounded, the walk ends at a root.
        while let Some(p) = up {
            if set.contains(&p) {
                below = true;
                break;
            }
            up = world.get::<Parent>(p).map(Parent::get);
        }
        if !below && !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

/// `child` under `parent` at `index` among the children (the end when `index` is past it).
fn insert_child_at(
    world: &mut World,
    child: Entity,
    parent: Entity,
    index: usize,
) -> Result<(), EditorError> {
    set_parent(world, child, parent).map_err(ecs)?;
    let tail: Vec<Entity> = world
        .get::<Children>(parent)
        .map(|c| {
            c.as_slice()
                .iter()
                .copied()
                .skip(index)
                .filter(|&e| e != child)
                .collect()
        })
        .unwrap_or_default();
    // `set_parent` appends, so the later siblings go behind the child again, in order.
    for &t in &tail {
        remove_parent(world, t).map_err(ecs)?;
        set_parent(world, t, parent).map_err(ecs)?;
    }
    Ok(())
}

/// The world transform of `entity`, composed from the local transforms up its parent chain (it
/// does not rely on the propagation having run). `None` for an entity without a `Transform`, or
/// a chain with a shear.
fn world_of(world: &World, entity: Entity) -> Option<Transform> {
    let mut chain = vec![entity];
    let mut up = world.get::<Parent>(entity).map(Parent::get);
    while let Some(p) = up {
        // The hierarchy is acyclic and its depth bounded: the walk ends.
        chain.push(p);
        up = world.get::<Parent>(p).map(Parent::get);
    }
    let mut g = GlobalTransform::IDENTITY;
    for &e in chain.iter().rev() {
        if let Some(t) = world.get::<Transform>(e) {
            g = g.mul_transform(*t);
        }
    }
    world.get::<Transform>(entity)?;
    g.to_transform()
}

/// The local transform that keeps `child`'s world transform under `parent` (`None`: at the top
/// level). Exact for a uniform parent scale; with a non-uniform one and a rotated child the
/// scale is the component-wise ratio.
fn local_keeping_world(world: &World, child: Entity, parent: Option<Entity>) -> Option<Transform> {
    let c = world_of(world, child)?;
    let Some(parent) = parent else {
        return Some(c);
    };
    let p = world_of(world, parent)?;
    let inv = p.rotation.inverse();
    let d = inv.mul_vec3(c.translation - p.translation);
    let div = |a: Vec3, b: Vec3| Vec3::new(a.x / b.x, a.y / b.y, a.z / b.z);
    Some(Transform {
        translation: div(d, p.scale),
        rotation: inv.mul_quat(c.rotation),
        scale: div(c.scale, p.scale),
    })
}

/// Captured scene data and attachment points for the top-level entities.
#[derive(Debug, Clone)]
struct Subtree {
    scene: SceneData,
    links: Vec<BoundaryLinks>,
    fresh: bool,
    roots: Vec<(u64, Option<SceneId>, usize)>,
}

/// Entity slots in reflection traversal order. Only references across the
/// boundary are patched, preserving other fields on the surviving owner.
#[derive(Debug, Clone)]
struct BoundaryLinks {
    owner: SceneId,
    component: String,
    slots: Vec<(usize, SceneId)>,
}

fn id_of(w: &World, e: Entity) -> Result<SceneId, EditorError> {
    w.get::<SceneId>(e)
        .copied()
        .ok_or(EditorError::MissingEntity(e))
}

// A recursive or unfamiliar shape must still be inspected. Bound the total
// metadata walk per registration, including repeated nested fields.
fn may_reference_entity(info: TypeInfo, budget: &mut usize) -> bool {
    let Some(left) = budget.checked_sub(1) else {
        return true;
    };
    *budget = left;
    match info.kind() {
        TypeKind::Primitive(kind) => matches!(kind, PrimitiveKind::Entity),
        TypeKind::Struct { fields, .. } => {
            fields.iter().any(|f| may_reference_entity(f.ty(), budget))
        }
        TypeKind::Enum { variants } => variants.iter().any(|v| {
            v.fields()
                .iter()
                .any(|f| may_reference_entity(f.ty(), budget))
        }),
        TypeKind::List { item } => may_reference_entity(item(), budget),
        TypeKind::Option { some } => may_reference_entity(some(), budget),
        _ => true,
    }
}

impl Subtree {
    fn capture(world: &mut World, ids: &[SceneId]) -> Result<Self, EditorError> {
        let roots = ids
            .iter()
            .map(|&id| resolve(world, id))
            .collect::<Result<Vec<_>, _>>()?;
        let tops = top_level(world, &roots);
        // Scene ids on the entities map the scene's ids back to entities.
        assign_scene_ids(world).map_err(ecs)?;
        let all = with_descendants(world, &tops).map_err(ecs)?;
        let types = TypeRegistry::from_world(world);
        let captured = capture(world, &types, Capture::Entities(&all)).map_err(ecs)?;
        let roots = tops
            .iter()
            .filter_map(|&t| {
                let id = world.get::<SceneId>(t)?.get();
                let parent = world.get::<Parent>(t).map(Parent::get);
                let index = parent
                    .and_then(|p| world.get::<Children>(p))
                    .and_then(|c| c.as_slice().iter().position(|&e| e == t))
                    .unwrap_or(0);
                Some((
                    id,
                    parent.and_then(|e| world.get::<SceneId>(e).copied()),
                    index,
                ))
            })
            .collect();
        Ok(Self {
            scene: captured.scene,
            links: Vec::new(),
            fresh: false,
            roots,
        })
    }

    // Runtime subset capture omits references across its boundary. Keep just the
    // affected writable components, encoding their targets like scene data.
    fn save_links(&mut self, w: &World) -> Result<(), EditorError> {
        self.links.clear();
        let types = TypeRegistry::from_world(w);
        let candidates: BTreeSet<_> = types
            .iter()
            .filter(|r| {
                r.is_component()
                    && !r.info().is_read_only()
                    && may_reference_entity(*r.info(), &mut 64)
            })
            .map(|r| r.name())
            .collect();
        if candidates.is_empty() {
            return Ok(());
        }
        let inside: BTreeSet<_> = self.scene.entities.iter().map(|e| SceneId(e.id)).collect();
        for e in pragma_runtime::scene::all_entities(w).map_err(ecs)? {
            let owner = id_of(w, e)?;
            for reg in types
                .components_of(w, e)
                .filter(|r| candidates.contains(r.name()))
            {
                let mut value = types.reflect(w, e, reg.name())?.to_value();
                let mut slots = Vec::new();
                let mut index = 0usize;
                pragma_runtime::scene::map_entities(&mut value, &mut |target| {
                    if let Some(id) = w.get::<SceneId>(target)
                        && inside.contains(id) != inside.contains(&owner)
                    {
                        slots.push((index, *id));
                    }
                    index = index.saturating_add(1);
                    target
                });
                if !slots.is_empty() {
                    self.links.push(BoundaryLinks {
                        owner,
                        component: reg.name().to_owned(),
                        slots,
                    });
                }
            }
        }
        Ok(())
    }

    fn top(&self) -> Vec<SceneId> {
        self.roots.iter().map(|r| SceneId(r.0)).collect()
    }

    fn spawn(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let types = TypeRegistry::from_world(cx.world);
        let mode = if self.fresh {
            LoadMode::Fresh
        } else {
            LoadMode::Preserve
        };
        // Detect missing attachment points before adding any entities.
        for (_, parent, _) in &self.roots {
            if let Some(id) = parent {
                resolve(cx.world, *id)?;
            }
        }
        let loaded = instantiate(cx.world, &types, &self.scene, mode).map_err(ecs)?;
        for w in &loaded.warnings {
            tracing::warn!(target: "pragma_editor", "{w}");
        }
        self.roots.sort_by_key(|r| (r.1, r.2));
        for (id, parent, index) in &mut self.roots {
            let child = loaded
                .entity(*id)
                .ok_or(EditorError::MissingSceneId(SceneId(*id)))?;
            *id = id_of(cx.world, child)?.get();
            if let Some(p) = parent {
                insert_child_at(cx.world, child, resolve(cx.world, *p)?, *index)?;
            }
        }
        for link in &self.links {
            let Ok(owner) = resolve(cx.world, link.owner) else {
                continue;
            };
            let Ok(component) = types.reflect(cx.world, owner, &link.component) else {
                continue;
            };
            let mut value = component.to_value();
            let mut index = 0usize;
            let mut slots = link.slots.iter().peekable();
            pragma_runtime::scene::map_entities(&mut value, &mut |current| {
                let slot = index;
                index = index.saturating_add(1);
                if let Some(&&(_, id)) = slots.peek().filter(|entry| entry.0 == slot) {
                    slots.next();
                    return resolve(cx.world, id).unwrap_or(DANGLING);
                }
                current
            });
            types.insert_component(cx.world, owner, &link.component, &value)?;
        }
        if self.fresh {
            self.refresh(cx.world)?;
        }
        Ok(())
    }

    fn despawn(&self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        for id in self.top() {
            despawn_recursive(cx.world, resolve(cx.world, id)?).map_err(ecs)?;
        }
        Ok(())
    }

    /// Records the current state of the live subtree as the scene to bring back.
    fn refresh(&mut self, world: &mut World) -> Result<(), EditorError> {
        let tops = self.top();
        if tops.is_empty() {
            return Ok(());
        }
        *self = Self::capture(world, &tops)?;
        Ok(())
    }
}

/// Creates an empty entity (a `Name` and an identity `Transform`), optionally under a parent.
///
/// ```
/// use pragma_editor_core::{CommandCx, CommandStack, CreateEntity};
/// use pragma_editor_core::pragma_runtime::prelude::{Name, Transform, TypeRegistry};
/// use pragma_ecs::World;
///
/// let mut world = World::new();
/// TypeRegistry::update(&mut world, |r| { r.register_component::<Transform>() })?;
/// let mut stack = CommandStack::default();
/// let mut cx = CommandCx::new(&mut world);
/// let cmd = CreateEntity::new("Crate", None);
/// stack.execute(Box::new(cmd), &mut cx)?;
/// stack.undo(&mut cx)?;
/// stack.redo(&mut cx)?; // same scene id
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone)]
pub struct CreateEntity {
    name: String,
    parent: Option<SceneId>,
    entity: Option<SceneId>,
    saved: Option<Subtree>,
}

impl CreateEntity {
    /// An entity called `name` under `parent`.
    #[must_use]
    pub fn new(name: impl Into<String>, parent: Option<SceneId>) -> Self {
        Self {
            name: name.into(),
            parent,
            entity: None,
            saved: None,
        }
    }

    /// The entity, once created.
    #[must_use]
    pub fn entity(&self) -> Option<SceneId> {
        self.entity
    }
}

impl EditorCommand for CreateEntity {
    fn label(&self) -> String {
        format!("Create {}", self.name)
    }

    fn apply(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        if let Some(tree) = &mut self.saved {
            return tree.spawn(cx);
        }
        let parent = self.parent.map(|id| resolve(cx.world, id)).transpose()?;
        let e = pragma_runtime::scene::spawn_scene_entity(cx.world).map_err(ecs)?;
        let initialize = |world: &mut World| -> Result<(), EditorError> {
            world.insert(e, Name::new(self.name.clone()))?;
            world.insert(e, Transform::IDENTITY)?;
            if let Some(p) = parent {
                set_parent(world, e, p).map_err(ecs)?;
            }
            Ok(())
        };
        if let Err(err) = initialize(cx.world) {
            let _ = pragma_runtime::scene::despawn_scene_entity(cx.world, e);
            return Err(err);
        }
        self.entity = Some(id_of(cx.world, e)?);
        Ok(())
    }
    fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let id = self.entity.ok_or(EditorError::NothingTo("revert"))?;
        let tree = Subtree::capture(cx.world, &[id])?;
        tree.despawn(cx)?;
        self.saved = Some(tree);
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Deletes entities with all their descendants; undo brings them back (with original ids, see the
/// module documentation).
#[derive(Debug, Clone)]
pub struct DeleteEntities {
    selected: Vec<SceneId>,
    tree: Subtree,
    label: String,
}

impl DeleteEntities {
    /// Original selection for undo.
    #[must_use]
    pub fn selection(&self) -> &[SceneId] {
        &self.selected
    }
    /// Captures `roots` and their descendants (the world is given scene ids first).
    ///
    /// # Errors
    ///
    /// [`EditorError::MissingSceneId`] and the capture's errors.
    pub fn new(world: &mut World, roots: &[SceneId]) -> Result<Self, EditorError> {
        let tree = Subtree::capture(world, roots)?;
        let n = tree.scene.entities.len();
        Ok(Self {
            selected: roots.to_vec(),
            label: if n == 1 {
                "Delete entity".to_owned()
            } else {
                format!("Delete {n} entities")
            },
            tree,
        })
    }
}

impl EditorCommand for DeleteEntities {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn apply(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        // What the entities are now (edits may have come and gone since the capture).
        self.tree.refresh(cx.world)?;
        self.tree.save_links(cx.world)?;
        self.tree.despawn(cx)
    }

    fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        self.tree.spawn(cx)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Inserts a scene with fresh ids. Redo preserves those ids.
#[derive(Debug, Clone)]
pub struct Instantiate {
    tree: Subtree,
}

impl Instantiate {
    /// Append the roots under `parent` or to the world.
    ///
    /// # Errors
    /// Rejects empty or invalid scenes before touching the world.
    pub fn new(scene: SceneData, parent: Option<SceneId>) -> Result<Self, EditorError> {
        scene.validate().map_err(ecs)?;
        if scene.entities.is_empty() {
            return Err(EditorError::NothingTo("instantiate"));
        }
        let children: BTreeSet<_> = scene
            .entities
            .iter()
            .flat_map(|e| e.children.iter().copied())
            .collect();
        let roots = scene
            .entities
            .iter()
            .filter(|e| !children.contains(&e.id))
            .map(|e| (e.id, parent, usize::MAX))
            .collect();
        Ok(Self {
            tree: Subtree {
                scene,
                roots,
                fresh: true,
                links: Vec::new(),
            },
        })
    }

    /// All inserted ids after application, including descendants.
    #[must_use]
    pub fn inserted(&self) -> Vec<SceneId> {
        if self.tree.fresh {
            return Vec::new();
        }
        self.tree
            .scene
            .entities
            .iter()
            .map(|e| SceneId(e.id))
            .collect()
    }
}

impl EditorCommand for Instantiate {
    fn label(&self) -> String {
        "Instantiate".to_owned()
    }
    fn apply(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        self.tree.spawn(cx)
    }
    fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        self.tree.despawn(cx)
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Duplicates entities with their descendants; each copy goes right after its original and its
/// name gets " (copy)". Undo removes the copies.
#[derive(Debug, Clone)]
pub struct DuplicateEntities {
    tree: Subtree,
    present: bool,
}

impl DuplicateEntities {
    /// Captures `roots` and their descendants as the template of the copies.
    ///
    /// # Errors
    ///
    /// [`EditorError::MissingSceneId`] and the capture's errors.
    pub fn new(world: &mut World, roots: &[SceneId]) -> Result<Self, EditorError> {
        let mut tree = Subtree::capture(world, roots)?;
        // The copies start where the originals are: the template's entities are not live.
        let top_ids: Vec<u64> = tree.roots.iter().map(|r| r.0).collect();
        // Earlier copies shift each subsequent sibling one slot to the right.
        tree.roots.sort_by_key(|r| (r.1, r.2));
        let mut previous = None;
        let mut offset = 0usize;
        for (_, parent, index) in &mut tree.roots {
            if *parent != previous {
                offset = 0;
                previous = *parent;
            }
            offset = offset.saturating_add(1);
            *index = index.saturating_add(offset);
        }
        for e in &mut tree.scene.entities {
            if top_ids.contains(&e.id) {
                for c in &mut e.components {
                    if c.name == crate::NAME
                        && let Value::String(s) = &mut c.value
                    {
                        s.push_str(" (copy)");
                    }
                }
            }
        }
        tree.fresh = true;
        Ok(Self {
            tree,
            present: false,
        })
    }

    /// The top-level copies, once made.
    #[must_use]
    pub fn copies(&self) -> Vec<SceneId> {
        if !self.present {
            return Vec::new();
        }
        self.tree.top()
    }
}

impl EditorCommand for DuplicateEntities {
    fn label(&self) -> String {
        if self.tree.roots.len() == 1 {
            "Duplicate entity".to_owned()
        } else {
            format!("Duplicate {} entities", self.tree.roots.len())
        }
    }

    fn apply(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        self.tree.spawn(cx)?;
        self.present = true;
        Ok(())
    }

    fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        self.tree.despawn(cx)?;
        self.present = false;
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Moves an entity under another one (or to the top level).
///
/// The entity keeps its world transform: its local transform is recomputed for the new parent
/// (DECISIONS.md #16). Undo puts the parent, the position among its siblings and the local
/// transform back.
#[derive(Debug, Clone)]
pub struct Reparent {
    entity: SceneId,
    parent: Option<SceneId>,
    index: Option<usize>,
    old: Option<(Option<SceneId>, usize, Option<Transform>)>,
}

impl Reparent {
    /// Moves `entity` under `parent` (`None`: a root), at the end of its children, or at
    /// `index` when given.
    #[must_use]
    pub fn new(entity: SceneId, parent: Option<SceneId>, index: Option<usize>) -> Self {
        Self {
            entity,
            parent,
            index,
            old: None,
        }
    }
}

impl EditorCommand for Reparent {
    fn label(&self) -> String {
        "Reparent".to_owned()
    }

    fn apply(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let w = &mut *cx.world;
        let entity = resolve(w, self.entity)?;
        let parent = self.parent.map(|id| resolve(w, id)).transpose()?;
        let old_local = w.get::<Transform>(entity).copied();
        let kept = local_keeping_world(w, entity, parent);
        let old_parent = w.get::<Parent>(entity).map(Parent::get);
        let old_parent_id = old_parent.map(|e| id_of(w, e)).transpose()?;
        let old_index = old_parent
            .and_then(|p| w.get::<Children>(p))
            .and_then(|c| c.as_slice().iter().position(|&e| e == entity))
            .unwrap_or(0);
        match parent {
            Some(p) => {
                set_parent(w, entity, p).map_err(ecs)?;
                if let Some(i) = self.index {
                    insert_child_at(w, entity, p, i)?;
                }
            }
            None => remove_parent(w, entity).map_err(ecs)?,
        }
        if let Some(t) = kept
            && let Some(slot) = w.get_mut::<Transform>(entity)
        {
            *slot = t;
        }
        if self.old.is_none() {
            self.old = Some((old_parent_id, old_index, old_local));
        }
        Ok(())
    }

    fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let entity = resolve(cx.world, self.entity)?;
        let (parent, index, local) = self.old.ok_or(EditorError::NothingTo("revert"))?;
        match parent {
            Some(p) => insert_child_at(cx.world, entity, resolve(cx.world, p)?, index)?,
            None => remove_parent(cx.world, entity).map_err(ecs)?,
        }
        if let Some(t) = local
            && let Some(slot) = cx.world.get_mut::<Transform>(entity)
        {
            *slot = t;
        }
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The value a new component of type `info` starts with: zeros, empty strings and lists, `None`,
/// the first variant of an enum, an identity rotation, numbers clamped into their range.
///
/// ```
/// use pragma_editor_core::default_value;
/// use pragma_editor_core::pragma_runtime::prelude::{Reflect, Transform, Value};
///
/// let v = default_value(Transform::type_info());
/// assert!(matches!(v, Value::Struct(_)));
/// ```
#[must_use]
pub fn default_value(info: TypeInfo) -> Value {
    default_of(info, 0)
}

fn default_of(info: TypeInfo, depth: usize) -> Value {
    // Types cannot nest forever: a recursive type ends in an empty list or a `None`.
    if depth > 16 {
        return Value::Struct(Vec::new());
    }
    if info.name() == "math.Quat" {
        return crate::quat_value(pragma_math::Quat::IDENTITY);
    }
    match info.kind() {
        TypeKind::Primitive(p) => match p {
            PrimitiveKind::Bool => Value::Bool(false),
            PrimitiveKind::I8
            | PrimitiveKind::I16
            | PrimitiveKind::I32
            | PrimitiveKind::I64
            | PrimitiveKind::Isize => Value::I64(0),
            PrimitiveKind::U8
            | PrimitiveKind::U16
            | PrimitiveKind::U32
            | PrimitiveKind::U64
            | PrimitiveKind::Usize => Value::U64(0),
            PrimitiveKind::F32 => Value::F32(0.0),
            PrimitiveKind::F64 => Value::F64(0.0),
            PrimitiveKind::String => Value::String(String::new()),
            PrimitiveKind::Entity => Value::Entity(DANGLING),
            _ => Value::Bool(false),
        },
        TypeKind::Struct { fields, .. } => Value::Struct(
            fields
                .iter()
                .map(|f| {
                    let mut v = default_of(f.ty(), depth.saturating_add(1));
                    if let Some((lo, hi)) = f.meta().range() {
                        v = clamp_number(v, lo, hi);
                    }
                    (f.name().to_owned(), v)
                })
                .collect(),
        ),
        TypeKind::Enum { variants } => match variants.first() {
            Some(v) => Value::Enum {
                variant: v.name().to_owned(),
                fields: v
                    .fields()
                    .iter()
                    .map(|f| {
                        (
                            f.name().to_owned(),
                            default_of(f.ty(), depth.saturating_add(1)),
                        )
                    })
                    .collect(),
            },
            None => Value::Struct(Vec::new()),
        },
        TypeKind::List { .. } => Value::List(Vec::new()),
        TypeKind::Option { .. } => Value::Option(None),
        _ => Value::Struct(Vec::new()),
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
fn clamp_number(v: Value, lo: f64, hi: f64) -> Value {
    match v {
        Value::F32(x) => Value::F32(f64::from(x).clamp(lo, hi) as f32),
        Value::F64(x) => Value::F64(x.clamp(lo, hi)),
        Value::I64(x) => Value::I64((x as f64).clamp(lo, hi) as i64),
        Value::U64(x) => Value::U64((x as f64).clamp(lo, hi).max(0.0) as u64),
        other => other,
    }
}

/// The registered, writable component types an entity can be given: every one it does not have
/// yet, by stable name.
#[must_use]
pub fn addable_components(world: &World, entity: Entity) -> Vec<String> {
    let types = TypeRegistry::from_world(world);
    let have: BTreeSet<&str> = types
        .components_of(world, entity)
        .map(|r| r.name())
        .collect();
    let mut names: Vec<String> = types
        .iter()
        .filter(|r| {
            r.is_component()
                && !r.info().is_read_only()
                && r.name() != SCENE_ID_NAME
                && !have.contains(r.name())
        })
        .map(|r| r.name().to_owned())
        .collect();
    names.sort();
    names
}

/// The registered, writable components `entity` has and the editor may remove.
#[must_use]
pub fn removable_components(world: &World, entity: Entity) -> Vec<String> {
    let types = TypeRegistry::from_world(world);
    let mut names: Vec<String> = types
        .components_of(world, entity)
        .filter(|r| !r.info().is_read_only() && r.name() != SCENE_ID_NAME)
        .map(|r| r.name().to_owned())
        .collect();
    names.sort();
    names
}

/// Adds a component with its default value (or a given one).
#[derive(Debug, Clone)]
pub struct AddComponent {
    entity: SceneId,
    component: String,
    value: Option<Value>,
    encoded: bool,
}

impl AddComponent {
    /// Adds `component` (a stable name) to `entity`, with `value` or the type's default.
    #[must_use]
    pub fn new(entity: SceneId, component: impl Into<String>, value: Option<Value>) -> Self {
        Self {
            entity,
            component: component.into(),
            value,
            encoded: false,
        }
    }
}

impl EditorCommand for AddComponent {
    fn label(&self) -> String {
        format!("Add {}", self.component)
    }

    fn apply(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let entity = resolve(cx.world, self.entity)?;
        let types = TypeRegistry::from_world(cx.world);
        let registration = types
            .get(&self.component)
            .filter(|r| r.is_component())
            .ok_or_else(|| {
                EditorError::Reflect(format!("unknown component `{}`", self.component))
            })?;
        let mut value = self
            .value
            .clone()
            .unwrap_or_else(|| default_value(*registration.info()));
        if types
            .components_of(cx.world, entity)
            .any(|r| r.name() == self.component)
        {
            return Err(EditorError::Reflect(format!(
                "the entity already has `{}`",
                self.component
            )));
        }
        if self.encoded {
            value = decode_refs(cx.world, &value);
        }
        types.insert_component(cx.world, entity, &self.component, &value)?;
        encode_refs(cx.world, &mut value);
        self.encoded = true;
        self.value = Some(value);
        Ok(())
    }

    fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let entity = resolve(cx.world, self.entity)?;
        let types = TypeRegistry::from_world(cx.world);
        types.remove_component(cx.world, entity, &self.component)?;
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Removes a component; undo puts its value back.
#[derive(Debug, Clone)]
pub struct RemoveComponent {
    entity: SceneId,
    component: String,
    old: Option<Value>,
}

impl RemoveComponent {
    /// Removes `component` (a stable name) from `entity`.
    #[must_use]
    pub fn new(entity: SceneId, component: impl Into<String>) -> Self {
        Self {
            entity,
            component: component.into(),
            old: None,
        }
    }
}

impl EditorCommand for RemoveComponent {
    fn label(&self) -> String {
        format!("Remove {}", self.component)
    }

    fn apply(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let entity = resolve(cx.world, self.entity)?;
        let types = TypeRegistry::from_world(cx.world);
        match types.remove_component(cx.world, entity, &self.component)? {
            Some(mut v) => {
                encode_refs(cx.world, &mut v);
                self.old = Some(v);
                Ok(())
            }
            None => Err(EditorError::Reflect(format!(
                "the entity has no `{}`",
                self.component
            ))),
        }
    }

    fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let old = self.old.as_ref().ok_or(EditorError::NothingTo("revert"))?;
        let entity = resolve(cx.world, self.entity)?;
        let types = TypeRegistry::from_world(cx.world);
        types.insert_component(
            cx.world,
            entity,
            &self.component,
            &decode_refs(cx.world, old),
        )?;
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CommandStack;
    use pragma_runtime::prelude::GlobalTransform;

    fn world() -> World {
        let mut w = World::new();
        TypeRegistry::update(&mut w, |r| {
            pragma_runtime::transform::register_types(r)?;
            pragma_runtime::scene::register_types(r)
        })
        .unwrap();
        w
    }

    fn names(w: &World, es: &[Entity]) -> Vec<String> {
        es.iter()
            .map(|&e| {
                w.get::<Name>(e)
                    .map_or(String::new(), |n| n.as_str().to_owned())
            })
            .collect()
    }

    fn kids(w: &World, p: Entity) -> Vec<Entity> {
        w.get::<Children>(p)
            .map(|c| c.as_slice().to_vec())
            .unwrap_or_default()
    }

    #[test]
    fn delete_undo_restores_subtree_order_and_preserves_history() {
        let mut w = world();
        let root = w
            .spawn_bundle((Name::new("Root"), Transform::IDENTITY))
            .unwrap();
        let a = w
            .spawn_bundle((Name::new("A"), Transform::IDENTITY))
            .unwrap();
        let b = w
            .spawn_bundle((Name::new("B"), Transform::IDENTITY))
            .unwrap();
        let c = w
            .spawn_bundle((Name::new("C"), Transform::IDENTITY))
            .unwrap();
        let b1 = w
            .spawn_bundle((Name::new("B1"), Transform::IDENTITY))
            .unwrap();
        for e in [a, b, c] {
            set_parent(&mut w, e, root).unwrap();
        }
        set_parent(&mut w, b1, b).unwrap();
        assign_scene_ids(&mut w).unwrap();
        let mut stack = CommandStack::default();
        // An earlier step that holds `b1`.
        let rename = crate::SetField::new(
            id_of(&w, b1).unwrap(),
            crate::NAME,
            "",
            Value::String("Child".into()),
        );
        let mut cx = CommandCx::new(&mut w);
        stack.execute(Box::new(rename), &mut cx).unwrap();
        let del = DeleteEntities::new(cx.world, &[id_of(cx.world, b).unwrap()]).unwrap();
        stack.execute(Box::new(del), &mut cx).unwrap();
        assert!(!cx.world.contains(b) && !cx.world.contains(b1));
        assert_eq!(kids(cx.world, root), [a, c]);
        stack.undo(&mut cx).unwrap();
        let order = kids(cx.world, root);
        assert_eq!(names(cx.world, &order), ["A", "B", "C"]);
        let new_b = order[1];
        let new_b1 = kids(cx.world, new_b)[0];
        assert_eq!(names(cx.world, &[new_b1]), ["Child"]);
        // The rename step now points at the new child: undo reverts it.
        stack.undo(&mut cx).unwrap();
        assert_eq!(names(cx.world, &[new_b1]), ["B1"]);
        stack.redo(&mut cx).unwrap();
        stack.redo(&mut cx).unwrap();
        assert_eq!(kids(cx.world, root).len(), 2);
        let _ = GlobalTransform::default;
    }

    #[test]
    fn duplicate_copies_the_subtree_after_the_original() {
        let mut w = world();
        let root = w
            .spawn_bundle((Name::new("Root"), Transform::IDENTITY))
            .unwrap();
        let a = w
            .spawn_bundle((Name::new("A"), Transform::IDENTITY))
            .unwrap();
        let a1 = w
            .spawn_bundle((Name::new("A1"), Transform::IDENTITY))
            .unwrap();
        let z = w
            .spawn_bundle((Name::new("Z"), Transform::IDENTITY))
            .unwrap();
        set_parent(&mut w, a, root).unwrap();
        set_parent(&mut w, z, root).unwrap();
        set_parent(&mut w, a1, a).unwrap();
        assign_scene_ids(&mut w).unwrap();
        let mut stack = CommandStack::default();
        let mut cx = CommandCx::new(&mut w);
        let dup = DuplicateEntities::new(cx.world, &[id_of(cx.world, a).unwrap()]).unwrap();
        stack.execute(Box::new(dup), &mut cx).unwrap();
        let order = kids(cx.world, root);
        assert_eq!(names(cx.world, &order), ["A", "A (copy)", "Z"]);
        let copy = order[1];
        let copy_id = id_of(cx.world, copy).unwrap();
        assert_ne!(copy_id, id_of(cx.world, a).unwrap());
        assert_eq!(names(cx.world, &kids(cx.world, copy)), ["A1"]);
        stack.undo(&mut cx).unwrap();
        assert_eq!(names(cx.world, &kids(cx.world, root)), ["A", "Z"]);
        stack.redo(&mut cx).unwrap();
        assert_eq!(kids(cx.world, root).len(), 3);
        assert_eq!(resolve(cx.world, copy_id).unwrap(), kids(cx.world, root)[1]);
        stack.undo(&mut cx).unwrap();
        let ids = [z, a].map(|e| id_of(cx.world, e).unwrap());
        let dup = DuplicateEntities::new(cx.world, &ids).unwrap();
        assert!(dup.copies().is_empty());
        stack.execute(Box::new(dup), &mut cx).unwrap();
        assert_eq!(
            names(cx.world, &kids(cx.world, root)),
            ["A", "A (copy)", "Z", "Z (copy)"]
        );
    }

    #[test]
    fn reparent_undo_restores_the_position_and_cycles_fail() {
        let mut w = world();
        let p = w
            .spawn_bundle((Name::new("P"), Transform::IDENTITY))
            .unwrap();
        let q = w
            .spawn_bundle((Name::new("Q"), Transform::IDENTITY))
            .unwrap();
        let kid_list: Vec<Entity> = (0..3)
            .map(|i| {
                let e = w
                    .spawn_bundle((Name::new(format!("K{i}")), Transform::IDENTITY))
                    .unwrap();
                set_parent(&mut w, e, p).unwrap();
                e
            })
            .collect();
        assign_scene_ids(&mut w).unwrap();
        let mut stack = CommandStack::default();
        let mut cx = CommandCx::new(&mut w);
        stack
            .execute(
                Box::new(Reparent::new(
                    id_of(cx.world, kid_list[1]).unwrap(),
                    Some(id_of(cx.world, q).unwrap()),
                    None,
                )),
                &mut cx,
            )
            .unwrap();
        assert_eq!(kids(cx.world, p), [kid_list[0], kid_list[2]]);
        stack.undo(&mut cx).unwrap();
        assert_eq!(kids(cx.world, p), kid_list);
        stack.redo(&mut cx).unwrap();
        assert_eq!(kids(cx.world, q), [kid_list[1]]);
        stack.undo(&mut cx).unwrap();
        assert!(
            stack
                .execute(
                    Box::new(Reparent::new(
                        id_of(cx.world, p).unwrap(),
                        Some(id_of(cx.world, kid_list[0]).unwrap()),
                        None
                    )),
                    &mut cx
                )
                .is_err()
        );
        assert_eq!(stack.undo_len(), 0);
    }

    #[test]
    fn reparent_keeps_the_world_transform_and_undo_the_local_one() {
        let mut w = world();
        let p = w
            .spawn_bundle((
                Name::new("P"),
                Transform {
                    translation: Vec3::new(10.0, 0.0, 0.0),
                    rotation: pragma_math::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
                    scale: Vec3::splat(2.0),
                },
            ))
            .unwrap();
        let c = w
            .spawn_bundle((Name::new("C"), Transform::from_xyz(2.0, 1.0, 0.0)))
            .unwrap();
        let before = world_of(&w, c).unwrap();
        assign_scene_ids(&mut w).unwrap();
        let mut stack = CommandStack::default();
        let mut cx = CommandCx::new(&mut w);
        stack
            .execute(
                Box::new(Reparent::new(
                    id_of(cx.world, c).unwrap(),
                    Some(id_of(cx.world, p).unwrap()),
                    None,
                )),
                &mut cx,
            )
            .unwrap();
        let after = world_of(cx.world, c).unwrap();
        assert!((after.translation - before.translation).length() < 1e-4);
        assert!((after.scale - before.scale).length() < 1e-4);
        assert_ne!(
            cx.world.get::<Transform>(c).unwrap().translation,
            before.translation
        );
        stack.undo(&mut cx).unwrap();
        assert_eq!(cx.world.get::<Transform>(c), Some(&before));
    }

    #[test]
    fn create_add_and_remove_component_round_trip() {
        let mut w = world();
        assign_scene_ids(&mut w).unwrap();
        let mut stack = CommandStack::default();
        let mut cx = CommandCx::new(&mut w);
        stack
            .execute(Box::new(CreateEntity::new("New", None)), &mut cx)
            .unwrap();
        let mut q = pragma_ecs::Query::<Entity>::new().unwrap();
        let e = q.iter(cx.world).unwrap().next().unwrap();
        let created = id_of(cx.world, e).unwrap();
        assert!(addable_components(cx.world, e).is_empty());
        stack
            .execute(
                Box::new(RemoveComponent::new(
                    id_of(cx.world, e).unwrap(),
                    crate::TRANSFORM,
                )),
                &mut cx,
            )
            .unwrap();
        assert_eq!(addable_components(cx.world, e), [crate::TRANSFORM]);
        stack
            .execute(
                Box::new(AddComponent::new(
                    id_of(cx.world, e).unwrap(),
                    crate::TRANSFORM,
                    None,
                )),
                &mut cx,
            )
            .unwrap();
        let t = cx.world.get::<Transform>(e).copied().unwrap();
        assert_eq!(
            t.scale,
            pragma_math::Vec3::ZERO.max(pragma_math::Vec3::ZERO)
        );
        stack.undo(&mut cx).unwrap();
        stack.undo(&mut cx).unwrap();
        assert!(cx.world.get::<Transform>(e).is_some());
        // Undo of the create removes the entity, redo brings a new one.
        stack.undo(&mut cx).unwrap();
        assert!(!cx.world.contains(e));
        stack.redo(&mut cx).unwrap();
        assert_eq!(q.iter(cx.world).unwrap().count(), 1);
        assert_ne!(resolve(cx.world, created).unwrap(), e);
    }
}
