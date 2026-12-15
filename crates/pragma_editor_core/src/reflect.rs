//! Field access through the runtime's type registry (DECISIONS.md #5, #13): the inspector, the
//! field commands and the gizmo read and write components by stable component name and field
//! path (`"translation"`, `"a.b[2].c"`) as runtime [`Value`]s. There is no editor-only
//! reflection.

use pragma_ecs::{Entity, World};
use pragma_math::{Quat, Vec3};
use pragma_runtime::reflect::{Reflect, ReflectError, TypeRegistry, Value};

use crate::EditorError;

/// The stable name of the runtime's `Transform`.
pub const TRANSFORM: &str = "pragma.Transform";
/// The stable name of the runtime's `Name`.
pub const NAME: &str = "pragma.Name";

impl From<ReflectError> for EditorError {
    fn from(e: ReflectError) -> Self {
        match e {
            ReflectError::NoSuchEntity { entity } => Self::MissingEntity(entity),
            other => Self::Reflect(other.to_string()),
        }
    }
}

/// Reads a field (`path` empty for the whole component).
///
/// # Errors
///
/// [`EditorError::MissingEntity`], [`EditorError::Reflect`] (an unknown component or path, a
/// missing component).
///
/// ```
/// use pragma_editor_core::{TRANSFORM, read_field, vec3_value};
/// use pragma_editor_core::pragma_runtime::prelude::{Transform, TypeRegistry};
/// use pragma_ecs::World;
/// use pragma_math::Vec3;
///
/// let mut world = World::new();
/// TypeRegistry::update(&mut world, |r| r.register_component::<Transform>())?;
/// let e = world.spawn_bundle((Transform::from_xyz(1.0, 2.0, 3.0),))?;
/// assert_eq!(read_field(&world, e, TRANSFORM, "translation")?, vec3_value(Vec3::new(1.0, 2.0, 3.0)));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn read_field(
    world: &World,
    entity: Entity,
    component: &str,
    path: &str,
) -> Result<Value, EditorError> {
    if !world.contains(entity) {
        return Err(EditorError::MissingEntity(entity));
    }
    Ok(TypeRegistry::from_world(world).read_field(world, entity, component, path)?)
}

/// Writes a field after the editor's own checks (finite numbers; a transform's scale without a
/// zero component) and returns the old value. The registry checks read-only fields and ranges
/// and writes atomically.
///
/// # Errors
///
/// [`EditorError::InvalidValue`] and the registry's errors; nothing is written then.
pub fn write_field(
    world: &mut World,
    entity: Entity,
    component: &str,
    path: &str,
    value: &Value,
) -> Result<Value, EditorError> {
    check_value(component, path, value)?;
    if !world.contains(entity) {
        return Err(EditorError::MissingEntity(entity));
    }
    Ok(TypeRegistry::from_world(world).write_field(world, entity, component, path, value)?)
}

fn finite(value: &Value) -> bool {
    match value {
        Value::F32(v) => v.is_finite(),
        Value::F64(v) => v.is_finite(),
        Value::Struct(fields) | Value::Enum { fields, .. } => fields.iter().all(|(_, v)| finite(v)),
        Value::List(items) => items.iter().all(finite),
        Value::Option(Some(v)) => finite(v),
        _ => true,
    }
}

fn check_value(component: &str, path: &str, value: &Value) -> Result<(), EditorError> {
    let invalid = |reason| EditorError::InvalidValue {
        field: format!("{component}.{path}"),
        reason,
    };
    if !finite(value) {
        return Err(invalid("not finite"));
    }
    if component == TRANSFORM
        && path == "scale"
        && value_vec3(value).is_some_and(|s| s.x == 0.0 || s.y == 0.0 || s.z == 0.0)
    {
        return Err(invalid("a zero scale cannot be undone by the hierarchy"));
    }
    Ok(())
}

/// A vector as a value (`math.Vec3`: a struct of `x`, `y`, `z`).
#[must_use]
pub fn vec3_value(v: Vec3) -> Value {
    v.to_value()
}

/// A rotation as a value (`math.Quat`).
#[must_use]
pub fn quat_value(q: Quat) -> Value {
    q.to_value()
}

fn field_f32(fields: &[(String, Value)], name: &str) -> Option<f32> {
    fields
        .iter()
        .find(|(n, _)| n == name)
        .and_then(|(_, v)| match v {
            Value::F32(f) => Some(*f),
            #[allow(clippy::cast_possible_truncation)]
            Value::F64(f) => Some(*f as f32),
            _ => None,
        })
}

/// The vector of a `math.Vec3` value.
///
/// ```
/// use pragma_editor_core::{value_vec3, vec3_value};
/// use pragma_math::Vec3;
/// assert_eq!(value_vec3(&vec3_value(Vec3::X)), Some(Vec3::X));
/// ```
#[must_use]
pub fn value_vec3(v: &Value) -> Option<Vec3> {
    let Value::Struct(f) = v else { return None };
    Some(Vec3::new(
        field_f32(f, "x")?,
        field_f32(f, "y")?,
        field_f32(f, "z")?,
    ))
}

/// The rotation of a `math.Quat` value.
#[must_use]
pub fn value_quat(v: &Value) -> Option<Quat> {
    let Value::Struct(f) = v else { return None };
    Some(Quat::from_xyzw(
        field_f32(f, "x")?,
        field_f32(f, "y")?,
        field_f32(f, "z")?,
        field_f32(f, "w")?,
    ))
}

/// A short display of a value for the log: numbers with three decimals, vectors in brackets.
///
/// ```
/// use pragma_editor_core::{describe, vec3_value};
/// use pragma_math::Vec3;
/// assert_eq!(describe(&vec3_value(Vec3::new(1.0, 2.0, 3.0))), "(1.000, 2.000, 3.000)");
/// ```
#[must_use]
pub fn describe(v: &Value) -> String {
    match v {
        Value::Bool(b) => b.to_string(),
        Value::I64(i) => i.to_string(),
        Value::U64(u) => u.to_string(),
        Value::F32(f) => format!("{f:.3}"),
        Value::F64(f) => format!("{f:.3}"),
        Value::String(s) => format!("{s:?}"),
        Value::Entity(e) => format!("{}v{}", e.index(), e.generation()),
        Value::Struct(fields) => {
            if let Some(q) = value_quat(v) {
                let [y, p, r] = euler_degrees(q);
                return format!("yaw {y:.1}° pitch {p:.1}° roll {r:.1}°");
            }
            let parts: Vec<String> = fields.iter().map(|(_, v)| describe(v)).collect();
            format!("({})", parts.join(", "))
        }
        Value::Enum { variant, .. } => variant.clone(),
        Value::List(items) => format!("[{} items]", items.len()),
        Value::Option(None) => "none".to_owned(),
        Value::Option(Some(v)) => describe(v),
        _ => String::from("?"),
    }
}

/// A rotation as Euler angles in degrees: `[yaw, pitch, roll]` (the inspector's view of a
/// rotation).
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

#[cfg(test)]
mod tests {
    use super::*;
    use pragma_runtime::prelude::{Name, Transform};

    fn world() -> (World, Entity) {
        let mut w = World::new();
        TypeRegistry::update(&mut w, |r| {
            r.register_component::<Transform>()?;
            r.register_component::<Name>()
        })
        .unwrap();
        let e = w
            .spawn_bundle((Name::new("Crate"), Transform::IDENTITY))
            .unwrap();
        (w, e)
    }

    #[test]
    fn write_returns_old_and_rejects_bad_values() {
        let (mut w, e) = world();
        let old = write_field(&mut w, e, TRANSFORM, "translation", &vec3_value(Vec3::X)).unwrap();
        assert_eq!(value_vec3(&old), Some(Vec3::ZERO));
        let nan = vec3_value(Vec3::new(f32::NAN, 0.0, 0.0));
        assert!(matches!(
            write_field(&mut w, e, TRANSFORM, "translation", &nan),
            Err(EditorError::InvalidValue { .. })
        ));
        assert!(matches!(
            write_field(
                &mut w,
                e,
                TRANSFORM,
                "scale",
                &vec3_value(Vec3::new(1.0, 0.0, 1.0))
            ),
            Err(EditorError::InvalidValue { .. })
        ));
        assert!(matches!(
            write_field(&mut w, e, TRANSFORM, "skew", &Value::F32(1.0)),
            Err(EditorError::Reflect(_))
        ));
        assert_eq!(w.get::<Transform>(e).unwrap().translation, Vec3::X);
        let name = read_field(&w, e, NAME, "").unwrap();
        assert_eq!(name, Value::String("Crate".into()));
        w.despawn(e).unwrap();
        assert!(matches!(
            read_field(&w, e, NAME, ""),
            Err(EditorError::MissingEntity(_))
        ));
    }

    #[test]
    fn euler_round_trip_and_describe() {
        for a in [[10.0, 20.0, 30.0], [-45.0, 5.0, 0.0], [170.0, -60.0, 90.0]] {
            let back = euler_degrees(from_euler_degrees(a));
            for (x, y) in a.iter().zip(back) {
                assert!((x - y).abs() < 1e-2, "{a:?} -> {back:?}");
            }
        }
        let q = quat_value(from_euler_degrees([30.0, 0.0, 0.0]));
        assert!(describe(&q).starts_with("yaw 30.0°"));
        assert!(value_quat(&q).is_some());
    }
}
