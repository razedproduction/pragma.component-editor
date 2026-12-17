//! The demo's game: a few named boxes in a transform hierarchy, a fan that spins while playing,
//! and an inspector accessor for the game's own `Shape` component.

use pragma_editor::core::pragma_ecs::{EcsError, Entity, View, World};
use pragma_editor::core::pragma_runtime::prelude::*;
use pragma_editor::core::pragma_runtime::reflect::Reflect;
use pragma_math::{Quat, Vec3};

/// A box drawn by the demo's viewport host.
#[derive(Debug, Clone, Copy, PartialEq, Reflect)]
#[reflect(
    crate = "pragma_editor::core::pragma_runtime::reflect",
    name = "demo.Shape"
)]
pub struct Shape {
    /// Half the box's size along its local axes.
    #[reflect(min = 0.01, max = 100.0, step = 0.01, unit = "m")]
    pub half_extents: Vec3,
    /// The surface color, linear RGB.
    #[reflect(color)]
    pub color: Vec3,
    /// Drawn in the scene view.
    pub visible: bool,
}

/// Spins about `+Y` while the simulation runs.
#[derive(Debug, Clone, Copy, PartialEq, Reflect)]
#[reflect(
    crate = "pragma_editor::core::pragma_runtime::reflect",
    name = "demo.Spin"
)]
pub struct Spin {
    /// The angular speed.
    #[reflect(min = -20.0, max = 20.0, step = 0.05, unit = "rad/s")]
    pub speed: f32,
}

/// A physical body: long field names, ranges (sliders) and units, to check the inspector's
/// layout (the E3 screenshots cut such labels and values off).
#[derive(Debug, Clone, Copy, PartialEq, Reflect)]
#[reflect(
    crate = "pragma_editor::core::pragma_runtime::reflect",
    name = "demo.Body"
)]
pub struct Body {
    /// Velocity loss per second.
    #[reflect(min = 0.0, max = 1.0, step = 0.01)]
    pub linear_damping: f32,
    /// Mass per volume.
    #[reflect(min = 0.0, max = 20000.0, step = 10.0, unit = "kg/m³")]
    pub density: f32,
    /// Collision radius.
    #[reflect(min = 0.01, max = 5.0, step = 0.01, unit = "m")]
    pub radius: f32,
    /// Surface friction.
    #[reflect(min = 0.0, max = 2.0, step = 0.01)]
    pub friction: f32,
}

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
                    let r = Quat::from_rotation_y(spin.speed * dt).mul_quat(t.rotation);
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
    pub crate_box: pragma_editor::core::SceneId,
    pub pillar: pragma_editor::core::SceneId,
    #[allow(dead_code)]
    pub lamp: pragma_editor::core::SceneId,
    pub fan: pragma_editor::core::SceneId,
    #[allow(dead_code)]
    pub barrel: pragma_editor::core::SceneId,
}

fn shape(half_extents: Vec3, color: [u8; 3]) -> Shape {
    let c = color.map(|v| f32::from(v) / 255.0);
    Shape {
        half_extents,
        color: Vec3::new(c[0], c[1], c[2]),
        visible: true,
    }
}

/// Spawns the scene.
pub fn spawn(world: &mut World) -> Result<Scene, Box<dyn std::error::Error>> {
    // The game registers its components: the inspector, the field commands and scenes see them
    // through the registry.
    TypeRegistry::update(world, |r| {
        r.register_component::<Shape>()?;
        r.register_component::<Spin>()?;
        r.register_component::<Body>()
    })?;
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
        Body {
            linear_damping: 0.05,
            density: 2400.0,
            radius: 0.4,
            friction: 0.6,
        },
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
        Spin { speed: 2.4 },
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
    pragma_editor::core::pragma_runtime::scene::assign_scene_ids(world)?;
    let id = |e| {
        world
            .get::<pragma_editor::core::SceneId>(e)
            .copied()
            .ok_or("missing scene id")
    };
    Ok(Scene {
        crate_box: id(crate_box)?,
        pillar: id(pillar)?,
        lamp: id(lamp)?,
        fan: id(fan)?,
        barrel: id(barrel)?,
    })
}

/// The world bounds of a `Shape` (what the engine gets from its meshes).
pub fn shape_bounds(world: &World, entity: Entity) -> Option<pragma_math::Aabb> {
    let s = world.get::<Shape>(entity)?;
    let g = world.get::<GlobalTransform>(entity)?;
    let local = pragma_math::Aabb::from_center_half_extents(Vec3::ZERO, s.half_extents);
    Some(local.transform(g.affine()))
}
