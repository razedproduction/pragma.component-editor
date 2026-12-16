//! Editor commands and the bounded undo / redo stack (DECISIONS.md #4).
//!
//! Every change the editor makes to the world is an [`EditorCommand`]: it applies, it reverts,
//! and it may absorb the next command of the same kind (a continuous drag becomes one step of the
//! history). The [`CommandStack`] records applied commands; [`begin_group`](CommandStack::begin_group)
//! and [`end_group`](CommandStack::end_group) bracket an interaction (a gizmo drag, a drag of a
//! number in the inspector) so it is undone as one step.

use std::any::Any;
use std::collections::VecDeque;

use pragma_ecs::{Entity, World};

use pragma_runtime::reflect::Value;
use pragma_runtime::scene::map_entities;

use crate::{EditorError, describe, write_field};

/// What a command works on: the world (its `TypeRegistry` resource gives field access).
#[derive(Debug)]
pub struct CommandCx<'a> {
    /// The edited world.
    pub world: &'a mut World,
    remaps: Vec<(Entity, Entity)>,
}

impl<'a> CommandCx<'a> {
    /// A context.
    pub fn new(world: &'a mut World) -> Self {
        Self {
            world,
            remaps: Vec::new(),
        }
    }

    /// Reports that the entity `old` is now `new`: a command that respawned entities (undoing a
    /// delete, redoing a create) calls it for each, because the ECS cannot spawn an entity under
    /// a given id. The history, the selection and every other holder of ids map through these
    /// pairs ([`CommandStack::remap_entities`]).
    pub fn remapped(&mut self, old: Entity, new: Entity) {
        if old != new {
            self.remaps.push((old, new));
        }
    }

    /// The `(old, new)` pairs reported since the last call.
    pub fn take_remaps(&mut self) -> Vec<(Entity, Entity)> {
        std::mem::take(&mut self.remaps)
    }
}

/// A reversible change of the world.
///
/// `apply` runs once when the command is executed and again on every redo; `revert` on every
/// undo. A command that fails to apply changes nothing and is not recorded.
///
/// ```
/// use std::any::Any;
/// use pragma_editor_core::{CommandCx, CommandStack, EditorCommand, EditorError};
/// use pragma_ecs::World;
///
/// #[derive(Debug)]
/// struct Counter(u32);
///
/// struct Bump;
/// impl EditorCommand for Bump {
///     fn label(&self) -> String { "bump".into() }
///     fn apply(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
///         cx.world.resource_mut::<Counter>().ok_or(EditorError::NothingTo("bump"))?.0 += 1;
///         Ok(())
///     }
///     fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
///         cx.world.resource_mut::<Counter>().ok_or(EditorError::NothingTo("bump"))?.0 -= 1;
///         Ok(())
///     }
///     fn as_any(&self) -> &dyn Any { self }
/// }
///
/// let mut world = World::new();
/// world.insert_resource(Counter(0));
/// let mut stack = CommandStack::new(100);
/// stack.execute(Box::new(Bump), &mut CommandCx::new(&mut world))?;
/// assert_eq!(world.resource::<Counter>().map(|c| c.0), Some(1));
/// stack.undo(&mut CommandCx::new(&mut world))?;
/// assert_eq!(world.resource::<Counter>().map(|c| c.0), Some(0));
/// # Ok::<(), EditorError>(())
/// ```
pub trait EditorCommand: Send + Sync + 'static {
    /// A short description for the history ("Set transform.translation").
    fn label(&self) -> String;

    /// Applies the change.
    ///
    /// # Errors
    ///
    /// When the change cannot be made; the world must be left as it was.
    fn apply(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError>;

    /// Undoes the change.
    ///
    /// # Errors
    ///
    /// When the change cannot be undone (the entity is gone); the world must be left as it was.
    fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError>;

    /// Absorbs `next`, an applied command that follows this one in the same group: `true` when
    /// this command now stands for both (a drag's many small moves as one).
    fn merge(&mut self, next: &dyn EditorCommand) -> bool {
        let _ = next;
        false
    }

    /// Maps every entity the command holds through `map` (entities respawned under new ids, see
    /// [`CommandCx::remapped`]). The default holds none.
    fn remap_entities(&mut self, map: &mut dyn FnMut(Entity) -> Entity) {
        let _ = map;
    }

    /// The command as `Any`, for [`merge`](Self::merge).
    fn as_any(&self) -> &dyn Any;
}

impl core::fmt::Debug for dyn EditorCommand {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("EditorCommand")
            .field("label", &self.label())
            .finish()
    }
}

/// Sets one field of one component of one entity through the runtime's type registry: the
/// registry returns the old value when the command first applies, and undo writes it back.
///
/// Consecutive `SetField`s of the same field in a group merge: the first one's old value, the last
/// one's new value.
///
/// ```
/// use pragma_editor_core::{CommandCx, CommandStack, SetField, TRANSFORM, vec3_value};
/// use pragma_editor_core::pragma_runtime::prelude::{Transform, TypeRegistry};
/// use pragma_ecs::World;
/// use pragma_math::Vec3;
///
/// let mut world = World::new();
/// TypeRegistry::update(&mut world, |r| r.register_component::<Transform>())?;
/// let e = world.spawn_bundle((Transform::IDENTITY,))?;
/// let mut stack = CommandStack::new(100);
/// let mut cx = CommandCx::new(&mut world);
/// stack.begin_group("Move")?;
/// for x in 1..=10 {
///     let v = vec3_value(Vec3::new(x as f32, 0.0, 0.0));
///     stack.execute(Box::new(SetField::new(e, TRANSFORM, "translation", v)), &mut cx)?;
/// }
/// stack.end_group()?;
/// assert_eq!(stack.undo_len(), 1);
/// stack.undo(&mut cx)?;
/// assert_eq!(cx.world.get::<Transform>(e), Some(&Transform::IDENTITY));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct SetField {
    entity: Entity,
    component: String,
    path: String,
    old: Option<Value>,
    new: Value,
}

impl SetField {
    /// Sets the field at `path` (`""` for the whole component) of `component` (its stable name)
    /// of `entity` to `value`.
    #[must_use]
    pub fn new(
        entity: Entity,
        component: impl Into<String>,
        path: impl Into<String>,
        value: Value,
    ) -> Self {
        Self {
            entity,
            component: component.into(),
            path: path.into(),
            old: None,
            new: value,
        }
    }

    /// The entity.
    #[must_use]
    pub fn entity(&self) -> Entity {
        self.entity
    }

    /// The component's stable name.
    #[must_use]
    pub fn component(&self) -> &str {
        &self.component
    }

    /// The field path.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The value before the first apply (`None` until then).
    #[must_use]
    pub fn old(&self) -> Option<&Value> {
        self.old.as_ref()
    }

    /// The value set.
    #[must_use]
    pub fn new_value(&self) -> &Value {
        &self.new
    }

    /// `component.path`, or the component alone for the whole component.
    #[must_use]
    pub fn target(&self) -> String {
        if self.path.is_empty() {
            self.component.clone()
        } else {
            format!("{}.{}", self.component, self.path)
        }
    }

    fn same_target(&self, other: &Self) -> bool {
        self.entity == other.entity && self.component == other.component && self.path == other.path
    }
}

impl EditorCommand for SetField {
    fn label(&self) -> String {
        format!("Set {} = {}", self.target(), describe(&self.new))
    }

    fn apply(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let old = write_field(
            cx.world,
            self.entity,
            &self.component,
            &self.path,
            &self.new,
        )?;
        if self.old.is_none() {
            self.old = Some(old);
        }
        Ok(())
    }

    fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let old = self.old.as_ref().ok_or(EditorError::NothingTo("revert"))?;
        write_field(cx.world, self.entity, &self.component, &self.path, old).map(|_| ())
    }

    fn merge(&mut self, next: &dyn EditorCommand) -> bool {
        match next.as_any().downcast_ref::<Self>() {
            Some(n) if self.same_target(n) => {
                self.new = n.new.clone();
                true
            }
            _ => false,
        }
    }

    fn remap_entities(&mut self, map: &mut dyn FnMut(Entity) -> Entity) {
        self.entity = map(self.entity);
        if let Some(old) = &mut self.old {
            map_entities(old, map);
        }
        map_entities(&mut self.new, map);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Commands applied together and undone together, in reverse order.
#[derive(Debug)]
pub struct CommandGroup {
    label: String,
    commands: Vec<Box<dyn EditorCommand>>,
}

impl CommandGroup {
    /// An empty group.
    #[must_use]
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            commands: Vec::new(),
        }
    }

    /// The commands, in apply order.
    #[must_use]
    pub fn len(&self) -> usize {
        self.commands.len()
    }

    /// Whether the group has no commands.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Adds an applied command, merging it into the last one when it can.
    fn push(&mut self, command: Box<dyn EditorCommand>) {
        if let Some(last) = self.commands.last_mut()
            && last.merge(command.as_ref())
        {
            return;
        }
        self.commands.push(command);
    }
}

impl EditorCommand for CommandGroup {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn apply(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        for (i, c) in self.commands.iter_mut().enumerate() {
            if let Err(e) = c.apply(cx) {
                // Leave the world as it was: revert what was applied.
                for done in self.commands.iter_mut().take(i).rev() {
                    let _ = done.revert(cx);
                }
                return Err(e);
            }
        }
        Ok(())
    }

    fn revert(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let n = self.commands.len();
        for (i, c) in self.commands.iter_mut().enumerate().rev() {
            if let Err(e) = c.revert(cx) {
                for undone in self.commands.iter_mut().take(n).skip(i.saturating_add(1)) {
                    let _ = undone.apply(cx);
                }
                return Err(e);
            }
        }
        Ok(())
    }

    fn remap_entities(&mut self, map: &mut dyn FnMut(Entity) -> Entity) {
        for c in &mut self.commands {
            c.remap_entities(map);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The history: applied commands to undo, undone commands to redo, at most `limit` steps kept.
///
/// See [`SetField`] and [`EditorCommand`] for examples.
#[derive(Debug)]
pub struct CommandStack {
    done: VecDeque<Box<dyn EditorCommand>>,
    undone: Vec<Box<dyn EditorCommand>>,
    open: Option<CommandGroup>,
    limit: usize,
    revision: u64,
    /// `done.len()` at the last [`mark_clean`](CommandStack::mark_clean), if still reachable.
    clean: Option<usize>,
}

impl Default for CommandStack {
    fn default() -> Self {
        Self::new(Self::DEFAULT_LIMIT)
    }
}

impl CommandStack {
    /// The default number of steps kept.
    pub const DEFAULT_LIMIT: usize = 256;

    /// An empty history keeping at most `limit` steps (at least one).
    #[must_use]
    pub fn new(limit: usize) -> Self {
        Self {
            done: VecDeque::new(),
            undone: Vec::new(),
            open: None,
            limit: limit.max(1),
            revision: 0,
            clean: Some(0),
        }
    }

    /// Bumped by every execute, undo and redo: a cheap "the world was edited" signal.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Steps that can be undone.
    #[must_use]
    pub fn undo_len(&self) -> usize {
        self.done.len()
    }

    /// Steps that can be redone.
    #[must_use]
    pub fn redo_len(&self) -> usize {
        self.undone.len()
    }

    /// The label of the step [`undo`](Self::undo) would revert.
    #[must_use]
    pub fn undo_label(&self) -> Option<String> {
        self.done.back().map(|c| c.label())
    }

    /// The label of the step [`redo`](Self::redo) would apply.
    #[must_use]
    pub fn redo_label(&self) -> Option<String> {
        self.undone.last().map(|c| c.label())
    }

    /// The step [`undo`](Self::undo) would revert (to read what a command made: a created entity).
    #[must_use]
    pub fn last_step(&self) -> Option<&dyn EditorCommand> {
        self.done.back().map(AsRef::as_ref)
    }

    /// The labels of the undoable steps, oldest first.
    pub fn history(&self) -> impl Iterator<Item = String> + '_ {
        self.done.iter().map(|c| c.label())
    }

    /// Whether a group is open.
    #[must_use]
    pub fn in_group(&self) -> bool {
        self.open.is_some()
    }

    /// Applies `command` and records it (into the open group, if any). Clears the redo steps.
    ///
    /// # Errors
    ///
    /// The command's error; nothing is recorded then.
    pub fn execute(
        &mut self,
        mut command: Box<dyn EditorCommand>,
        cx: &mut CommandCx<'_>,
    ) -> Result<(), EditorError> {
        command.apply(cx)?;
        self.revision = self.revision.wrapping_add(1);
        // The redo branch is gone: a clean point that lay on it is unreachable.
        if self.clean.is_some_and(|c| c > self.done.len()) {
            self.clean = None;
        }
        self.undone.clear();
        match &mut self.open {
            Some(group) => group.push(command),
            None => self.record(command),
        }
        self.remap(cx);
        Ok(())
    }

    fn record(&mut self, command: Box<dyn EditorCommand>) {
        self.done.push_back(command);
        while self.done.len() > self.limit {
            self.done.pop_front();
            self.clean = match self.clean {
                Some(c) if c > 0 => Some(c.saturating_sub(1)),
                _ => None,
            };
        }
    }

    /// Maps the entities respawned by the last command through every step held.
    fn remap(&mut self, cx: &mut CommandCx<'_>) {
        let pairs = cx.take_remaps();
        if !pairs.is_empty() {
            self.remap_entities(&mut |e| {
                pairs
                    .iter()
                    .find(|(old, _)| *old == e)
                    .map_or(e, |(_, new)| *new)
            });
        }
    }

    /// Maps every entity held by the history (done, undone and the open group) through `map`:
    /// the editor calls it with a [`RestoreReport`](pragma_runtime::scene::RestoreReport) after
    /// play mode, and the stack itself with the pairs commands report ([`CommandCx::remapped`]).
    pub fn remap_entities(&mut self, map: &mut dyn FnMut(Entity) -> Entity) {
        for c in self.done.iter_mut().chain(self.undone.iter_mut()) {
            c.remap_entities(map);
        }
        if let Some(g) = &mut self.open {
            g.remap_entities(map);
        }
    }

    /// Marks the current point of the history as the saved one (a scene was saved or loaded).
    pub fn mark_clean(&mut self) {
        self.clean = Some(self.done.len());
    }

    /// Whether the history is at the point marked clean (and no group is open): `false` once an
    /// edit was made after it, `true` again after undoing back to it.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.open.is_none() && self.clean == Some(self.done.len())
    }

    /// Opens a group: the commands executed until [`end_group`](Self::end_group) become one step.
    ///
    /// # Errors
    ///
    /// [`EditorError::Group`] when a group is already open.
    pub fn begin_group(&mut self, label: impl Into<String>) -> Result<(), EditorError> {
        if self.open.is_some() {
            return Err(EditorError::Group("a group is already open"));
        }
        self.open = Some(CommandGroup::new(label));
        Ok(())
    }

    /// Closes the open group and records it as one step under its label (nothing for an empty
    /// group).
    ///
    /// # Errors
    ///
    /// [`EditorError::Group`] when no group is open.
    pub fn end_group(&mut self) -> Result<(), EditorError> {
        let group = self
            .open
            .take()
            .ok_or(EditorError::Group("no group is open"))?;
        if !group.commands.is_empty() {
            self.record(Box::new(group));
        }
        Ok(())
    }

    /// Closes the open group and reverts its commands (an interaction cancelled with Escape).
    ///
    /// # Errors
    ///
    /// [`EditorError::Group`] when no group is open, or a command's revert error.
    pub fn cancel_group(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        let mut group = self
            .open
            .take()
            .ok_or(EditorError::Group("no group is open"))?;
        self.revision = self.revision.wrapping_add(1);
        let result = group.revert(cx);
        self.remap(cx);
        result
    }

    /// Reverts the last step. An open group is closed first.
    ///
    /// # Errors
    ///
    /// [`EditorError::NothingTo`] with an empty history; the command's error (the step stays).
    pub fn undo(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        if self.open.is_some() {
            self.end_group()?;
        }
        let mut command = self.done.pop_back().ok_or(EditorError::NothingTo("undo"))?;
        if let Err(e) = command.revert(cx) {
            self.done.push_back(command);
            return Err(e);
        }
        self.revision = self.revision.wrapping_add(1);
        self.undone.push(command);
        self.remap(cx);
        Ok(())
    }

    /// Re-applies the last undone step.
    ///
    /// # Errors
    ///
    /// [`EditorError::NothingTo`] when nothing was undone; the command's error (the step stays).
    pub fn redo(&mut self, cx: &mut CommandCx<'_>) -> Result<(), EditorError> {
        if self.open.is_some() {
            return Err(EditorError::Group("redo with an open group"));
        }
        let mut command = self.undone.pop().ok_or(EditorError::NothingTo("redo"))?;
        if let Err(e) = command.apply(cx) {
            self.undone.push(command);
            return Err(e);
        }
        self.revision = self.revision.wrapping_add(1);
        self.done.push_back(command);
        self.remap(cx);
        Ok(())
    }

    /// Forgets the history.
    pub fn clear(&mut self) {
        self.done.clear();
        self.undone.clear();
        self.open = None;
        self.clean = Some(0);
        self.revision = self.revision.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NAME, TRANSFORM, from_euler_degrees, quat_value, vec3_value};
    use pragma_math::Vec3;
    use pragma_runtime::prelude::{Name, Transform, TypeRegistry};

    fn world() -> (World, Vec<Entity>) {
        let mut w = World::new();
        TypeRegistry::update(&mut w, |r| {
            r.register_component::<Transform>()?;
            r.register_component::<Name>()
        })
        .unwrap();
        let es = (0..3)
            .map(|i| {
                w.spawn_bundle((
                    Name::new(format!("e{i}")),
                    Transform::from_xyz(i as f32, 0.0, 0.0),
                ))
                .unwrap()
            })
            .collect();
        (w, es)
    }

    fn snapshot(w: &World, es: &[Entity]) -> Vec<(Option<Name>, Option<Transform>)> {
        es.iter()
            .map(|e| (w.get::<Name>(*e).cloned(), w.get::<Transform>(*e).copied()))
            .collect()
    }

    fn set(e: Entity, c: &str, f: &str, v: Value) -> Box<dyn EditorCommand> {
        Box::new(SetField::new(e, c, f, v))
    }

    fn text(s: &str) -> Value {
        Value::String(s.into())
    }

    #[test]
    fn undo_redo_round_trip_restores_world() {
        let (mut w, es) = world();
        let mut s = CommandStack::new(64);
        let start = snapshot(&w, &es);
        let mut states = vec![start.clone()];
        let mut cx = CommandCx::new(&mut w);
        let edits = [
            set(
                es[0],
                TRANSFORM,
                "translation",
                vec3_value(Vec3::new(5.0, 1.0, 0.0)),
            ),
            set(es[1], NAME, "", text("Crate")),
            set(
                es[2],
                TRANSFORM,
                "rotation",
                quat_value(from_euler_degrees([45.0, 0.0, 0.0])),
            ),
            set(es[0], TRANSFORM, "scale", vec3_value(Vec3::splat(2.0))),
            set(es[1], TRANSFORM, "translation.y", Value::F32(4.0)),
        ];
        for e in edits {
            s.execute(e, &mut cx).unwrap();
            states.push(snapshot(cx.world, &es));
        }
        for expected in states.iter().rev().skip(1) {
            s.undo(&mut cx).unwrap();
            assert_eq!(&snapshot(cx.world, &es), expected);
        }
        assert!(matches!(
            s.undo(&mut cx),
            Err(EditorError::NothingTo("undo"))
        ));
        for expected in states.iter().skip(1) {
            s.redo(&mut cx).unwrap();
            assert_eq!(&snapshot(cx.world, &es), expected);
        }
        assert!(matches!(
            s.redo(&mut cx),
            Err(EditorError::NothingTo("redo"))
        ));
    }

    #[test]
    fn failed_command_is_not_recorded() {
        let (mut w, es) = world();
        let mut s = CommandStack::new(64);
        let mut cx = CommandCx::new(&mut w);
        let bad = set(es[0], TRANSFORM, "scale", vec3_value(Vec3::ZERO));
        assert!(s.execute(bad, &mut cx).is_err());
        let unknown = set(es[0], "physics.Body", "mass", Value::F32(1.0));
        assert!(matches!(
            s.execute(unknown, &mut cx),
            Err(EditorError::Reflect(_))
        ));
        assert_eq!(s.undo_len(), 0);
        assert_eq!(s.revision(), 0);
    }

    #[test]
    fn group_merges_a_drag_into_one_step() {
        let (mut w, es) = world();
        let mut s = CommandStack::new(64);
        let before = snapshot(&w, &es);
        let mut cx = CommandCx::new(&mut w);
        s.begin_group("Move").unwrap();
        assert!(s.begin_group("again").is_err());
        for k in 0..20 {
            let v = vec3_value(Vec3::new(k as f32 * 0.1, 0.0, 0.0));
            s.execute(set(es[0], TRANSFORM, "translation", v), &mut cx)
                .unwrap();
            let v = vec3_value(Vec3::new(0.0, k as f32 * 0.1, 0.0));
            s.execute(set(es[1], TRANSFORM, "translation", v), &mut cx)
                .unwrap();
        }
        s.end_group().unwrap();
        assert_eq!(s.undo_len(), 1);
        assert_eq!(s.undo_label().as_deref(), Some("Move"));
        let after = snapshot(cx.world, &es);
        s.undo(&mut cx).unwrap();
        assert_eq!(snapshot(cx.world, &es), before);
        s.redo(&mut cx).unwrap();
        assert_eq!(snapshot(cx.world, &es), after);
    }

    #[test]
    fn merged_group_keeps_its_label_and_empty_group_is_nothing() {
        let (mut w, es) = world();
        let mut s = CommandStack::new(64);
        let mut cx = CommandCx::new(&mut w);
        s.begin_group("Nothing").unwrap();
        s.end_group().unwrap();
        assert_eq!(s.undo_len(), 0);
        s.begin_group("Drag").unwrap();
        for k in 0..5 {
            let v = vec3_value(Vec3::splat(k as f32 + 1.0));
            s.execute(set(es[0], TRANSFORM, "scale", v), &mut cx)
                .unwrap();
        }
        s.end_group().unwrap();
        assert_eq!(s.undo_label().as_deref(), Some("Drag"));
        let group = s
            .done
            .back()
            .unwrap()
            .as_any()
            .downcast_ref::<CommandGroup>()
            .unwrap();
        assert_eq!(group.len(), 1);
    }

    #[test]
    fn cancel_group_reverts() {
        let (mut w, es) = world();
        let mut s = CommandStack::new(64);
        let before = snapshot(&w, &es);
        let mut cx = CommandCx::new(&mut w);
        s.begin_group("Move").unwrap();
        for k in 0..3 {
            let v = vec3_value(Vec3::splat(k as f32 + 3.0));
            s.execute(set(es[2], TRANSFORM, "translation", v), &mut cx)
                .unwrap();
        }
        s.cancel_group(&mut cx).unwrap();
        assert_eq!(snapshot(cx.world, &es), before);
        assert_eq!(s.undo_len(), 0);
    }

    #[test]
    fn execute_clears_redo_and_limit_drops_oldest() {
        let (mut w, es) = world();
        let mut s = CommandStack::new(3);
        let mut cx = CommandCx::new(&mut w);
        for k in 0..5 {
            s.execute(set(es[0], NAME, "", text(&format!("n{k}"))), &mut cx)
                .unwrap();
        }
        assert_eq!(s.undo_len(), 3);
        s.undo(&mut cx).unwrap();
        assert_eq!(s.redo_len(), 1);
        s.execute(set(es[0], NAME, "", text("x")), &mut cx).unwrap();
        assert_eq!(s.redo_len(), 0);
        s.undo(&mut cx).unwrap();
        s.undo(&mut cx).unwrap();
        s.undo(&mut cx).unwrap();
        // n1 was dropped by the limit: the oldest kept step restores "n1".
        assert_eq!(cx.world.get::<Name>(es[0]).map(Name::as_str), Some("n1"));
    }

    #[test]
    fn undo_of_a_despawned_entity_fails_and_keeps_the_step() {
        let (mut w, es) = world();
        let mut s = CommandStack::new(8);
        {
            let mut cx = CommandCx::new(&mut w);
            s.execute(set(es[0], NAME, "", text("a")), &mut cx).unwrap();
        }
        w.despawn(es[0]).unwrap();
        let mut cx = CommandCx::new(&mut w);
        assert!(matches!(
            s.undo(&mut cx),
            Err(EditorError::MissingEntity(_))
        ));
        assert_eq!(s.undo_len(), 1);
    }
}
