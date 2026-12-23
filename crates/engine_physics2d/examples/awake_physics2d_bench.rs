//! Paired release benchmark for O(awake) 2D physics sync, parallel 2D characters, and query batches.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

use engine_core::{EngineBuilder, InputState, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics2d::{
    BodyKind2d, CHARACTER_CONTROLLER2D, CHARACTER_MOTOR2D, COLLIDER2D, CharacterController2d,
    CharacterMotor2d, Collider2d, ColliderShape2d, ConvexShape2d, Physics2dPlugin, RIGID_BODY2D,
    RayQuery2d, RigidBody2d, ShapeCastQuery2d, ShapeQuery2d, ray_cast, ray_cast_batch, shape_cast,
    shape_cast_batch,
};
use serde_json::json;
use std::{collections::BTreeMap, time::Instant};

fn mixed_awake_2d_scene(fixed_count: usize, sleeping_count: usize, awake_count: usize) -> Scene {
    let mut entities = BTreeMap::new();
    let mut seq = 0usize;
    for i in 0..fixed_count {
        seq += 1;
        let transform = Transform {
            translation: [(i % 40) as f32 * 3.0, -10.0 - (i / 40) as f32 * 3.0, 0.0],
            ..Default::default()
        };
        entities.insert(
            format!("97000000-0000-4000-8000-{seq:012}"),
            EntityDef {
                label: format!("Fixed2d {i}"),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(transform)),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Fixed,
                            ..Default::default()
                        }),
                    ),
                    (COLLIDER2D.into(), json!(Collider2d::default())),
                ]),
            },
        );
    }
    for i in 0..sleeping_count {
        seq += 1;
        let transform = Transform {
            translation: [
                (i % 24) as f32 * 3.0 + 150.0,
                (i / 24) as f32 * 3.0 + 20.0,
                0.0,
            ],
            ..Default::default()
        };
        entities.insert(
            format!("97000000-0000-4000-8000-{seq:012}"),
            EntityDef {
                label: format!("Sleeping2d {i}"),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(transform)),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Dynamic,
                            gravity_scale: 0.0,
                            ..Default::default()
                        }),
                    ),
                    (COLLIDER2D.into(), json!(Collider2d::default())),
                ]),
            },
        );
    }
    for i in 0..awake_count {
        seq += 1;
        let transform = Transform {
            translation: [
                -40.0 - (i % 4) as f32 * 4.0,
                10.0 + (i / 4) as f32 * 4.0,
                0.0,
            ],
            ..Default::default()
        };
        entities.insert(
            format!("97000000-0000-4000-8000-{seq:012}"),
            EntityDef {
                label: format!("Awake2d {i}"),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(transform)),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Dynamic,
                            gravity_scale: 0.0,
                            velocity: [0.0, 3.0 + (i % 4) as f32 * 0.5],
                            ..Default::default()
                        }),
                    ),
                    (COLLIDER2D.into(), json!(Collider2d::default())),
                ]),
            },
        );
    }
    Scene {
        schema_version: 1,
        id: "97000000-0000-4000-8000-000000000000".into(),
        label: "Mixed static+sleeping+awake 2D benchmark".into(),
        entities,
    }
}

fn bench_mixed_awake_2d() -> Result<serde_json::Value, String> {
    let scene = mixed_awake_2d_scene(1500, 480, 16);
    let make = || {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(Physics2dPlugin)?;
        builder.build(scene.clone(), 55)
    };
    let mut engine = make()?;
    engine.advance(160, InputState::default())?;
    let before_fast = engine.fast_snapshot()?;
    let before_json = engine.checkpoint()?;

    let mut times = Vec::with_capacity(60);
    let mut physics_step_times = Vec::with_capacity(60);
    let epoch = Instant::now();
    for _ in 0..60 {
        let start = Instant::now();
        engine.step(InputState::default())?;
        times.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    let after = engine.checkpoint()?;
    let (alloc_res, alloc_calls, alloc_bytes) =
        allocation_counter::measure(|| engine.step(InputState::default()));
    alloc_res?;
    for _ in 0..30 {
        let mut now_ms = || epoch.elapsed().as_secs_f64() * 1000.0;
        let (res, prof) = engine.step_profiled(InputState::default(), &mut now_ms);
        res?;
        if let Some(sys) = prof.systems.iter().find(|s| s.name == "physics2d.step") {
            physics_step_times.push(sys.duration_ms);
        }
    }

    engine.fast_restore(&before_fast)?;
    engine.advance(60, InputState::default())?;
    if engine.checkpoint()? != after {
        return Err("2D mixed awake fast_restore continuation differs".into());
    }
    let mut json_engine = make()?;
    json_engine.restore(before_json)?;
    json_engine.advance(60, InputState::default())?;
    if json_engine.checkpoint()? != after {
        return Err("2D mixed awake JSON restore continuation differs".into());
    }

    times.sort_by(f64::total_cmp);
    physics_step_times.sort_by(f64::total_cmp);
    Ok(json!({
        "name": "physics2d_static1500_sleeping480_awake16",
        "median_ms": times[times.len() / 2],
        "p95_ms": times[times.len() * 95 / 100],
        "physics_step_median_ms": physics_step_times[physics_step_times.len() / 2],
        "alloc_calls_per_tick": alloc_calls,
        "alloc_bytes_per_tick": alloc_bytes,
        "checkpoint": after.checksum,
    }))
}

fn bench_characters_2d() -> Result<serde_json::Value, String> {
    let mut entities = BTreeMap::new();
    entities.insert(
        "98000000-0000-4000-8000-000000000000".into(),
        EntityDef {
            label: "Floor2d".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [0.0, -1.0, 0.0],
                        scale: [400.0, 2.0, 1.0],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY2D.into(),
                    json!(RigidBody2d {
                        kind: BodyKind2d::Fixed,
                        ..Default::default()
                    }),
                ),
                (COLLIDER2D.into(), json!(Collider2d::default())),
            ]),
        },
    );
    for i in 0..1024usize {
        entities.insert(
            format!("98010000-0000-4000-8000-{i:012}"),
            EntityDef {
                label: format!("Obstacle2d {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [
                                (i % 32) as f32 * 5.0 - 75.0,
                                -8.0 - (i / 32) as f32 * 3.0,
                                0.0
                            ],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Fixed,
                            ..Default::default()
                        }),
                    ),
                    (COLLIDER2D.into(), json!(Collider2d::default())),
                ]),
            },
        );
    }
    for i in 0..32usize {
        entities.insert(
            format!("98020000-0000-4000-8000-{i:012}"),
            EntityDef {
                label: format!("Char2d {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [i as f32 * 5.0 - 75.0, 1.0, 0.0],
                            scale: [0.8, 1.8, 1.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Kinematic,
                            lock_rotation: true,
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER2D.into(),
                        json!(Collider2d {
                            shape: ColliderShape2d::Capsule,
                            ..Default::default()
                        }),
                    ),
                    (
                        CHARACTER_CONTROLLER2D.into(),
                        json!(CharacterController2d::default()),
                    ),
                    (
                        CHARACTER_MOTOR2D.into(),
                        json!(CharacterMotor2d {
                            desired_velocity: if i % 2 == 0 { 3.0 } else { -2.0 },
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
    }
    let scene = Scene {
        schema_version: 1,
        id: "98000000-0000-4000-8000-0000000000ff".into(),
        label: "2D 32 characters on 1024 bodies".into(),
        entities,
    };
    let mut builder = EngineBuilder::new();
    builder.add_plugin(Physics2dPlugin)?;
    let mut engine = builder.build(scene, 57)?;
    engine.advance(10, InputState::default())?;
    let mut times = Vec::with_capacity(40);
    for _ in 0..40 {
        let t0 = Instant::now();
        engine.step(InputState::default())?;
        times.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let cp = engine.checkpoint()?;
    times.sort_by(f64::total_cmp);
    Ok(json!({
        "name": "characters2d_32_on_1024",
        "median_ms": times[times.len() / 2],
        "p95_ms": times[times.len() * 95 / 100],
        "checkpoint": cp.checksum,
    }))
}

fn bench_query_batches_2d() -> Result<serde_json::Value, String> {
    let scene = mixed_awake_2d_scene(1024, 0, 0);
    let mut builder = EngineBuilder::new();
    builder.add_plugin(Physics2dPlugin)?;
    let engine = builder.build(scene, 58)?;
    let world = engine.world();

    let ray_queries: Vec<RayQuery2d> = (0..2048usize)
        .map(|i| RayQuery2d {
            origin: [(i % 64) as f32 * 1.8, 5.0 - (i / 64) as f32 * 1.5],
            direction: [0.0, -1.0],
            max_distance: 40.0,
            ..Default::default()
        })
        .collect();
    let shape_queries: Vec<ShapeCastQuery2d> = (0..2048usize)
        .map(|i| ShapeCastQuery2d {
            query: ShapeQuery2d {
                shape: ConvexShape2d::Circle { diameter: 0.7 },
                position: [(i % 64) as f32 * 1.8, 5.0 - (i / 64) as f32 * 1.5],
                ..Default::default()
            },
            direction: [0.0, -1.0],
            max_distance: 40.0,
        })
        .collect();

    let _ = ray_cast_batch(world, &ray_queries)?;
    let _ = shape_cast_batch(world, &shape_queries)?;

    let rays_1t: Vec<_> = ray_queries
        .iter()
        .map(|q| ray_cast(world, q))
        .collect::<Result<Vec<_>, _>>()?;
    let rays_mt = ray_cast_batch(world, &ray_queries)?;
    if rays_1t != rays_mt {
        return Err("2D ray batch 1T vs MT mismatch".into());
    }
    let shapes_1t: Vec<_> = shape_queries
        .iter()
        .map(|q| shape_cast(world, q))
        .collect::<Result<Vec<_>, _>>()?;
    let shapes_mt = shape_cast_batch(world, &shape_queries)?;
    if shapes_1t != shapes_mt {
        return Err("2D shape cast batch 1T vs MT mismatch".into());
    }

    let mut ray_1t_times = Vec::with_capacity(20);
    let mut ray_mt_times = Vec::with_capacity(20);
    let mut shape_1t_times = Vec::with_capacity(20);
    let mut shape_mt_times = Vec::with_capacity(20);
    for _ in 0..20 {
        let t0 = Instant::now();
        let _ = ray_queries
            .iter()
            .map(|q| ray_cast(world, q))
            .collect::<Result<Vec<_>, _>>()?;
        ray_1t_times.push(t0.elapsed().as_secs_f64() * 1000.0);

        let t1 = Instant::now();
        let _ = ray_cast_batch(world, &ray_queries)?;
        ray_mt_times.push(t1.elapsed().as_secs_f64() * 1000.0);

        let t2 = Instant::now();
        let _ = shape_queries
            .iter()
            .map(|q| shape_cast(world, q))
            .collect::<Result<Vec<_>, _>>()?;
        shape_1t_times.push(t2.elapsed().as_secs_f64() * 1000.0);

        let t3 = Instant::now();
        let _ = shape_cast_batch(world, &shape_queries)?;
        shape_mt_times.push(t3.elapsed().as_secs_f64() * 1000.0);
    }
    ray_1t_times.sort_by(f64::total_cmp);
    ray_mt_times.sort_by(f64::total_cmp);
    shape_1t_times.sort_by(f64::total_cmp);
    shape_mt_times.sort_by(f64::total_cmp);
    Ok(json!({
        "name": "queries2d_2048_on_1024",
        "workers": engine_physics2d::parallel::worker_count(),
        "ray_1t_median_ms": ray_1t_times[ray_1t_times.len() / 2],
        "ray_mt_median_ms": ray_mt_times[ray_mt_times.len() / 2],
        "shape_1t_median_ms": shape_1t_times[shape_1t_times.len() / 2],
        "shape_mt_median_ms": shape_mt_times[shape_mt_times.len() / 2],
        "ray_hits": rays_mt.iter().filter(|h| h.is_some()).count(),
        "shape_hits": shapes_mt.iter().filter(|h| h.is_some()).count(),
    }))
}

fn main() -> Result<(), String> {
    let cases = vec![
        bench_mixed_awake_2d()?,
        bench_characters_2d()?,
        bench_query_batches_2d()?,
    ];
    println!(
        "{}",
        json!({
            "scope": "Paired release O(awake) 2D physics sync, characters, and query benchmarks",
            "cases": cases,
        })
    );
    Ok(())
}
