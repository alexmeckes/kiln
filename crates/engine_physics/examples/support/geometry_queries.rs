//! Deterministic engine-only acceptance fixture: geometry, filtering and exact saves.
use engine_core::{EngineBuilder, InputState, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const FLOOR: &str = "c7000000-0000-4000-8000-000000000001";
pub const HULL: &str = "c7000000-0000-4000-8000-000000000002";
pub const COMPOUND: &str = "c7000000-0000-4000-8000-000000000003";
pub const SENSOR: &str = "c7000000-0000-4000-8000-000000000004";
pub const TIE: &str = "c7000000-0000-4000-8000-000000000005";
pub fn cube() -> Vec<[f32; 3]> {
    vec![
        [-0.5, -0.5, -0.5],
        [-0.5, -0.5, 0.5],
        [-0.5, 0.5, -0.5],
        [-0.5, 0.5, 0.5],
        [0.5, -0.5, -0.5],
        [0.5, -0.5, 0.5],
        [0.5, 0.5, -0.5],
        [0.5, 0.5, 0.5],
    ]
}
pub fn fork() -> CompoundCollider {
    CompoundCollider {
        parts: vec![
            ColliderPart3d {
                shape: ConvexShape3d::Box {
                    size: [0.5, 3., 1.],
                },
                translation: [-1.25, 0., 0.],
                rotation: [0., 0., 0., 1.],
            },
            ColliderPart3d {
                shape: ConvexShape3d::Box {
                    size: [0.5, 3., 1.],
                },
                translation: [1.25, 0., 0.],
                rotation: [0., 0., 0., 1.],
            },
            ColliderPart3d {
                shape: ConvexShape3d::Box {
                    size: [2., 0.5, 1.],
                },
                translation: [0., -1.25, 0.],
                rotation: [0., 0., 0., 1.],
            },
        ],
    }
}
pub fn body(
    position: [f32; 3],
    scale: [f32; 3],
    kind: &str,
    shape: &str,
    sensor: bool,
) -> EntityDef {
    EntityDef {
        label: "Physics geometry fixture".into(),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: position,
                    scale,
                    ..Default::default()
                }),
            ),
            (
                RIGID_BODY.into(),
                json!(RigidBody {
                    kind: kind.into(),
                    ..Default::default()
                }),
            ),
            (
                COLLIDER.into(),
                json!(Collider {
                    shape: shape.into(),
                    sensor
                }),
            ),
        ]),
    }
}
pub fn scene() -> Scene {
    let mut hull = body([0., 3., 0.], [1.; 3], "dynamic", "convex_hull", false);
    hull.components.insert(
        CONVEX_COLLIDER.into(),
        json!(ConvexCollider { vertices: cube() }),
    );
    let mut compound = body([5., 2., 0.], [1.; 3], "dynamic", "compound", false);
    compound
        .components
        .insert(COMPOUND_COLLIDER.into(), json!(fork()));
    let mut sensor = body([10., 2., 0.], [1.; 3], "fixed", "box", true);
    sensor.components.insert(
        COLLISION_GROUPS.into(),
        json!(CollisionGroups {
            memberships: 2,
            filter: 4
        }),
    );
    Scene {
        schema_version: 1,
        id: "c7000000-0000-4000-8000-000000000000".into(),
        label: "3D collision contracts".into(),
        entities: BTreeMap::from([
            (
                FLOOR.into(),
                body([0., -0.5, 0.], [40., 1., 40.], "fixed", "box", false),
            ),
            (HULL.into(), hull),
            (COMPOUND.into(), compound),
            (SENSOR.into(), sensor.clone()),
            (TIE.into(), sensor),
        ]),
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin)?;
    Ok(builder)
}

pub fn run_conformance() -> Result<Value, String> {
    let source = scene();
    let mut engine = builder()?.build(source.clone(), 19)?;
    let initial = engine.checkpoint()?;
    let query = ShapeQuery3d {
        shape: ConvexShape3d::Sphere { radius: 0.2 },
        position: [10., 2., -4.],
        filter: QueryFilter3d {
            include_sensors: true,
            memberships: 4,
            filter: 2,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut casts = Vec::new();
    for shape in [
        ConvexShape3d::Sphere { radius: 0.2 },
        ConvexShape3d::Box { size: [0.4; 3] },
        ConvexShape3d::Capsule {
            radius: 0.2,
            height: 0.8,
        },
        ConvexShape3d::Hull { vertices: cube() },
    ] {
        let hit = shape_cast(
            engine.world(),
            &ShapeCastQuery3d {
                query: ShapeQuery3d {
                    shape,
                    ..query.clone()
                },
                direction: [0., 0., 4.],
                max_distance: 10.,
            },
        )?
        .ok_or("Expected sensor hit")?;
        if hit.entity_id != SENSOR || (hit.point[2] + 0.5).abs() > 0.001 || hit.normal[2] > -0.99 {
            return Err(format!("Incorrect sensor witness: {hit:?}"));
        }
        casts.push(hit);
    }
    let rotated_hit = shape_cast(
        engine.world(),
        &ShapeCastQuery3d {
            query: ShapeQuery3d {
                shape: ConvexShape3d::Box {
                    size: [0.8, 0.4, 0.4],
                },
                rotation: glam::Quat::from_rotation_y(0.6).to_array(),
                ..query.clone()
            },
            direction: [0., 0., 1.],
            max_distance: 10.,
        },
    )?
    .ok_or("Missing rotated-box hit")?;
    if (rotated_hit.point[2] + 0.5).abs() > 0.001 {
        return Err("Rotated query witness is not world-space".into());
    }
    casts.push(rotated_hit);
    let overlapping = ShapeQuery3d {
        position: [10., 2., 0.],
        ..query.clone()
    };
    let overlap_result = overlap(
        engine.world(),
        &OverlapQuery3d {
            query: overlapping.clone(),
            limit: 1,
        },
    )?;
    if overlap_result.entity_ids != [SENSOR]
        || overlap_result.total_matches != 2
        || !overlap_result.truncated
    {
        return Err("Overlap truncation/order mismatch".into());
    }
    let initial_overlap = shape_cast(
        engine.world(),
        &ShapeCastQuery3d {
            query: overlapping,
            direction: [0., 0., 1.],
            max_distance: 0.,
        },
    )?
    .ok_or("Missing initial overlap")?;
    if !initial_overlap.started_overlapping || initial_overlap.distance != 0. {
        return Err("Initial overlap mismatch".into());
    }
    let ray = filtered_ray_cast(
        engine.world(),
        &RayQuery3d {
            origin: [10., 2., -4.],
            direction: [0., 0., 1.],
            max_distance: 10.,
            include_sensors: true,
            memberships: 4,
            filter: 2,
            ..Default::default()
        },
    )?
    .ok_or("Missing filtered ray")?;
    let gap = overlap(
        engine.world(),
        &OverlapQuery3d {
            query: ShapeQuery3d {
                position: [5., 2.5, 0.],
                shape: ConvexShape3d::Sphere { radius: 0.3 },
                ..Default::default()
            },
            limit: 16,
        },
    )?;
    if !gap.entity_ids.is_empty() {
        return Err("Compound empty space filled".into());
    }
    if initial != engine.checkpoint()? {
        return Err("Queries changed solver state".into());
    }
    let mut frames = vec![engine.snapshot()?];
    engine.advance(47, InputState::default())?;
    frames.push(engine.snapshot()?);
    let checkpoint = engine.checkpoint()?;
    let mut restored = builder()?.build(source, 29)?;
    restored.restore(
        serde_json::from_str(&serde_json::to_string(&checkpoint).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?,
    )?;
    for tick in 0..100 {
        engine.step(InputState::default())?;
        restored.step(InputState::default())?;
        if engine.snapshot()? != restored.snapshot()?
            || engine.checkpoint()? != restored.checkpoint()?
        {
            return Err(format!("Geometry save diverged at continuation tick{tick}"));
        }
        if [0, 49, 99].contains(&tick) {
            frames.push(engine.snapshot()?);
        }
    }
    if engine.world().get::<Transform>(HULL).unwrap().translation[1] > 0.6 {
        return Err("Hull did not settle on solid floor".into());
    }
    Ok(
        json!({"casts":casts,"overlap":overlap_result,"initial_overlap":initial_overlap,"ray":ray,"compound_gap":gap,"frames":frames,"checkpoint":engine.checkpoint()?,"continuation_ticks":100,"kinematic_sensors":kinematic_sensors()?}),
    )
}

fn kinematic_sensors() -> Result<Value, String> {
    fn configured() -> Result<EngineBuilder, String> {
        let mut b = builder()?;
        b.add_system(
            engine_core::SystemDescriptor::new("fixture.kinematic_leave").before("physics.step"),
            |world, context| {
                if context.tick == 1 {
                    world.get_mut::<Transform>(HULL).unwrap().translation[0] = 10.;
                }
                Ok(())
            },
        )?;
        Ok(b)
    }
    let mut source = scene();
    source.entities = BTreeMap::from([
        (
            HULL.into(),
            body([0.; 3], [1.; 3], "kinematic", "box", false),
        ),
        (SENSOR.into(), body([0.; 3], [1.; 3], "fixed", "box", true)),
    ]);
    let mut run = configured()?.build(source.clone(), 17)?;
    run.step(InputState::default())?;
    if run
        .world()
        .events()
        .iter()
        .filter(|event| event.kind == "sensor.entered")
        .count()
        != 1
    {
        return Err("Ordinary kinematic body did not enter the fixed sensor".into());
    }
    let saved = run.checkpoint()?;
    let mut restored = configured()?.restore_checkpoint(source, saved.clone())?;
    for _ in 0..2 {
        run.step(InputState::default())?;
        restored.step(InputState::default())?;
        if run.checkpoint()? != restored.checkpoint()? {
            return Err("Kinematic sensor continuation changed".into());
        }
    }
    if run
        .world()
        .events()
        .iter()
        .filter(|event| event.kind == "sensor.exited")
        .count()
        != 1
    {
        return Err("Ordinary kinematic body did not leave the fixed sensor".into());
    }
    Ok(json!({"saved":saved,"after":run.snapshot()?,"checkpoint":run.checkpoint()?}))
}
