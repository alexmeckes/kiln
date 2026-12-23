//! Paired release benchmark for O(awake) 3D physics sync and parallel spatial query batches.
//!
//! Covers:
//! 1. Large mixed world: 1,500 fixed + 480 sleeping dynamic + 16 awake dynamic bodies,
//!    verifying exact `fast_restore` + JSON `restore` continuation parity.
//! 2. Multi-raycast & multi-shapecast batches (256 rays + 256 shape casts against 2,048 bodies),
//!    comparing sequential 1T vs parallel MT execution with exact bit-identical hit parity.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

use engine_core::{EngineBuilder, InputState, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics::{
    Collider, ConvexShape3d, PhysicsPlugin, RayQuery3d, RigidBody, ShapeCastQuery3d, ShapeQuery3d,
    filtered_ray_cast, filtered_ray_cast_batch, shape_cast, shape_cast_batch,
};
use serde_json::json;
use std::{collections::BTreeMap, time::Instant};

fn mixed_awake_3d_scene(fixed_count: usize, sleeping_count: usize, awake_count: usize) -> Scene {
    let mut entities = BTreeMap::new();
    let mut seq = 0usize;
    for i in 0..fixed_count {
        seq += 1;
        let transform = Transform {
            translation: [(i % 40) as f32 * 3.0, -4.0, (i / 40) as f32 * 3.0],
            ..Default::default()
        };
        entities.insert(
            format!("96000000-0000-4000-8000-{seq:012}"),
            EntityDef {
                label: format!("Fixed {i}"),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(transform)),
                    (
                        "engine.rigid_body@1".into(),
                        json!(RigidBody {
                            kind: "fixed".into(),
                            ..Default::default()
                        }),
                    ),
                    (
                        "engine.collider@1".into(),
                        json!(Collider {
                            shape: "box".into(),
                            sensor: false,
                        }),
                    ),
                ]),
            },
        );
    }
    for i in 0..sleeping_count {
        seq += 1;
        let transform = Transform {
            translation: [
                (i % 24) as f32 * 3.0 + 150.0,
                4.0,
                (i / 24) as f32 * 3.0 + 150.0,
            ],
            ..Default::default()
        };
        entities.insert(
            format!("96000000-0000-4000-8000-{seq:012}"),
            EntityDef {
                label: format!("Sleeping {i}"),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(transform)),
                    (
                        "engine.rigid_body@1".into(),
                        json!(RigidBody {
                            kind: "dynamic".into(),
                            gravity_scale: 0.0,
                            ..Default::default()
                        }),
                    ),
                    (
                        "engine.collider@1".into(),
                        json!(Collider {
                            shape: "box".into(),
                            sensor: false,
                        }),
                    ),
                ]),
            },
        );
    }
    for i in 0..awake_count {
        seq += 1;
        let transform = Transform {
            translation: [
                -40.0 - (i % 4) as f32 * 4.0,
                12.0 + (i / 4) as f32 * 3.0,
                0.0,
            ],
            ..Default::default()
        };
        entities.insert(
            format!("96000000-0000-4000-8000-{seq:012}"),
            EntityDef {
                label: format!("Awake {i}"),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(transform)),
                    (
                        "engine.rigid_body@1".into(),
                        json!(RigidBody {
                            kind: "dynamic".into(),
                            gravity_scale: 0.0,
                            velocity: [0.0, 0.0, 3.0 + (i % 4) as f32 * 0.5],
                            ..Default::default()
                        }),
                    ),
                    (
                        "engine.collider@1".into(),
                        json!(Collider {
                            shape: "box".into(),
                            sensor: false,
                        }),
                    ),
                ]),
            },
        );
    }
    Scene {
        schema_version: 1,
        id: "96000000-0000-4000-8000-000000000000".into(),
        label: "Mixed static+sleeping+awake 3D benchmark".into(),
        entities,
    }
}

fn bench_mixed_awake() -> Result<serde_json::Value, String> {
    let scene = mixed_awake_3d_scene(1500, 480, 16);
    let make = || {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin)?;
        builder.build(scene.clone(), 55)
    };
    let mut engine = make()?;
    // Settle zero-gravity stationary dynamic bodies into Rapier sleep state.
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
        if let Some(sys) = prof.systems.iter().find(|s| s.name == "physics.step") {
            physics_step_times.push(sys.duration_ms);
        }
    }

    engine.fast_restore(&before_fast)?;
    engine.advance(60, InputState::default())?;
    if engine.checkpoint()? != after {
        return Err("3D mixed awake fast_restore continuation differs".into());
    }
    let mut json_engine = make()?;
    json_engine.restore(before_json)?;
    json_engine.advance(60, InputState::default())?;
    if json_engine.checkpoint()? != after {
        return Err("3D mixed awake JSON restore continuation differs".into());
    }

    times.sort_by(f64::total_cmp);
    physics_step_times.sort_by(f64::total_cmp);
    Ok(json!({
        "name": "physics3d_static1500_sleeping480_awake16",
        "median_ms": times[times.len() / 2],
        "p95_ms": times[times.len() * 95 / 100],
        "physics_step_median_ms": physics_step_times[physics_step_times.len() / 2],
        "alloc_calls_per_tick": alloc_calls,
        "alloc_bytes_per_tick": alloc_bytes,
        "checkpoint": after.checksum,
    }))
}

fn bench_query_batches() -> Result<serde_json::Value, String> {
    let scene = mixed_awake_3d_scene(2048, 0, 0);
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin)?;
    let engine = builder.build(scene, 56)?;
    let world = engine.world();

    let ray_queries: Vec<RayQuery3d> = (0..2048usize)
        .map(|i| RayQuery3d {
            origin: [(i % 64) as f32 * 1.8, 10.0, (i / 64) as f32 * 3.5],
            direction: [0.0, -1.0, 0.0],
            max_distance: 30.0,
            ..Default::default()
        })
        .collect();
    let shape_queries: Vec<ShapeCastQuery3d> = (0..2048usize)
        .map(|i| ShapeCastQuery3d {
            query: ShapeQuery3d {
                shape: ConvexShape3d::Sphere { radius: 0.35 },
                position: [(i % 64) as f32 * 1.8, 10.0, (i / 64) as f32 * 3.5],
                ..Default::default()
            },
            direction: [0.0, -1.0, 0.0],
            max_distance: 30.0,
        })
        .collect();

    // Warm up QueryScene + thread pool
    let _ = filtered_ray_cast_batch(world, &ray_queries)?;
    let _ = shape_cast_batch(world, &shape_queries)?;

    // Verify exact 1T vs MT parity
    let rays_1t: Vec<_> = ray_queries
        .iter()
        .map(|q| filtered_ray_cast(world, q))
        .collect::<Result<Vec<_>, _>>()?;
    let rays_mt = filtered_ray_cast_batch(world, &ray_queries)?;
    if rays_1t != rays_mt {
        return Err("3D ray batch 1T vs MT mismatch".into());
    }
    let shapes_1t: Vec<_> = shape_queries
        .iter()
        .map(|q| shape_cast(world, q))
        .collect::<Result<Vec<_>, _>>()?;
    let shapes_mt = shape_cast_batch(world, &shape_queries)?;
    if shapes_1t != shapes_mt {
        return Err("3D shape cast batch 1T vs MT mismatch".into());
    }

    let mut ray_1t_times = Vec::with_capacity(20);
    let mut ray_mt_times = Vec::with_capacity(20);
    let mut shape_1t_times = Vec::with_capacity(20);
    let mut shape_mt_times = Vec::with_capacity(20);
    for _ in 0..20 {
        let t0 = Instant::now();
        let _ = ray_queries
            .iter()
            .map(|q| filtered_ray_cast(world, q))
            .collect::<Result<Vec<_>, _>>()?;
        ray_1t_times.push(t0.elapsed().as_secs_f64() * 1000.0);

        let t1 = Instant::now();
        let _ = filtered_ray_cast_batch(world, &ray_queries)?;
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
        "name": "queries3d_2048_on_2048",
        "workers": engine_physics::parallel::worker_count(),
        "ray_1t_median_ms": ray_1t_times[ray_1t_times.len() / 2],
        "ray_mt_median_ms": ray_mt_times[ray_mt_times.len() / 2],
        "shape_1t_median_ms": shape_1t_times[shape_1t_times.len() / 2],
        "shape_mt_median_ms": shape_mt_times[shape_mt_times.len() / 2],
        "ray_hits": rays_mt.iter().filter(|h| h.is_some()).count(),
        "shape_hits": shapes_mt.iter().filter(|h| h.is_some()).count(),
    }))
}

fn main() -> Result<(), String> {
    let cases = vec![bench_mixed_awake()?, bench_query_batches()?];
    println!(
        "{}",
        json!({
            "scope": "Paired release O(awake) 3D physics sync and parallel query benchmarks",
            "cases": cases,
        })
    );
    Ok(())
}
