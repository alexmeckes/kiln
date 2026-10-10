//! Same authored geometry, query witnesses and complete continuation on both targets.
use engine_core::{EngineBuilder, InputState, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics2d::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const FLOOR: &str = "a2d50000-0000-4000-8000-000000000001";
pub const RAMP: &str = "a2d50000-0000-4000-8000-000000000002";
pub const POLYGON: &str = "a2d50000-0000-4000-8000-000000000003";
pub const COMPOUND: &str = "a2d50000-0000-4000-8000-000000000004";

pub fn entity(position: [f32; 3], collider: Collider2d, kind: BodyKind2d) -> EntityDef {
    EntityDef {
        label: format!("{kind:?} {:?}", collider.shape),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: position,
                    ..Default::default()
                }),
            ),
            (
                RIGID_BODY2D.into(),
                json!(RigidBody2d {
                    kind,
                    lock_rotation: true,
                    ..Default::default()
                }),
            ),
            (COLLIDER2D.into(), json!(collider)),
        ]),
    }
}

pub fn square() -> Collider2d {
    Collider2d {
        shape: ColliderShape2d::Polygon,
        vertices: vec![[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]],
        ..Default::default()
    }
}

pub fn fork() -> Collider2d {
    Collider2d {
        shape: ColliderShape2d::Compound,
        parts: [-1., 1.]
            .map(|x| ColliderPart2d {
                shape: ConvexShape2d::Box { size: [1., 1.] },
                translation: [x, 0.],
                rotation: 0.,
            })
            .to_vec(),
        ..Default::default()
    }
}

pub fn scene() -> Scene {
    let mut floor = entity([0., -0.5, 0.], Collider2d::default(), BodyKind2d::Fixed);
    floor.components.get_mut("engine.transform3d@1").unwrap()["scale"] = json!([30., 1., 1.]);
    Scene {
        schema_version: 1,
        id: "a2d50000-0000-4000-8000-000000000000".into(),
        label: "Convex geometry and read-only queries".into(),
        entities: BTreeMap::from([
            (FLOOR.into(), floor),
            (
                RAMP.into(),
                entity(
                    [0., 0., 0.],
                    Collider2d {
                        shape: ColliderShape2d::Polygon,
                        vertices: vec![[-2., 0.], [2., 0.], [2., 2.]],
                        ..Default::default()
                    },
                    BodyKind2d::Fixed,
                ),
            ),
            (
                POLYGON.into(),
                entity([-4., 4., 2.], square(), BodyKind2d::Dynamic),
            ),
            (
                COMPOUND.into(),
                entity([4., 4., 3.], fork(), BodyKind2d::Dynamic),
            ),
        ]),
    }
}

pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(Physics2dPlugin)?;
    Ok(builder)
}

pub fn run_conformance() -> Result<Value, String> {
    let source = scene();
    let mut run = builder()?.build(source.clone(), 29)?;
    let before = run.checkpoint()?;
    let mut casts = Vec::new();
    for shape in [
        ConvexShape2d::Box { size: [0.4, 0.6] },
        ConvexShape2d::Circle { diameter: 0.4 },
        ConvexShape2d::Capsule { size: [0.4, 0.8] },
        ConvexShape2d::Polygon {
            vertices: square().vertices,
        },
    ] {
        let hit = shape_cast(
            run.world(),
            &ShapeCastQuery2d {
                query: ShapeQuery2d {
                    shape,
                    position: [0., 4.],
                    rotation: 0.15,
                    ..Default::default()
                },
                max_distance: 6.,
                ..Default::default()
            },
        )?
        .ok_or("Expected cast to hit polygon ramp")?;
        if hit.entity_id != RAMP || hit.started_overlapping || hit.distance <= 0. {
            return Err("Convex cast did not reach the authored ramp".into());
        }
        casts.push(hit);
    }
    let gap = overlap(
        run.world(),
        &OverlapQuery2d {
            query: ShapeQuery2d {
                shape: ConvexShape2d::Circle { diameter: 0.1 },
                position: [4., 4.],
                ..Default::default()
            },
            ..Default::default()
        },
    )?;
    if !gap.entity_ids.is_empty() {
        return Err("Compound gap was incorrectly filled by a hull".into());
    }
    let inside = shape_cast(
        run.world(),
        &ShapeCastQuery2d {
            query: ShapeQuery2d {
                shape: ConvexShape2d::Circle { diameter: 0.1 },
                position: [3., 4.],
                ..Default::default()
            },
            direction: [1., 0.],
            max_distance: 0.,
        },
    )?
    .ok_or("Expected initial overlap")?;
    if inside.entity_id != COMPOUND || !inside.started_overlapping || inside.distance != 0. {
        return Err("Compound initial overlap receipt mismatch".into());
    }
    if run.checkpoint()? != before {
        return Err("Read-only shape queries changed complete solver state".into());
    }
    run.advance(47, InputState::default())?;
    let checkpoint = run.checkpoint()?;
    let parsed = serde_json::from_str(
        &serde_json::to_string(&checkpoint).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let mut resumed = builder()?.restore_checkpoint(source, parsed)?;
    for _ in 0..100 {
        run.step(InputState::default())?;
        resumed.step(InputState::default())?;
        if run.snapshot()? != resumed.snapshot()? || run.checkpoint()? != resumed.checkpoint()? {
            return Err("Polygon/compound checkpoint continuation diverged".into());
        }
    }
    for id in [POLYGON, COMPOUND] {
        let y = run.world().get::<Transform>(id).unwrap().translation[1];
        if !(0.45..0.6).contains(&y) {
            return Err(format!(
                "Authored geometry did not settle on floor: {id}, y={y}"
            ));
        }
    }
    Ok(json!({
        "casts":casts, "gap":gap, "initial_overlap":inside,
        "midpoint_checkpoint":checkpoint,
        "final_snapshot":run.snapshot()?, "final_checkpoint":run.checkpoint()?
    }))
}
