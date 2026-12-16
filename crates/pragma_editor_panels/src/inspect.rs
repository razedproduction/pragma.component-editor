//! The adapter from the runtime's type registry to the UI's `Inspect` protocol (DECISIONS.md
//! #13): an entity's reflected components become a `PropertyTree` for the property grid, and the
//! grid's edits come back as (component, field path, `Value`) for `SetField` commands.
//!
//! A property path starts with the component's stable name (`pragma.Transform`), then the field
//! path inside it (`translation`, `materials[2].color`). Vectors (`math.Vec2..4`, `math.DVec2..4`)
//! are vector editors, or color editors when the field is marked `color`; `math.Quat` is edited as
//! Euler angles in degrees; structs are groups; enums are enumerations with their variant's fields
//! as children; lists and options are shown with their elements (adding and removing elements
//! is M2). Field metadata gives ranges, steps, units, labels, tooltips, hidden and read-only.

use pragma_editor_core::pragma_ecs::{Entity, World};
use pragma_editor_core::pragma_runtime::reflect::{
    FieldMeta, PrimitiveKind, TypeInfo, TypeKind, TypeRegistry, Value,
};
use pragma_editor_core::{euler_degrees, from_euler_degrees, quat_value, value_quat};
use pragma_ui::widgets::inspect::{
    PathSegment, Property, PropertyPath, PropertyTree, PropertyValue,
};

/// How a property's edited value turns back into a runtime value.
#[derive(Debug, Clone, PartialEq)]
enum Conv {
    Bool,
    I64,
    U64,
    F32,
    F64,
    Text,
    /// A vector of `n` components named `x`, `y`, `z`, `w`; `f64` or `f32`.
    Vector {
        n: usize,
        wide: bool,
    },
    /// A rotation edited as Euler angles in degrees.
    Euler,
    /// A unit enum variant by index.
    Enum(Vec<&'static str>),
}

/// An entity's inspector: the property tree and how to turn its edits into field writes.
#[derive(Debug, Clone, Default)]
pub struct InspectorModel {
    /// The tree for the property grid.
    pub tree: PropertyTree,
    convs: Vec<(PropertyPath, Conv)>,
}

/// A field write an edit asks for.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct FieldWrite {
    /// The component's stable name.
    pub component: String,
    /// The field path inside it (`""` for the whole component).
    pub path: String,
    /// The new value.
    pub value: Value,
}

const VECTORS: [(&str, usize, bool); 6] = [
    ("math.Vec2", 2, false),
    ("math.Vec3", 3, false),
    ("math.Vec4", 4, false),
    ("math.DVec2", 2, true),
    ("math.DVec3", 3, true),
    ("math.DVec4", 4, true),
];
const AXES: [&str; 4] = ["x", "y", "z", "w"];
const DEPTH_LIMIT: usize = 12;

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::F32(f) => Some(f64::from(*f)),
        Value::F64(f) => Some(*f),
        #[allow(clippy::cast_precision_loss)]
        Value::I64(i) => Some(*i as f64),
        #[allow(clippy::cast_precision_loss)]
        Value::U64(u) => Some(*u as f64),
        _ => None,
    }
}

fn field<'v>(fields: &'v [(String, Value)], name: &str) -> Option<&'v Value> {
    fields.iter().find(|(n, _)| n == name).map(|(_, v)| v)
}

/// Whether a component or field name is shown as such or prettified: `pragma.Transform` →
/// `Transform`, `half_extents` → `Half extents`.
#[must_use]
pub fn pretty(name: &str) -> String {
    let short = name.rsplit('.').next().unwrap_or(name);
    let mut out = String::with_capacity(short.len());
    for (i, c) in short.chars().enumerate() {
        if c == '_' {
            out.push(' ');
        } else if i == 0 {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Labels longer than this get a tooltip with the whole label.
const LONG_LABEL: usize = 14;

struct Builder<'a> {
    world: &'a World,
    convs: Vec<(PropertyPath, Conv)>,
}

impl Builder<'_> {
    fn decorate(mut p: Property, meta: &FieldMeta, read_only: bool) -> Property {
        p.read_only = read_only || meta.is_read_only();
        p.hidden = meta.is_hidden();
        if let Some(u) = meta.unit() {
            p.unit = Some(u.to_owned());
        }
        if let Some(t) = meta.tooltip() {
            p.tooltip = Some(t.to_owned());
        }
        if let Some(l) = meta.label() {
            l.clone_into(&mut p.name);
        }
        // The name column is narrow: a long label is cut, and the tooltip carries it whole.
        if p.tooltip.is_none() && p.name.chars().count() > LONG_LABEL {
            p.tooltip = Some(p.name.clone());
        }
        p
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn build(
        &mut self,
        label: &str,
        path: &PropertyPath,
        ty: &TypeInfo,
        value: &Value,
        meta: &FieldMeta,
        read_only: bool,
        depth: usize,
    ) -> Option<Property> {
        if depth > DEPTH_LIMIT {
            return None;
        }
        let read_only = read_only || ty.is_read_only();
        let range = meta.range();
        let step = meta.step();
        let p = match (ty.kind(), value) {
            (TypeKind::Primitive(PrimitiveKind::Bool), Value::Bool(b)) => {
                self.convs.push((path.clone(), Conv::Bool));
                Property::boolean(label, path.clone(), *b)
            }
            (TypeKind::Primitive(PrimitiveKind::String), Value::String(s)) => {
                self.convs.push((path.clone(), Conv::Text));
                Property::text(label, path.clone(), s)
            }
            (TypeKind::Primitive(PrimitiveKind::Entity), Value::Entity(e)) => {
                let id = self.world.get::<crate::SceneId>(*e).copied();
                let name = id.map_or_else(
                    || "Missing".to_owned(),
                    |id| crate::entity_label(self.world, id),
                );
                Property::entity(
                    label,
                    path.clone(),
                    id.map_or(0, crate::SceneId::get),
                    &name,
                )
                .with_read_only(true)
            }
            (TypeKind::Primitive(_), Value::I64(i)) => {
                self.convs.push((path.clone(), Conv::I64));
                let mut p = Property::int(label, path.clone(), *i);
                if range.is_some() || step.is_some() {
                    let (lo, hi) = range.unwrap_or((f64::MIN, f64::MAX));
                    p = p.with_range(lo, hi, step.unwrap_or(1.0));
                }
                p
            }
            (TypeKind::Primitive(_), Value::U64(u)) => {
                self.convs.push((path.clone(), Conv::U64));
                let mut p = Property::uint(label, path.clone(), *u);
                if range.is_some() || step.is_some() {
                    let (lo, hi) = range.unwrap_or((0.0, f64::MAX));
                    p = p.with_range(lo, hi, step.unwrap_or(1.0));
                }
                p
            }
            (TypeKind::Primitive(_), Value::F32(_) | Value::F64(_)) => {
                let wide = matches!(value, Value::F64(_));
                self.convs
                    .push((path.clone(), if wide { Conv::F64 } else { Conv::F32 }));
                let (lo, hi) = range.unwrap_or((f64::MIN, f64::MAX));
                Property::float(label, path.clone(), num(value).unwrap_or(0.0)).with_range(
                    lo,
                    hi,
                    step.unwrap_or(0.01),
                )
            }
            (TypeKind::Struct { .. }, Value::Struct(fields)) if ty.name() == "math.Quat" => {
                let q = value_quat(value)?;
                let [y, p, r] = euler_degrees(q);
                self.convs.push((path.clone(), Conv::Euler));
                let _ = fields;
                Property::vector(
                    label,
                    path.clone(),
                    &[f64::from(y), f64::from(p), f64::from(r)],
                )
                .with_range(-360.0, 360.0, step.unwrap_or(0.5))
                .with_unit("°")
                .with_tooltip("yaw, pitch, roll in degrees")
            }
            (TypeKind::Struct { .. }, Value::Struct(fields))
                if VECTORS.iter().any(|v| v.0 == ty.name()) =>
            {
                let (_, n, wide) = VECTORS.iter().find(|v| v.0 == ty.name()).copied()?;
                let comps: Vec<f64> = AXES
                    .iter()
                    .take(n)
                    .map(|a| field(fields, a).and_then(num).unwrap_or(0.0))
                    .collect();
                self.convs.push((path.clone(), Conv::Vector { n, wide }));
                if meta.is_color() && n >= 3 {
                    #[allow(clippy::cast_possible_truncation)]
                    let c = |i: usize| comps.get(i).copied().unwrap_or(1.0) as f32;
                    Property::color(label, path.clone(), [c(0), c(1), c(2), c(3)], n == 4)
                } else {
                    let (lo, hi) = range.unwrap_or((f64::MIN, f64::MAX));
                    Property::vector(label, path.clone(), &comps).with_range(
                        lo,
                        hi,
                        step.unwrap_or(0.01),
                    )
                }
            }
            (TypeKind::Struct { fields: infos, .. }, Value::Struct(fields)) => {
                let mut children = Vec::new();
                for f in infos {
                    if f.meta().is_hidden() {
                        continue;
                    }
                    let Some(v) = field(fields, f.name()) else {
                        continue;
                    };
                    let child_path = path.field(f.name());
                    if let Some(c) = self.build(
                        &pretty(f.name()),
                        &child_path,
                        &f.ty(),
                        v,
                        f.meta(),
                        read_only,
                        depth.saturating_add(1),
                    ) {
                        children.push(c);
                    }
                }
                Property::group(label, path.clone(), children)
            }
            (TypeKind::Enum { variants }, Value::Enum { variant, fields }) => {
                let names: Vec<&'static str> = variants.iter().map(|v| v.name()).collect();
                let index = names.iter().position(|n| n == variant).unwrap_or(0);
                // Only unit variants can be chosen from the list without values for their fields.
                if variants.iter().all(|v| v.fields().is_empty()) {
                    self.convs.push((path.clone(), Conv::Enum(names.clone())));
                }
                let mut children = Vec::new();
                if let Some(v) = variants.get(index) {
                    for f in v.fields() {
                        let Some(fv) = field(fields, f.name()) else {
                            continue;
                        };
                        if let Some(c) = self.build(
                            &pretty(f.name()),
                            &path.field(f.name()),
                            &f.ty(),
                            fv,
                            f.meta(),
                            read_only,
                            depth.saturating_add(1),
                        ) {
                            children.push(c);
                        }
                    }
                }
                let mut p = Property::enumeration(label, path.clone(), index, &names);
                if !children.is_empty() {
                    p = p.with_children(children);
                }
                if !variants.iter().all(|v| v.fields().is_empty()) {
                    p = p.with_read_only(true);
                }
                p
            }
            (TypeKind::List { item }, Value::List(items)) => {
                let item_ty = item();
                let mut elements = Vec::new();
                for (i, v) in items.iter().enumerate() {
                    let Ok(i32_) = u32::try_from(i) else { break };
                    if let Some(c) = self.build(
                        &format!("[{i}]"),
                        &path.index(i32_),
                        &item_ty,
                        v,
                        &FieldMeta::new(),
                        read_only,
                        depth.saturating_add(1),
                    ) {
                        elements.push(c);
                    }
                }
                Property::list(label, path.clone(), elements)
            }
            (TypeKind::Option { some }, Value::Option(inner)) => {
                let inner = inner.as_deref().and_then(|v| {
                    self.build(
                        "Value",
                        path,
                        &some(),
                        v,
                        meta,
                        read_only,
                        depth.saturating_add(1),
                    )
                });
                Property::optional(label, path.clone(), inner).with_read_only(true)
            }
            _ => return None,
        };
        Some(Self::decorate(p, meta, read_only))
    }
}

/// The inspector of `entity`: one group per reflected, writable component, in registry order
/// (read-only components the runtime derives are left out); `errors`
/// marks properties whose last edit the registry refused.
#[must_use]
pub fn inspect_entity(
    world: &World,
    registry: &TypeRegistry,
    entity: Entity,
    errors: &[(PropertyPath, String)],
) -> InspectorModel {
    let mut b = Builder {
        world,
        convs: Vec::new(),
    };
    let mut tree = PropertyTree::new();
    for reg in registry.components_of(world, entity) {
        // Components the runtime derives (`GlobalTransform`, `Parent`, `Children`) are read-only:
        // the hierarchy panel shows them better.
        if reg.info().is_read_only() {
            continue;
        }
        let name = reg.name();
        let Ok(value) = registry.read_field(world, entity, name, "") else {
            continue;
        };
        let info = reg.info();
        let path = PropertyPath::root().field(name);
        let Some(mut p) = b.build(
            &pretty(name),
            &path,
            info,
            &value,
            &FieldMeta::new(),
            false,
            0,
        ) else {
            continue;
        };
        if let Some(doc) = info.doc() {
            p.tooltip = Some(doc.to_owned());
        }
        mark_errors(&mut p, errors);
        tree.push(p);
    }
    InspectorModel {
        tree,
        convs: b.convs,
    }
}

fn mark_errors(p: &mut Property, errors: &[(PropertyPath, String)]) {
    if let Some((_, e)) = errors.iter().find(|(path, _)| *path == p.path) {
        p.error = Some(e.clone());
    }
    for c in &mut p.children {
        mark_errors(c, errors);
    }
}

/// The component and the registry path of a property path.
#[must_use]
pub fn split_path(path: &PropertyPath) -> Option<(String, String)> {
    let mut segments = path.0.iter();
    let Some(PathSegment::Field(component)) = segments.next() else {
        return None;
    };
    let mut rest = String::new();
    for s in segments {
        match s {
            PathSegment::Field(f) => {
                if !rest.is_empty() {
                    rest.push('.');
                }
                rest.push_str(f);
            }
            PathSegment::Index(i) => {
                rest.push('[');
                rest.push_str(&i.to_string());
                rest.push(']');
            }
            _ => return None,
        }
    }
    Some((component.clone(), rest))
}

impl InspectorModel {
    /// The field write an edit of the grid (its property path and new value) asks for; `None` for an edit the adapter does not
    /// turn into a write (a list's length, an option's presence: M2).
    #[must_use]
    pub fn write_for(&self, path: &PropertyPath, new: &PropertyValue) -> Option<FieldWrite> {
        let conv = self.convs.iter().find(|(p, _)| p == path).map(|(_, c)| c)?;
        #[allow(clippy::cast_possible_truncation)]
        let value = match (conv, new) {
            (Conv::Bool, PropertyValue::Bool(b)) => Value::Bool(*b),
            (Conv::I64, PropertyValue::Int(i)) => Value::I64(*i),
            (Conv::U64, PropertyValue::Uint(u)) => Value::U64(*u),
            (Conv::F32, PropertyValue::Float(f)) => Value::F32(*f as f32),
            (Conv::F64, PropertyValue::Float(f)) => Value::F64(*f),
            (Conv::Text, PropertyValue::Text(t)) => Value::String(t.clone()),
            (Conv::Vector { n, wide }, PropertyValue::Vector(v)) => Value::Struct(
                AXES.iter()
                    .take(*n)
                    .zip(v.iter())
                    .map(|(a, c)| {
                        let c = if *wide {
                            Value::F64(*c)
                        } else {
                            Value::F32(*c as f32)
                        };
                        ((*a).to_owned(), c)
                    })
                    .collect(),
            ),
            (Conv::Vector { n, wide }, PropertyValue::Color(c)) => Value::Struct(
                AXES.iter()
                    .take(*n)
                    .zip(c.iter())
                    .map(|(a, c)| {
                        let c = if *wide {
                            Value::F64(f64::from(*c))
                        } else {
                            Value::F32(*c)
                        };
                        ((*a).to_owned(), c)
                    })
                    .collect(),
            ),
            (Conv::Euler, PropertyValue::Vector(v)) => {
                let a = |i: usize| v.get(i).copied().unwrap_or(0.0) as f32;
                quat_value(from_euler_degrees([a(0), a(1), a(2)]))
            }
            (Conv::Enum(names), PropertyValue::Enum(i)) => Value::Enum {
                variant: (*names.get(*i)?).to_owned(),
                fields: Vec::new(),
            },
            _ => return None,
        };
        let (component, path) = split_path(path)?;
        Some(FieldWrite {
            component,
            path,
            value,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pragma_editor_core::pragma_math::Vec3;
    use pragma_editor_core::pragma_runtime::prelude::{Name, Transform};
    use pragma_editor_core::pragma_runtime::reflect::Reflect;
    use pragma_editor_core::{value_vec3, vec3_value};
    use pragma_ui::widgets::inspect::PropertyKind;

    /// A light.
    #[derive(Reflect)]
    #[reflect(
        crate = "pragma_editor_core::pragma_runtime::reflect",
        name = "test.Light"
    )]
    struct Light {
        #[reflect(color)]
        color: Vec3,
        #[reflect(min = 0.0, max = 10.0, step = 0.5, unit = "lm")]
        intensity: f32,
        kind: Kind,
        #[reflect(hidden)]
        slot: u32,
        count: i32,
    }

    #[derive(Reflect)]
    #[reflect(
        crate = "pragma_editor_core::pragma_runtime::reflect",
        name = "test.Kind"
    )]
    enum Kind {
        Point,
        Spot,
    }

    fn world() -> (World, Entity, TypeRegistry) {
        let mut w = World::new();
        TypeRegistry::update(&mut w, |r| {
            r.register_component::<Transform>()?;
            r.register_component::<Light>()
        })
        .unwrap();
        let e = w
            .spawn_bundle((
                Name::new("Lamp"),
                Transform::from_xyz(1.0, 2.0, 3.0),
                Light {
                    color: Vec3::new(1.0, 0.5, 0.25),
                    intensity: 4.0,
                    kind: Kind::Spot,
                    slot: 7,
                    count: 3,
                },
            ))
            .unwrap();
        let r = TypeRegistry::from_world(&w);
        (w, e, r)
    }

    impl InspectorModel {
        fn write_for_edit(&self, (path, new): (PropertyPath, PropertyValue)) -> Option<FieldWrite> {
            self.write_for(&path, &new)
        }
    }

    fn find<'a>(props: &'a [Property], path: &PropertyPath) -> Option<&'a Property> {
        props.iter().find_map(|p| {
            if p.path == *path {
                Some(p)
            } else {
                find(&p.children, path)
            }
        })
    }

    #[test]
    fn tree_follows_the_registry() {
        let (w, e, r) = world();
        let m = inspect_entity(&w, &r, e, &[]);
        let props = &m.tree.properties;
        let name = find(props, &PropertyPath::root().field("pragma.Name")).unwrap();
        assert_eq!(name.value, PropertyValue::Text("Lamp".into()));
        let t = PropertyPath::root().field("pragma.Transform");
        let tr = find(props, &t.field("translation")).unwrap();
        assert_eq!(tr.value, PropertyValue::Vector(vec![1.0, 2.0, 3.0]));
        assert_eq!(tr.name, "Translation");
        let rot = find(props, &t.field("rotation")).unwrap();
        assert_eq!(rot.unit.as_deref(), Some("°"));
        let l = PropertyPath::root().field("test.Light");
        let color = find(props, &l.field("color")).unwrap();
        assert!(matches!(color.kind, PropertyKind::Color { alpha: false }));
        let intensity = find(props, &l.field("intensity")).unwrap();
        assert_eq!(intensity.unit.as_deref(), Some("lm"));
        assert!(
            matches!(intensity.kind, PropertyKind::Float { min, max, .. } if min == 0.0 && max == 10.0)
        );
        assert!(find(props, &l.field("slot")).is_none_or(|p| p.hidden));
        let kind = find(props, &l.field("kind")).unwrap();
        assert_eq!(kind.value, PropertyValue::Enum(1));
        let light = find(props, &l).unwrap();
        assert_eq!(light.tooltip.as_deref(), Some("A light."));
        // Read-only components the runtime derives are left out.
        assert!(find(props, &PropertyPath::root().field("pragma.GlobalTransform")).is_none());
    }

    #[test]
    fn edits_become_field_writes() {
        let (w, e, r) = world();
        let m = inspect_entity(&w, &r, e, &[]);
        let t = PropertyPath::root().field("pragma.Transform");
        let l = PropertyPath::root().field("test.Light");
        let wr = m
            .write_for_edit((
                t.field("translation"),
                PropertyValue::Vector(vec![4.0, 5.0, 6.0]),
            ))
            .unwrap();
        assert_eq!(
            (wr.component.as_str(), wr.path.as_str()),
            ("pragma.Transform", "translation")
        );
        assert_eq!(value_vec3(&wr.value), Some(Vec3::new(4.0, 5.0, 6.0)));
        let wr = m
            .write_for_edit((
                t.field("rotation"),
                PropertyValue::Vector(vec![90.0, 0.0, 0.0]),
            ))
            .unwrap();
        let q = pragma_editor_core::value_quat(&wr.value).unwrap();
        assert!((pragma_editor_core::euler_degrees(q)[0] - 90.0).abs() < 1e-3);
        let wr = m
            .write_for_edit((l.field("kind"), PropertyValue::Enum(0)))
            .unwrap();
        assert_eq!(
            wr.value,
            Value::Enum {
                variant: "Point".into(),
                fields: vec![]
            }
        );
        let wr = m
            .write_for_edit((l.field("count"), PropertyValue::Int(9)))
            .unwrap();
        assert_eq!(wr.value, Value::I64(9));
        let wr = m
            .write_for_edit((l.field("color"), PropertyValue::Color([0.1, 0.2, 0.3, 1.0])))
            .unwrap();
        assert_eq!(value_vec3(&wr.value), Some(Vec3::new(0.1, 0.2, 0.3)));
        let wr = m
            .write_for_edit((
                PropertyPath::root().field("pragma.Name"),
                PropertyValue::Text("Bulb".into()),
            ))
            .unwrap();
        assert_eq!(
            (wr.path.as_str(), wr.value.clone()),
            ("", Value::String("Bulb".into()))
        );
        // An unknown path writes nothing.
        assert!(
            m.write_for_edit((l.field("nope"), PropertyValue::Int(1)))
                .is_none()
        );
        let _ = vec3_value(Vec3::ZERO);
    }

    #[test]
    fn errors_mark_rows() {
        let (w, e, r) = world();
        let p = PropertyPath::root().field("test.Light").field("intensity");
        let m = inspect_entity(&w, &r, e, &[(p.clone(), "out of range".into())]);
        assert_eq!(
            find(&m.tree.properties, &p).unwrap().error.as_deref(),
            Some("out of range")
        );
    }

    #[test]
    fn pretty_names() {
        assert_eq!(pretty("pragma.Transform"), "Transform");
        assert_eq!(pretty("half_extents"), "Half extents");
    }
}
