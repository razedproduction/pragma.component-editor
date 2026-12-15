//! Field access to components: the seam the inspector and the field commands go through.
//!
//! The inspector edits components through the runtime's type registry with field access
//! (DECISIONS.md #5, engine DECISIONS #7). Until that registry lands (runtime slice E3), the
//! editor reaches components through [`ComponentAccess`], a narrow trait the registry's field
//! access implements with one generic adapter; the built-in accessors here ([`TransformAccess`],
//! [`NameAccess`]) are the bridge until then (DECISIONS.md #8).

use pragma_ecs::{Entity, World};
use pragma_math::{Quat, Vec3};
use pragma_runtime::prelude::Transform;

use crate::EditorError;

/// The kind of a field's value, which picks its editor in the property grid.
///
/// ```
/// use pragma_editor_core::FieldKind;
/// assert_eq!(FieldKind::Vec3.name(), "vec3");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldKind {
    /// A check box.
    Bool,
    /// An integer.
    Int,
    /// A float.
    Float,
    /// Three floats.
    Vec3,
    /// A rotation, edited as Euler angles in degrees (yaw, pitch, roll).
    Quat,
    /// A line of text.
    Text,
}

impl FieldKind {
    /// A short name for messages.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Float => "float",
            Self::Vec3 => "vec3",
            Self::Quat => "quat",
            Self::Text => "text",
        }
    }
}

/// A field's value.
///
/// ```
/// use pragma_editor_core::{FieldKind, FieldValue};
/// use pragma_math::Vec3;
///
/// let v = FieldValue::Vec3(Vec3::new(1.0, 2.0, 3.0));
/// assert_eq!(v.kind(), FieldKind::Vec3);
/// assert_eq!(v.to_string(), "(1.000, 2.000, 3.000)");
/// ```
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum FieldValue {
    /// A boolean.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A float.
    Float(f32),
    /// A vector.
    Vec3(Vec3),
    /// A rotation.
    Quat(Quat),
    /// Text.
    Text(String),
}

impl FieldValue {
    /// The value's kind.
    #[must_use]
    pub const fn kind(&self) -> FieldKind {
        match self {
            Self::Bool(_) => FieldKind::Bool,
            Self::Int(_) => FieldKind::Int,
            Self::Float(_) => FieldKind::Float,
            Self::Vec3(_) => FieldKind::Vec3,
            Self::Quat(_) => FieldKind::Quat,
            Self::Text(_) => FieldKind::Text,
        }
    }
}

impl core::fmt::Display for FieldValue {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Bool(v) => write!(f, "{v}"),
            Self::Int(v) => write!(f, "{v}"),
            Self::Float(v) => write!(f, "{v:.3}"),
            Self::Vec3(v) => write!(f, "({:.3}, {:.3}, {:.3})", v.x, v.y, v.z),
            Self::Quat(q) => {
                let [y, p, r] = euler_degrees(*q);
                write!(f, "yaw {y:.1}° pitch {p:.1}° roll {r:.1}°")
            }
            Self::Text(v) => write!(f, "{v:?}"),
        }
    }
}

/// A rotation as Euler angles in degrees: `[yaw, pitch, roll]` (the inspector's view of a
/// [`FieldKind::Quat`]).
///
/// ```
/// use pragma_editor_core::{euler_degrees, from_euler_degrees};
/// let q = from_euler_degrees([30.0, 0.0, 0.0]);
/// let [yaw, pitch, roll] = euler_degrees(q);
/// assert!((yaw - 30.0).abs() < 1e-3 && pitch.abs() < 1e-3 && roll.abs() < 1e-3);
/// ```
#[must_use]
pub fn euler_degrees(q: Quat) -> [f32; 3] {
    let (y, p, r) = q.to_euler();
    [y.to_degrees(), p.to_degrees(), r.to_degrees()]
}

/// The rotation of Euler angles in degrees `[yaw, pitch, roll]`.
#[must_use]
pub fn from_euler_degrees(angles: [f32; 3]) -> Quat {
    let [y, p, r] = angles;
    Quat::from_euler(y.to_radians(), p.to_radians(), r.to_radians())
}

/// A field's description: its name, kind and how the property grid edits it.
///
/// ```
/// use pragma_editor_core::{FieldInfo, FieldKind};
/// const F: FieldInfo = FieldInfo::new("speed", FieldKind::Float).with_speed(0.1);
/// assert_eq!(F.speed, 0.1);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct FieldInfo {
    /// The field's name, stable (scenes and commands refer to it).
    pub name: &'static str,
    /// Its kind.
    pub kind: FieldKind,
    /// The drag speed of numeric editors, per pixel.
    pub speed: f32,
}

impl FieldInfo {
    /// A field with the default drag speed (0.01 per pixel).
    #[must_use]
    pub const fn new(name: &'static str, kind: FieldKind) -> Self {
        Self {
            name,
            kind,
            speed: 0.01,
        }
    }

    /// With a drag speed.
    #[must_use]
    pub const fn with_speed(mut self, speed: f32) -> Self {
        self.speed = speed;
        self
    }
}

/// Reading and writing a component's fields by name: what the inspector and
/// [`SetField`](crate::SetField) need from reflection, and what the runtime's type registry
/// implements (DECISIONS.md #5, #8).
///
/// ```
/// use pragma_editor_core::{ComponentAccess, FieldValue, TransformAccess};
/// use pragma_ecs::World;
/// use pragma_math::Vec3;
/// use pragma_runtime::prelude::Transform;
///
/// let mut world = World::new();
/// let e = world.spawn_bundle((Transform::IDENTITY,))?;
/// let t = TransformAccess;
/// t.set(&mut world, e, "translation", &FieldValue::Vec3(Vec3::X))?;
/// assert_eq!(t.get(&world, e, "translation")?, FieldValue::Vec3(Vec3::X));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub trait ComponentAccess: Send + Sync + 'static {
    /// The component's stable name (`"transform"`).
    fn name(&self) -> &'static str;

    /// Its fields, in display order.
    fn fields(&self) -> &'static [FieldInfo];

    /// Whether `entity` has the component.
    fn present(&self, world: &World, entity: Entity) -> bool;

    /// Reads a field.
    ///
    /// # Errors
    ///
    /// [`EditorError::MissingEntity`], [`EditorError::MissingComponent`],
    /// [`EditorError::UnknownField`].
    fn get(&self, world: &World, entity: Entity, field: &str) -> Result<FieldValue, EditorError>;

    /// Writes a field.
    ///
    /// # Errors
    ///
    /// As [`get`](Self::get), and [`EditorError::TypeMismatch`] or
    /// [`EditorError::InvalidValue`] for a value the field does not take.
    fn set(
        &self,
        world: &mut World,
        entity: Entity,
        field: &str,
        value: &FieldValue,
    ) -> Result<(), EditorError>;

    /// The field's description.
    fn field(&self, name: &str) -> Option<&'static FieldInfo> {
        self.fields().iter().find(|f| f.name == name)
    }
}

impl core::fmt::Debug for dyn ComponentAccess {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ComponentAccess")
            .field("name", &self.name())
            .finish()
    }
}

fn missing(world: &World, entity: Entity, component: &str) -> EditorError {
    if world.contains(entity) {
        EditorError::MissingComponent {
            entity,
            component: component.to_owned(),
        }
    } else {
        EditorError::MissingEntity(entity)
    }
}

fn unknown(component: &str, field: &str) -> EditorError {
    EditorError::UnknownField {
        component: component.to_owned(),
        field: field.to_owned(),
    }
}

fn mismatch(field: &str, expected: FieldKind, found: &FieldValue) -> EditorError {
    EditorError::TypeMismatch {
        field: field.to_owned(),
        expected: expected.name(),
        found: found.kind().name(),
    }
}

/// The transform: `translation`, `rotation` and `scale` (the runtime's [`Transform`]).
///
/// Rejects non-finite values, a zero scale component and a rotation that cannot be normalized.
#[derive(Debug, Clone, Copy, Default)]
pub struct TransformAccess;

/// The transform's fields.
pub const TRANSFORM_FIELDS: &[FieldInfo] = &[
    FieldInfo::new("translation", FieldKind::Vec3).with_speed(0.02),
    FieldInfo::new("rotation", FieldKind::Quat).with_speed(0.5),
    FieldInfo::new("scale", FieldKind::Vec3).with_speed(0.01),
];

impl ComponentAccess for TransformAccess {
    fn name(&self) -> &'static str {
        "transform"
    }

    fn fields(&self) -> &'static [FieldInfo] {
        TRANSFORM_FIELDS
    }

    fn present(&self, world: &World, entity: Entity) -> bool {
        world.get::<Transform>(entity).is_some()
    }

    fn get(&self, world: &World, entity: Entity, field: &str) -> Result<FieldValue, EditorError> {
        let t = world
            .get::<Transform>(entity)
            .ok_or_else(|| missing(world, entity, self.name()))?;
        match field {
            "translation" => Ok(FieldValue::Vec3(t.translation)),
            "rotation" => Ok(FieldValue::Quat(t.rotation)),
            "scale" => Ok(FieldValue::Vec3(t.scale)),
            _ => Err(unknown(self.name(), field)),
        }
    }

    fn set(
        &self,
        world: &mut World,
        entity: Entity,
        field: &str,
        value: &FieldValue,
    ) -> Result<(), EditorError> {
        let invalid = |reason| EditorError::InvalidValue {
            field: field.to_owned(),
            reason,
        };
        // Validate before touching the component.
        let apply: Box<dyn FnOnce(&mut Transform)> = match (field, value) {
            ("translation", FieldValue::Vec3(v)) => {
                if !v.is_finite() {
                    return Err(invalid("not finite"));
                }
                let v = *v;
                Box::new(move |t| t.translation = v)
            }
            ("scale", FieldValue::Vec3(v)) => {
                if !v.is_finite() {
                    return Err(invalid("not finite"));
                }
                if v.x == 0.0 || v.y == 0.0 || v.z == 0.0 {
                    return Err(invalid("a zero scale cannot be undone by the hierarchy"));
                }
                let v = *v;
                Box::new(move |t| t.scale = v)
            }
            ("rotation", FieldValue::Quat(q)) => {
                let q = q.try_normalize().ok_or_else(|| invalid("not a rotation"))?;
                Box::new(move |t| t.rotation = q)
            }
            ("translation" | "scale", other) => {
                return Err(mismatch(field, FieldKind::Vec3, other));
            }
            ("rotation", other) => return Err(mismatch(field, FieldKind::Quat, other)),
            _ => return Err(unknown(self.name(), field)),
        };
        if !world.contains(entity) {
            return Err(EditorError::MissingEntity(entity));
        }
        let t =
            world
                .get_mut::<Transform>(entity)
                .ok_or_else(|| EditorError::MissingComponent {
                    entity,
                    component: "transform".to_owned(),
                })?;
        apply(t);
        Ok(())
    }
}

/// A display name for an entity: the hierarchy's label and the inspector's first field.
///
/// The runtime has no name component yet; the editor's goes away when it gets one
/// (DECISIONS.md #8).
///
/// ```
/// use pragma_editor_core::Name;
/// assert_eq!(Name::new("Crate").as_str(), "Crate");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Name(pub String);

impl Name {
    /// A name.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The [`Name`] component: one `name` field.
#[derive(Debug, Clone, Copy, Default)]
pub struct NameAccess;

/// The name's fields.
pub const NAME_FIELDS: &[FieldInfo] = &[FieldInfo::new("name", FieldKind::Text)];

impl ComponentAccess for NameAccess {
    fn name(&self) -> &'static str {
        "name"
    }

    fn fields(&self) -> &'static [FieldInfo] {
        NAME_FIELDS
    }

    fn present(&self, world: &World, entity: Entity) -> bool {
        world.get::<Name>(entity).is_some()
    }

    fn get(&self, world: &World, entity: Entity, field: &str) -> Result<FieldValue, EditorError> {
        let n = world
            .get::<Name>(entity)
            .ok_or_else(|| missing(world, entity, self.name()))?;
        match field {
            "name" => Ok(FieldValue::Text(n.0.clone())),
            _ => Err(unknown(self.name(), field)),
        }
    }

    fn set(
        &self,
        world: &mut World,
        entity: Entity,
        field: &str,
        value: &FieldValue,
    ) -> Result<(), EditorError> {
        let text = match (field, value) {
            ("name", FieldValue::Text(t)) => t.clone(),
            ("name", other) => return Err(mismatch(field, FieldKind::Text, other)),
            _ => return Err(unknown(self.name(), field)),
        };
        if !world.contains(entity) {
            return Err(EditorError::MissingEntity(entity));
        }
        let n = world
            .get_mut::<Name>(entity)
            .ok_or_else(|| EditorError::MissingComponent {
                entity,
                component: "name".to_owned(),
            })?;
        n.0 = text;
        Ok(())
    }
}

/// The components the inspector can show, by stable name, in registration order.
///
/// ```
/// use pragma_editor_core::{Inspectors, Name};
/// use pragma_ecs::World;
/// use pragma_runtime::prelude::Transform;
///
/// let mut world = World::new();
/// let e = world.spawn_bundle((Name::new("Crate"), Transform::IDENTITY))?;
/// let inspectors = Inspectors::with_builtins();
/// let names: Vec<_> = inspectors.on(&world, e).map(|a| a.name()).collect();
/// assert_eq!(names, ["name", "transform"]);
/// # Ok::<(), pragma_ecs::EcsError>(())
/// ```
#[derive(Debug, Default)]
pub struct Inspectors {
    accessors: Vec<Box<dyn ComponentAccess>>,
}

impl Inspectors {
    /// No accessors.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The built-in accessors: [`NameAccess`], [`TransformAccess`].
    #[must_use]
    pub fn with_builtins() -> Self {
        let mut s = Self::new();
        s.register(NameAccess);
        s.register(TransformAccess);
        s
    }

    /// Registers an accessor; one under the same name is replaced.
    pub fn register(&mut self, access: impl ComponentAccess) {
        let name = access.name();
        self.accessors.retain(|a| a.name() != name);
        self.accessors.push(Box::new(access));
    }

    /// The accessor of a component.
    #[must_use]
    pub fn get(&self, component: &str) -> Option<&dyn ComponentAccess> {
        self.accessors
            .iter()
            .find(|a| a.name() == component)
            .map(AsRef::as_ref)
    }

    /// The accessors of the components `entity` has.
    pub fn on<'a>(
        &'a self,
        world: &'a World,
        entity: Entity,
    ) -> impl Iterator<Item = &'a dyn ComponentAccess> + 'a {
        self.accessors
            .iter()
            .map(AsRef::as_ref)
            .filter(move |a| a.present(world, entity))
    }

    /// Reads a field.
    ///
    /// # Errors
    ///
    /// [`EditorError::UnknownComponent`] and the accessor's errors.
    pub fn get_field(
        &self,
        world: &World,
        entity: Entity,
        component: &str,
        field: &str,
    ) -> Result<FieldValue, EditorError> {
        self.get(component)
            .ok_or_else(|| EditorError::UnknownComponent(component.to_owned()))?
            .get(world, entity, field)
    }

    /// Writes a field.
    ///
    /// # Errors
    ///
    /// [`EditorError::UnknownComponent`] and the accessor's errors.
    pub fn set_field(
        &self,
        world: &mut World,
        entity: Entity,
        component: &str,
        field: &str,
        value: &FieldValue,
    ) -> Result<(), EditorError> {
        self.get(component)
            .ok_or_else(|| EditorError::UnknownComponent(component.to_owned()))?
            .set(world, entity, field, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transform_rejects_bad_values_without_writing() {
        let mut w = World::new();
        let e = w.spawn_bundle((Transform::IDENTITY,)).unwrap();
        let t = TransformAccess;
        let nan = FieldValue::Vec3(Vec3::new(f32::NAN, 0.0, 0.0));
        assert!(matches!(
            t.set(&mut w, e, "translation", &nan),
            Err(EditorError::InvalidValue { .. })
        ));
        assert!(matches!(
            t.set(
                &mut w,
                e,
                "scale",
                &FieldValue::Vec3(Vec3::new(1.0, 0.0, 1.0))
            ),
            Err(EditorError::InvalidValue { .. })
        ));
        assert!(matches!(
            t.set(&mut w, e, "rotation", &FieldValue::Float(1.0)),
            Err(EditorError::TypeMismatch { .. })
        ));
        assert!(matches!(
            t.get(&w, e, "skew"),
            Err(EditorError::UnknownField { .. })
        ));
        assert_eq!(w.get::<Transform>(e), Some(&Transform::IDENTITY));
    }

    #[test]
    fn rotation_is_normalized() {
        let mut w = World::new();
        let e = w.spawn_bundle((Transform::IDENTITY,)).unwrap();
        let q = Quat::from_xyzw(0.0, 0.0, 0.0, 2.0);
        TransformAccess
            .set(&mut w, e, "rotation", &FieldValue::Quat(q))
            .unwrap();
        assert!(w.get::<Transform>(e).unwrap().rotation.is_normalized());
    }

    #[test]
    fn missing_entity_and_component() {
        let mut w = World::new();
        let e = w.spawn().unwrap();
        assert!(matches!(
            NameAccess.get(&w, e, "name"),
            Err(EditorError::MissingComponent { .. })
        ));
        w.despawn(e).unwrap();
        assert!(matches!(
            NameAccess.get(&w, e, "name"),
            Err(EditorError::MissingEntity(_))
        ));
        let i = Inspectors::with_builtins();
        assert!(matches!(
            i.get_field(&w, e, "physics", "mass"),
            Err(EditorError::UnknownComponent(_))
        ));
    }

    #[test]
    fn euler_round_trip() {
        for a in [[10.0, 20.0, 30.0], [-45.0, 5.0, 0.0], [170.0, -60.0, 90.0]] {
            let back = euler_degrees(from_euler_degrees(a));
            for (x, y) in a.iter().zip(back) {
                assert!((x - y).abs() < 1e-2, "{a:?} -> {back:?}");
            }
        }
    }
}
