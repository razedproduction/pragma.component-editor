//! Commands over entities and components: create, delete, duplicate, reparent, add and remove a
//! component (DECISIONS.md #16).
//!
//! The ECS cannot spawn an entity under a given id, so undoing a delete (and redoing a create)
//! brings entities back under **new** ids. Each command reports `(old, new)` pairs through
//! [`CommandCx::remapped`](crate::CommandCx::remapped) and the history maps every step it holds
//! through them. A deleted or duplicated subtree is kept as runtime scene data
//! ([`SceneData`]): the same capture that saves a scene file.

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

/// A captured subtree: its scene data, the live entity of each scene id, and where its top-level
/// entities hang.
#[derive(Debug, Clone)]
struct Subtree {
    scene: SceneData,
    /// `(scene id, entity)` of the entities in the world, or the ids they had when last there.
    live: Vec<(u64, Entity)>,
    /// Whether `live` is in the world now.
    present: bool,
    /// `(scene id, parent, index among the parent's children)` of the top-level entities.
    roots: Vec<(u64, Option<Entity>, usize)>,
}

impl Subtree {
    fn capture(world: &mut World, roots: &[Entity]) -> Result<Self, EditorError> {
        for &r in roots {
            if !world.contains(r) {
                return Err(EditorError::MissingEntity(r));
            }
        }
        let tops = top_level(world, roots);
        // Scene ids on the entities map the scene's ids back to entities.
        assign_scene_ids(world).map_err(ecs)?;
        let all = with_descendants(world, &tops).map_err(ecs)?;
        let types = TypeRegistry::from_world(world);
        let captured = capture(world, &types, Capture::Entities(&all)).map_err(ecs)?;
        let live: Vec<(u64, Entity)> = all
            .iter()
            .filter_map(|&e| world.get::<SceneId>(e).map(|id| (id.get(), e)))
            .collect();
        let roots = tops
            .iter()
            .filter_map(|&t| {
                let id = world.get::<SceneId>(t)?.get();
                let parent = world.get::<Parent>(t).map(Parent::get);
                let index = parent
                    .and_then(|p| world.get::<Children>(p))
                    .and_then(|c| c.as_slice().iter().position(|&e| e == t))
                    .unwrap_or(0);
                Some((id, parent, index))
            })
            .collect();
        Ok(Self {
            scene: captured.scene,
            live,
            present: true,
            roots,
        })
    }

    fn entity(&self, id: u64) -> Option<Entity> {
        self.live.iter().find(|(i, _)| *i == id).map(|(_, e)| *e)
    }

    /// The live top-level entities.
    fn top(&self) -> Vec<Entity> {
        if !self.present {
            return Vec::new();
        }
        self.roots
            .iter()
            .filter_map(|(id, _, _)| self.entity(*id))
            .collect()
    }

    /// Puts the subtree into the world (new ids), under its recorded parents.
    fn spawn(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let types = TypeRegistry::from_world(cx.world);
        let loaded = instantiate(cx.world, &types, &self.scene, LoadMode::Add).map_err(ecs)?;
        for w in &loaded.warnings {
            tracing::warn!(target: "pragma_editor", "{w}");
        }
        let mut live = Vec::with_capacity(loaded.entities.len());
        for &(id, new) in &loaded.entities {
            if let Some(old) = self.entity(id) {
                cx.remapped(old, new);
            }
            live.push((id, new));
        }
        self.live = live;
        self.present = true;
        for &(id, parent, index) in &self.roots {
            let (Some(child), Some(parent)) = (self.entity(id), parent) else {
                continue;
            };
            if cx.world.contains(parent) {
                insert_child_at(cx.world, child, parent, index)?;
            }
        }
        Ok(())
    }

    /// Removes the subtree from the world.
    fn despawn(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        for top in self.top() {
            if cx.world.contains(top) {
                despawn_recursive(cx.world, top).map_err(ecs)?;
            }
        }
        // `live` keeps the last ids: spawning again maps them to the new ones.
        self.present = false;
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

    fn remap(&mut self, map: &mut dyn FnMut(Entity) -> Entity) {
        for (_, e) in &mut self.live {
            *e = map(*e);
        }
        for (_, p, _) in &mut self.roots {
            if let Some(p) = p {
                *p = map(*p);
            }
        }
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
/// stack.redo(&mut cx)?; // a new entity id; the history keeps track
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone)]
pub struct CreateEntity {
    name: String,
    parent: Option<Entity>,
    entity: Option<Entity>,
}

impl CreateEntity {
    /// An entity called `name` under `parent`.
    #[must_use]
    pub fn new(name: impl Into<String>, parent: Option<Entity>) -> Self {
        Self {
            name: name.into(),
            parent,
            entity: None,
        }
    }

    /// The entity, once created.
    #[must_use]
    pub fn entity(&self) -> Option<Entity> {
        self.entity
    }
}

impl EditorCommand for CreateEntity {
    fn label(&self) -> String {
        format!("Create {}", self.name)
    }

    fn apply(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        if let Some(p) = self.parent
            && !cx.world.contains(p)
        {
            return Err(EditorError::MissingEntity(p));
        }
        let e = cx
            .world
            .spawn_bundle((Name::new(self.name.clone()), Transform::IDENTITY))?;
        if let Some(p) = self.parent
            && let Err(err) = set_parent(cx.world, e, p)
        {
            let _ = cx.world.despawn(e);
            return Err(ecs(err));
        }
        if let Some(old) = self.entity {
            cx.remapped(old, e);
        }
        self.entity = Some(e);
        Ok(())
    }

    fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let e = self.entity.ok_or(EditorError::NothingTo("revert"))?;
        if !cx.world.contains(e) {
            return Err(EditorError::MissingEntity(e));
        }
        despawn_recursive(cx.world, e).map_err(ecs)?;
        Ok(())
    }

    fn remap_entities(&mut self, map: &mut dyn FnMut(Entity) -> Entity) {
        self.entity = self.entity.map(&mut *map);
        self.parent = self.parent.map(map);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Deletes entities with all their descendants; undo brings them back (under new ids, see the
/// module documentation).
#[derive(Debug, Clone)]
pub struct DeleteEntities {
    tree: Subtree,
    label: String,
}

impl DeleteEntities {
    /// Captures `roots` and their descendants (the world is given scene ids first).
    ///
    /// # Errors
    ///
    /// [`EditorError::MissingEntity`] and the capture's errors.
    pub fn new(world: &mut World, roots: &[Entity]) -> Result<Self, EditorError> {
        let tree = Subtree::capture(world, roots)?;
        let n = tree.live.len();
        Ok(Self {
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
        self.tree.despawn(cx)
    }

    fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        self.tree.spawn(cx)
    }

    fn remap_entities(&mut self, map: &mut dyn FnMut(Entity) -> Entity) {
        self.tree.remap(map);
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
}

impl DuplicateEntities {
    /// Captures `roots` and their descendants as the template of the copies.
    ///
    /// # Errors
    ///
    /// [`EditorError::MissingEntity`] and the capture's errors.
    pub fn new(world: &mut World, roots: &[Entity]) -> Result<Self, EditorError> {
        let mut tree = Subtree::capture(world, roots)?;
        // The copies start where the originals are: the template's entities are not live.
        let top_ids: Vec<u64> = tree.roots.iter().map(|r| r.0).collect();
        for (_, _, index) in &mut tree.roots {
            *index = index.saturating_add(1);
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
        tree.live.clear();
        tree.present = false;
        Ok(Self { tree })
    }

    /// The top-level copies, once made.
    #[must_use]
    pub fn copies(&self) -> Vec<Entity> {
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
        self.tree.spawn(cx)
    }

    fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        self.tree.despawn(cx)
    }

    fn remap_entities(&mut self, map: &mut dyn FnMut(Entity) -> Entity) {
        self.tree.remap(map);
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
    entity: Entity,
    parent: Option<Entity>,
    index: Option<usize>,
    old: Option<(Option<Entity>, usize, Option<Transform>)>,
}

impl Reparent {
    /// Moves `entity` under `parent` (`None`: a root), at the end of its children, or at
    /// `index` when given.
    #[must_use]
    pub fn new(entity: Entity, parent: Option<Entity>, index: Option<usize>) -> Self {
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
        if !w.contains(self.entity) {
            return Err(EditorError::MissingEntity(self.entity));
        }
        let old_local = w.get::<Transform>(self.entity).copied();
        let kept = local_keeping_world(w, self.entity, self.parent);
        let old_parent = w.get::<Parent>(self.entity).map(Parent::get);
        let old_index = old_parent
            .and_then(|p| w.get::<Children>(p))
            .and_then(|c| c.as_slice().iter().position(|&e| e == self.entity))
            .unwrap_or(0);
        match self.parent {
            Some(p) => {
                if !w.contains(p) {
                    return Err(EditorError::MissingEntity(p));
                }
                // Validates the move (a cycle, the depth limit) before anything is changed.
                set_parent(w, self.entity, p).map_err(ecs)?;
                if let Some(i) = self.index {
                    insert_child_at(w, self.entity, p, i)?;
                }
            }
            None => remove_parent(w, self.entity).map_err(ecs)?,
        }
        if let Some(t) = kept
            && let Some(slot) = w.get_mut::<Transform>(self.entity)
        {
            *slot = t;
        }
        if self.old.is_none() {
            self.old = Some((old_parent, old_index, old_local));
        }
        Ok(())
    }

    fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let (parent, index, local) = self.old.ok_or(EditorError::NothingTo("revert"))?;
        match parent {
            Some(p) => insert_child_at(cx.world, self.entity, p, index)?,
            None => remove_parent(cx.world, self.entity).map_err(ecs)?,
        }
        if let Some(t) = local
            && let Some(slot) = cx.world.get_mut::<Transform>(self.entity)
        {
            *slot = t;
        }
        Ok(())
    }

    fn remap_entities(&mut self, map: &mut dyn FnMut(Entity) -> Entity) {
        self.entity = map(self.entity);
        self.parent = self.parent.map(&mut *map);
        if let Some((Some(p), _, _)) = &mut self.old {
            *p = map(*p);
        }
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
    entity: Entity,
    component: String,
    value: Option<Value>,
}

impl AddComponent {
    /// Adds `component` (a stable name) to `entity`, with `value` or the type's default.
    #[must_use]
    pub fn new(entity: Entity, component: impl Into<String>, value: Option<Value>) -> Self {
        Self {
            entity,
            component: component.into(),
            value,
        }
    }
}

impl EditorCommand for AddComponent {
    fn label(&self) -> String {
        format!("Add {}", self.component)
    }

    fn apply(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        if !cx.world.contains(self.entity) {
            return Err(EditorError::MissingEntity(self.entity));
        }
        let types = TypeRegistry::from_world(cx.world);
        let registration = types
            .get(&self.component)
            .filter(|r| r.is_component())
            .ok_or_else(|| {
                EditorError::Reflect(format!("unknown component `{}`", self.component))
            })?;
        let value = self
            .value
            .clone()
            .unwrap_or_else(|| default_value(*registration.info()));
        if types
            .components_of(cx.world, self.entity)
            .any(|r| r.name() == self.component)
        {
            return Err(EditorError::Reflect(format!(
                "the entity already has `{}`",
                self.component
            )));
        }
        types.insert_component(cx.world, self.entity, &self.component, &value)?;
        self.value = Some(value);
        Ok(())
    }

    fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let types = TypeRegistry::from_world(cx.world);
        types.remove_component(cx.world, self.entity, &self.component)?;
        Ok(())
    }

    fn remap_entities(&mut self, map: &mut dyn FnMut(Entity) -> Entity) {
        self.entity = map(self.entity);
        if let Some(v) = &mut self.value {
            pragma_runtime::scene::map_entities(v, map);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Removes a component; undo puts its value back.
#[derive(Debug, Clone)]
pub struct RemoveComponent {
    entity: Entity,
    component: String,
    old: Option<Value>,
}

impl RemoveComponent {
    /// Removes `component` (a stable name) from `entity`.
    #[must_use]
    pub fn new(entity: Entity, component: impl Into<String>) -> Self {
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
        let types = TypeRegistry::from_world(cx.world);
        match types.remove_component(cx.world, self.entity, &self.component)? {
            Some(v) => {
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
        let types = TypeRegistry::from_world(cx.world);
        types.insert_component(cx.world, self.entity, &self.component, old)?;
        Ok(())
    }

    fn remap_entities(&mut self, map: &mut dyn FnMut(Entity) -> Entity) {
        self.entity = map(self.entity);
        if let Some(v) = &mut self.old {
            pragma_runtime::scene::map_entities(v, map);
        }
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
    fn delete_undo_restores_subtree_order_and_remaps_history() {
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
        let mut stack = CommandStack::default();
        // An earlier step that holds `b1`.
        let rename = crate::SetField::new(b1, crate::NAME, "", Value::String("Child".into()));
        let mut cx = CommandCx::new(&mut w);
        stack.execute(Box::new(rename), &mut cx).unwrap();
        let del = DeleteEntities::new(cx.world, &[b]).unwrap();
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
        let mut stack = CommandStack::default();
        let mut cx = CommandCx::new(&mut w);
        let dup = DuplicateEntities::new(cx.world, &[a]).unwrap();
        stack.execute(Box::new(dup), &mut cx).unwrap();
        let order = kids(cx.world, root);
        assert_eq!(names(cx.world, &order), ["A", "A (copy)", "Z"]);
        let copy = order[1];
        assert_eq!(names(cx.world, &kids(cx.world, copy)), ["A1"]);
        stack.undo(&mut cx).unwrap();
        assert_eq!(names(cx.world, &kids(cx.world, root)), ["A", "Z"]);
        stack.redo(&mut cx).unwrap();
        assert_eq!(kids(cx.world, root).len(), 3);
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
        let mut stack = CommandStack::default();
        let mut cx = CommandCx::new(&mut w);
        stack
            .execute(Box::new(Reparent::new(kid_list[1], Some(q), None)), &mut cx)
            .unwrap();
        assert_eq!(kids(cx.world, p), [kid_list[0], kid_list[2]]);
        stack.undo(&mut cx).unwrap();
        assert_eq!(kids(cx.world, p), kid_list);
        assert!(
            stack
                .execute(Box::new(Reparent::new(p, Some(kid_list[0]), None)), &mut cx)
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
        let mut stack = CommandStack::default();
        let mut cx = CommandCx::new(&mut w);
        stack
            .execute(Box::new(Reparent::new(c, Some(p), None)), &mut cx)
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
        let mut stack = CommandStack::default();
        let mut cx = CommandCx::new(&mut w);
        stack
            .execute(Box::new(CreateEntity::new("New", None)), &mut cx)
            .unwrap();
        let mut q = pragma_ecs::Query::<Entity>::new().unwrap();
        let e = q.iter(cx.world).unwrap().next().unwrap();
        assert!(addable_components(cx.world, e).is_empty());
        stack
            .execute(Box::new(RemoveComponent::new(e, crate::TRANSFORM)), &mut cx)
            .unwrap();
        assert_eq!(addable_components(cx.world, e), [crate::TRANSFORM]);
        stack
            .execute(
                Box::new(AddComponent::new(e, crate::TRANSFORM, None)),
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
    }
}
