//! The demo's game: a few named boxes in a transform hierarchy, a fan that spins while playing,
//! and an inspector accessor for the game's own `Shape` component.

use pragma_editor::core::pragma_ecs::{EcsError, Entity, View, World};
use pragma_editor::core::pragma_runtime::prelude::*;
use pragma_editor::prelude::*;
use pragma_math::{Quat, Vec3};

/// A box drawn by the demo's viewport host.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    pub half: Vec3,
    pub color: [u8; 3],
    pub visible: bool,
}

/// Spins about `+Y` while the simulation runs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spin(pub f32);

/// The game: spins every `Spin` in `FixedUpdate`.
pub struct Game;

impl Module for Game {
    fn name(&self) -> &'static str {
        "demo.game"
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) -> Result<(), RuntimeError> {
        cx.add_system(
            Phase::FixedUpdate,
            "spin",
            |mut q: View<(&mut Transform, &Spin)>, fixed: Res<FixedTime>| -> Result<(), EcsError> {
                let dt = fixed.dt_secs();
                for (mut t, spin) in q.iter_mut()? {
                    let r = Quat::from_rotation_y(spin.0 * dt).mul_quat(t.rotation);
                    t.rotation = r.normalize_or(t.rotation);
                }
                Ok(())
            },
        )?;
        Ok(())
    }

    fn start(&mut self, _cx: &mut StartCx<'_>) -> Result<(), RuntimeError> {
        tracing::info!(target: "demo.game", "game module started: a fan spins while playing");
        Ok(())
    }
}

/// The scene's entities by role.
#[derive(Debug, Clone, Copy)]
pub struct Scene {
    pub crate_box: Entity,
    pub pillar: Entity,
    #[allow(dead_code)]
    pub lamp: Entity,
    pub fan: Entity,
    #[allow(dead_code)]
    pub barrel: Entity,
}

fn shape(half: Vec3, color: [u8; 3]) -> Shape {
    Shape {
        half,
        color,
        visible: true,
    }
}

/// Spawns the scene.
pub fn spawn(world: &mut World) -> Result<Scene, Box<dyn std::error::Error>> {
    let crate_box = world.spawn_bundle((
        Name::new("Crate"),
        Transform::from_xyz(0.0, 0.5, 0.5),
        GlobalTransform::IDENTITY,
        shape(Vec3::splat(0.5), [0xd9, 0x8c, 0x4a]),
    ))?;
    let pillar = world.spawn_bundle((
        Name::new("Pillar"),
        Transform::from_xyz(-3.0, 1.25, -1.0),
        GlobalTransform::IDENTITY,
        shape(Vec3::new(0.4, 1.25, 0.4), [0x7d, 0x8c, 0xa8]),
    ))?;
    let lamp = world.spawn_bundle((
        Name::new("Lamp"),
        Transform::from_xyz(0.0, 1.55, 0.0),
        GlobalTransform::IDENTITY,
        shape(Vec3::splat(0.28), [0xf2, 0xd0, 0x5a]),
    ))?;
    set_parent(world, lamp, pillar)?;
    let fan = world.spawn_bundle((
        Name::new("Fan"),
        Transform::from_xyz(3.0, 1.2, -1.5),
        GlobalTransform::IDENTITY,
        shape(Vec3::new(1.1, 0.07, 0.22), [0x4a, 0xc0, 0xb0]),
        Spin(2.4),
    ))?;
    let hub = world.spawn_bundle((
        Name::new("Fan hub"),
        Transform::from_xyz(0.0, -0.6, 0.0),
        GlobalTransform::IDENTITY,
        shape(Vec3::new(0.12, 0.6, 0.12), [0x55, 0x5d, 0x6e]),
    ))?;
    set_parent(world, hub, fan)?;
    let barrel = world.spawn_bundle((
        Name::new("Barrel"),
        Transform::from_xyz(2.2, 0.6, 2.0),
        GlobalTransform::IDENTITY,
        shape(Vec3::new(0.45, 0.6, 0.45), [0xc0, 0x4a, 0x4a]),
    ))?;
    world.spawn_bundle((
        Name::new("Spawn point"),
        Transform::from_xyz(-1.5, 0.0, 2.5),
    ))?;
    Ok(Scene {
        crate_box,
        pillar,
        lamp,
        fan,
        barrel,
    })
}

/// The inspector's view of `Shape`: the game registers its own components.
pub struct ShapeAccess;

const SHAPE_FIELDS: &[FieldInfo] = &[
    FieldInfo::new("half_extents", FieldKind::Vec3).with_speed(0.01),
    FieldInfo::new("visible", FieldKind::Bool),
];

impl ComponentAccess for ShapeAccess {
    fn name(&self) -> &'static str {
        "shape"
    }

    fn fields(&self) -> &'static [FieldInfo] {
        SHAPE_FIELDS
    }

    fn present(&self, world: &World, entity: Entity) -> bool {
        world.get::<Shape>(entity).is_some()
    }

    fn get(&self, world: &World, entity: Entity, field: &str) -> Result<FieldValue, EditorError> {
        let s = world
            .get::<Shape>(entity)
            .ok_or(EditorError::MissingEntity(entity))?;
        match field {
            "half_extents" => Ok(FieldValue::Vec3(s.half)),
            "visible" => Ok(FieldValue::Bool(s.visible)),
            _ => Err(EditorError::UnknownComponent(field.into())),
        }
    }

    fn set(
        &self,
        world: &mut World,
        entity: Entity,
        field: &str,
        value: &FieldValue,
    ) -> Result<(), EditorError> {
        let s = world
            .get_mut::<Shape>(entity)
            .ok_or(EditorError::MissingEntity(entity))?;
        match (field, value) {
            ("half_extents", FieldValue::Vec3(v)) if v.is_finite() => s.half = v.abs(),
            ("visible", FieldValue::Bool(b)) => s.visible = *b,
            _ => return Err(EditorError::UnknownComponent(field.into())),
        }
        Ok(())
    }
}

/// The world bounds of a `Shape` (what the engine gets from its meshes).
pub fn shape_bounds(world: &World, entity: Entity) -> Option<pragma_math::Aabb> {
    let s = world.get::<Shape>(entity)?;
    let g = world.get::<GlobalTransform>(entity)?;
    let local = pragma_math::Aabb::from_center_half_extents(Vec3::ZERO, s.half);
    Some(local.transform(g.affine()))
}
