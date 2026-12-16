//! Completed-physics query scaling; no backend copies, ticks or GPU in timing.
use engine_core::{Engine, EngineBuilder, InputState, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics::{
    Collider, ConvexShape3d, OverlapQuery3d, PhysicsPlugin, RayQuery3d, RigidBody,
    ShapeCastQuery3d, ShapeQuery3d, filtered_ray_cast, filtered_ray_cast_batch, overlap_batch,
    shape_cast_batch,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, hint::black_box, path::Path, time::Instant};
fn id(index: usize) -> String {
    format!("e8000000-0000-4000-8000-{index:012}")
}
fn scene(count: usize) -> Scene {
    Scene {
        schema_version: 1,
        id: "e8000000-0000-4000-9000-000000000000".into(),
        label: "Completed query scaling".into(),
        entities: (0..count)
            .map(|index| {
                (
                    id(index),
                    EntityDef {
                        label: "Static query box".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                json!(Transform {
                                    translation: [
                                        (index % 32) as f32 * 3.,
                                        0.,
                                        (index / 32) as f32 * 3.
                                    ],
                                    ..Default::default()
                                }),
                            ),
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
                                    sensor: index % 8 == 0
                                }),
                            ),
                        ]),
                    },
                )
            })
            .collect(),
    }
}
fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.set_application_identity(&engine_core::canonical_hash(&"query-scaling-v1")?)?;
    builder.add_plugin(PhysicsPlugin)?;
    Ok(builder)
}
fn query_batch(
    engine: &Engine,
    kind: &str,
    requests: usize,
    colliders: usize,
) -> Result<Vec<Value>, String> {
    match kind {
        "ray" => {
            let batch: Vec<RayQuery3d> = (0..requests)
                .map(|index| {
                    let target = index % colliders;
                    let position = [(target % 32) as f32 * 3., 0., (target / 32) as f32 * 3.];
                    RayQuery3d {
                        origin: [position[0], 10., position[2]],
                        direction: [0., -1., 0.],
                        max_distance: 20.,
                        ..Default::default()
                    }
                })
                .collect();
            let results = filtered_ray_cast_batch(engine.world(), &batch)?;
            results
                .into_iter()
                .enumerate()
                .map(|(index, result)| {
                    let target = index % colliders;
                    if result.as_ref().map(|hit| hit.entity_id.as_str())
                        != (!target.is_multiple_of(8)).then(|| id(target)).as_deref()
                    {
                        return Err("Ray sensor/default or geometric result differs".into());
                    }
                    Ok(json!(result))
                })
                .collect()
        }
        "sphere_cast" => {
            let batch: Vec<ShapeCastQuery3d> = (0..requests)
                .map(|index| {
                    let target = index % colliders;
                    let position = [(target % 32) as f32 * 3., 0., (target / 32) as f32 * 3.];
                    ShapeCastQuery3d {
                        query: ShapeQuery3d {
                            shape: ConvexShape3d::Sphere { radius: 0.25 },
                            position: [position[0], 10., position[2]],
                            ..Default::default()
                        },
                        direction: [0., -1., 0.],
                        max_distance: 20.,
                    }
                })
                .collect();
            let results = shape_cast_batch(engine.world(), &batch)?;
            results
                .into_iter()
                .enumerate()
                .map(|(index, result)| {
                    let target = index % colliders;
                    if result.as_ref().map(|hit| hit.entity_id.as_str())
                        != (!target.is_multiple_of(8)).then(|| id(target)).as_deref()
                    {
                        return Err("Shape sensor/default or geometric result differs".into());
                    }
                    Ok(json!(result))
                })
                .collect()
        }
        "overlap" => {
            let batch: Vec<OverlapQuery3d> = (0..requests)
                .map(|index| {
                    let target = index % colliders;
                    let position = [(target % 32) as f32 * 3., 0., (target / 32) as f32 * 3.];
                    OverlapQuery3d {
                        query: ShapeQuery3d {
                            shape: ConvexShape3d::Sphere { radius: 0.25 },
                            position,
                            ..Default::default()
                        },
                        limit: 16,
                    }
                })
                .collect();
            let results = overlap_batch(engine.world(), &batch)?;
            results
                .into_iter()
                .enumerate()
                .map(|(index, result)| {
                    let target = index % colliders;
                    let expected = if target.is_multiple_of(8) {
                        vec![]
                    } else {
                        vec![id(target)]
                    };
                    if result.entity_ids != expected {
                        return Err("Overlap sensor/default or geometric result differs".into());
                    }
                    Ok(json!(result))
                })
                .collect()
        }
        _ => unreachable!(),
    }
}
fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 3 || args[1] != "--output" {
        return Err("Use --output NEW_DIRECTORY".into());
    }
    let output = Path::new(&args[2]);
    fs::create_dir(output).map_err(|e| e.to_string())?;
    let mut cases = BTreeMap::new();
    for colliders in [64, 512, 2048] {
        let source = scene(colliders);
        let mut engine = builder()?.build(source.clone(), 17)?;
        engine.step(InputState::default())?;
        let before = engine.checkpoint()?;
        // Explicit sensor opt-in and exclusion retain their original semantics.
        let probe = RayQuery3d {
            origin: [0., 10., 0.],
            direction: [0., -1., 0.],
            max_distance: 20.,
            include_sensors: true,
            ..Default::default()
        };
        assert_eq!(
            filtered_ray_cast(engine.world(), &probe)?
                .unwrap()
                .entity_id,
            id(0)
        );
        assert!(
            filtered_ray_cast(
                engine.world(),
                &RayQuery3d {
                    excluded_entities: vec![id(0)],
                    ..probe
                }
            )?
            .is_none()
        );
        for kind in ["ray", "sphere_cast", "overlap"] {
            for requests in [1, 16, 128] {
                let expected = query_batch(&engine, kind, requests, colliders)?;
                let mut samples = Vec::new();
                for pass in 0..10 {
                    let start = Instant::now();
                    let actual =
                        black_box(query_batch(black_box(&engine), kind, requests, colliders)?);
                    let duration = start.elapsed().as_secs_f64() * 1000.;
                    if actual != expected {
                        return Err("Repeated complete query results differ".into());
                    }
                    if pass >= 3 {
                        samples.push(duration);
                    }
                }
                samples.sort_by(f64::total_cmp);
                cases.insert(format!("{colliders}-{kind}-{requests}"),json!({"colliders":colliders,"requests":requests,"kind":kind,
                "median_ms":samples[3],"p95_ms":samples[6],"samples_ms":samples,"results":expected}));
            }
        }
        if engine.checkpoint()? != before {
            return Err("Read-only queries changed the complete physics checkpoint".into());
        }
        let restored = builder()?.restore_checkpoint(source, before.clone())?;
        if restored.checkpoint()? != before {
            return Err("Restored physics checkpoint differs".into());
        }
        for kind in ["ray", "sphere_cast", "overlap"] {
            if query_batch(&restored, kind, 128, colliders)?
                != query_batch(&engine, kind, 128, colliders)?
            {
                return Err("Restored query frame differs".into());
            }
        }
        fs::write(
            output.join(format!("{colliders}.state.json")),
            serde_json::to_vec(&before).unwrap(),
        )
        .map_err(|e| e.to_string())?;
    }
    let report = json!({"scope":"Dev-profile completed-pose CPU queries; includes bounded argument/result projection, excludes ticks/startup/checkpoint serialization/GPU. Three warmups/seven samples. Rays/shapes exclude sensors by default; opt-in and exclusions checked. Complete checkpoints unchanged and restored results equal.","cases":cases});
    fs::write(
        output.join("report.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    println!("{report}");
    Ok(())
}
