//! The selection: one or many entities, with a primary one, and change notifications.

use pragma_ecs::{Entity, World};

/// How a click changes the selection.
///
/// ```
/// use pragma_editor_core::SelectMode;
/// assert_ne!(SelectMode::Replace, SelectMode::Toggle);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum SelectMode {
    /// The entity becomes the whole selection (a plain click).
    #[default]
    Replace,
    /// The entity is added, and becomes the primary one (Shift).
    Add,
    /// The entity is added or removed (Ctrl).
    Toggle,
}

/// What changed in the selection, for panels that follow it.
///
/// ```
/// use pragma_editor_core::{Selection, SelectionChange, SelectMode};
/// use pragma_ecs::World;
///
/// let mut world = World::new();
/// let e = world.spawn()?;
/// let mut selection = Selection::new();
/// selection.select(e, SelectMode::Replace);
/// assert_eq!(selection.take_changes(), vec![SelectionChange::Selected(e)]);
/// # Ok::<(), pragma_ecs::EcsError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SelectionChange {
    /// An entity joined the selection.
    Selected(Entity),
    /// An entity left it.
    Deselected(Entity),
}

/// The selected entities, in selection order; the last one is the **primary** (the gizmo and the
/// inspector follow it).
///
/// Changes are recorded as [`SelectionChange`]s until [`take_changes`](Self::take_changes), and
/// bump a [`generation`](Self::generation) so panels can tell a changed selection cheaply.
///
/// ```
/// use pragma_editor_core::{Selection, SelectMode};
/// use pragma_ecs::World;
///
/// let mut world = World::new();
/// let (a, b) = (world.spawn()?, world.spawn()?);
/// let mut s = Selection::new();
/// s.select(a, SelectMode::Replace);
/// s.select(b, SelectMode::Add);
/// assert_eq!(s.entities(), &[a, b]);
/// assert_eq!(s.primary(), Some(b));
/// s.select(a, SelectMode::Toggle);
/// assert_eq!(s.entities(), &[b]);
/// # Ok::<(), pragma_ecs::EcsError>(())
/// ```
#[derive(Debug, Clone, Default)]
pub struct Selection {
    entities: Vec<Entity>,
    changes: Vec<SelectionChange>,
    generation: u64,
}

impl Selection {
    /// An empty selection.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The selected entities in selection order.
    #[must_use]
    pub fn entities(&self) -> &[Entity] {
        &self.entities
    }

    /// The primary entity: the last selected.
    #[must_use]
    pub fn primary(&self) -> Option<Entity> {
        self.entities.last().copied()
    }

    /// Whether `entity` is selected.
    #[must_use]
    pub fn contains(&self, entity: Entity) -> bool {
        self.entities.contains(&entity)
    }

    /// Whether nothing is selected.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// The number of selected entities.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    /// Bumped by every change.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn bump(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    fn remove_at(&mut self, entity: Entity) -> bool {
        let before = self.entities.len();
        self.entities.retain(|e| *e != entity);
        let removed = self.entities.len() != before;
        if removed {
            self.changes.push(SelectionChange::Deselected(entity));
        }
        removed
    }

    /// Selects `entity` by `mode`.
    pub fn select(&mut self, entity: Entity, mode: SelectMode) {
        match mode {
            SelectMode::Replace => {
                if self.entities == [entity] {
                    return;
                }
                let old = std::mem::take(&mut self.entities);
                for e in old {
                    if e != entity {
                        self.changes.push(SelectionChange::Deselected(e));
                    }
                }
                self.entities.push(entity);
                self.changes.push(SelectionChange::Selected(entity));
            }
            SelectMode::Add => {
                if self.primary() == Some(entity) {
                    return;
                }
                let was = self.entities.contains(&entity);
                self.entities.retain(|e| *e != entity);
                self.entities.push(entity);
                if !was {
                    self.changes.push(SelectionChange::Selected(entity));
                }
            }
            SelectMode::Toggle => {
                if !self.remove_at(entity) {
                    self.entities.push(entity);
                    self.changes.push(SelectionChange::Selected(entity));
                }
            }
        }
        self.bump();
    }

    /// Selects exactly `entities` (a box selection, an undo of a selection), in order.
    pub fn set(&mut self, entities: &[Entity]) {
        if self.entities == entities {
            return;
        }
        let old = std::mem::take(&mut self.entities);
        for e in &old {
            if !entities.contains(e) {
                self.changes.push(SelectionChange::Deselected(*e));
            }
        }
        for e in entities {
            if !self.entities.contains(e) {
                self.entities.push(*e);
                if !old.contains(e) {
                    self.changes.push(SelectionChange::Selected(*e));
                }
            }
        }
        self.bump();
    }

    /// Maps every selected entity through `map` (entities respawned under new ids after a
    /// restore or an undo).
    pub fn remap(&mut self, map: &mut dyn FnMut(Entity) -> Entity) {
        let mapped: Vec<Entity> = self.entities.iter().map(|&e| map(e)).collect();
        self.set(&mapped);
    }

    /// Removes `entity` from the selection.
    pub fn deselect(&mut self, entity: Entity) {
        if self.remove_at(entity) {
            self.bump();
        }
    }

    /// Clears the selection.
    pub fn clear(&mut self) {
        if self.entities.is_empty() {
            return;
        }
        for e in std::mem::take(&mut self.entities) {
            self.changes.push(SelectionChange::Deselected(e));
        }
        self.bump();
    }

    /// Drops entities the world no longer has (after an undo of a spawn, a despawn by a system).
    pub fn retain_alive(&mut self, world: &World) {
        let dead: Vec<Entity> = self
            .entities
            .iter()
            .copied()
            .filter(|e| !world.contains(*e))
            .collect();
        for e in dead {
            self.deselect(e);
        }
    }

    /// The changes since the last call.
    pub fn take_changes(&mut self) -> Vec<SelectionChange> {
        std::mem::take(&mut self.changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn three() -> (World, [Entity; 3]) {
        let mut w = World::new();
        let es = [w.spawn().unwrap(), w.spawn().unwrap(), w.spawn().unwrap()];
        (w, es)
    }

    #[test]
    fn replace_add_toggle() {
        let (_, [a, b, c]) = three();
        let mut s = Selection::new();
        s.select(a, SelectMode::Replace);
        s.select(b, SelectMode::Add);
        s.select(c, SelectMode::Add);
        assert_eq!(s.entities(), &[a, b, c]);
        // Adding an already selected one makes it primary.
        s.select(a, SelectMode::Add);
        assert_eq!(s.entities(), &[b, c, a]);
        s.select(c, SelectMode::Toggle);
        assert_eq!(s.entities(), &[b, a]);
        s.select(b, SelectMode::Replace);
        assert_eq!(s.entities(), &[b]);
        let changes = s.take_changes();
        assert!(changes.contains(&SelectionChange::Deselected(a)));
        assert!(!changes.contains(&SelectionChange::Deselected(b)));
    }

    #[test]
    fn generation_only_on_change() {
        let (_, [a, ..]) = three();
        let mut s = Selection::new();
        s.select(a, SelectMode::Replace);
        let g = s.generation();
        s.select(a, SelectMode::Replace);
        s.set(&[a]);
        assert_eq!(s.generation(), g);
        s.clear();
        assert_ne!(s.generation(), g);
    }

    #[test]
    fn retain_alive_drops_despawned() {
        let (mut w, [a, b, _]) = three();
        let mut s = Selection::new();
        s.set(&[a, b]);
        w.despawn(a).unwrap();
        s.retain_alive(&w);
        assert_eq!(s.entities(), &[b]);
    }
}
