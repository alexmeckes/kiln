//! Paired release benchmark for moving 3D rigid bodies and animated rigs / blend graphs.
//!
//! Measures steady-state `Engine::step` latency (median/p95 ms), heap allocation count/bytes,
//! and exact final checkpoint checksums so before/after optimizations can prove bit-exact parity.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

use engine_core::{EngineBuilder, InputState, Transform};
use engine_features::{
    ANIMATION_BLEND_GRAPH, ANIMATION_PARAMETERS, AnimationBlendGraph, AnimationParameter,
    AnimationParameters, AnimationProperty, BlendNode, BlendSample, FeaturesPlugin, JOINT, Joint,
    JointTrack, Keyframe, RIG, Rig, RigClip,
};
use engine_model::{EntityDef, Scene};
use engine_physics::{Collider, PhysicsPlugin, RigidBody};
use serde_json::json;
use std::{collections::BTreeMap, time::Instant};

fn moving_bodies_3d_scene(count: usize) -> Scene {
    let mut entities = BTreeMap::new();
    entities.insert(
        "94000000-0000-4000-8000-000000000000".into(),
        EntityDef {
            label: "Floor".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [0., -1., 0.],
                        scale: [200., 2., 200.],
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
                        sensor: false
                    }),
                ),
            ]),
        },
    );
    for index in 1..=count {
        let i = index - 1;
        let transform = Transform {
            translation: [
                (i % 16) as f32 * 2.5 - 18.0,
                2.0 + (i / 16) as f32 * 1.5,
                (i / 16) as f32 * 2.5 - 18.0,
            ],
            ..Default::default()
        };
        entities.insert(
            format!("94000000-0000-4000-8000-{index:012}"),
            EntityDef {
                label: format!("Dynamic {index}"),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(transform)),
                    (
                        "engine.rigid_body@1".into(),
                        json!(RigidBody {
                            kind: "dynamic".into(),
                            velocity: [((i % 5) as f32 - 2.0) * 0.5, 0.5, 0.25],
                            gravity_scale: 1.0,
                            restitution: 0.6,
                            ..Default::default()
                        }),
                    ),
                    (
                        "engine.collider@1".into(),
                        json!(Collider {
                            shape: "box".into(),
                            sensor: false
                        }),
                    ),
                ]),
            },
        );
    }
    Scene {
        schema_version: 1,
        id: "93000000-0000-4000-8000-000000000010".into(),
        label: "Moving 3D bodies benchmark".into(),
        entities,
    }
}

fn make_clip(joint_count: usize, amp: f32) -> RigClip {
    let tracks = (0..joint_count)
        .map(|j| JointTrack {
            joint: format!("j{j:02}"),
            property: AnimationProperty::Translation,
            keys: vec![
                Keyframe {
                    tick: 0,
                    value: vec![0., j as f32 * 0.1, 0.],
                },
                Keyframe {
                    tick: 30,
                    value: vec![amp, j as f32 * 0.1 + 0.25, 0.],
                },
                Keyframe {
                    tick: 60,
                    value: vec![0., j as f32 * 0.1, 0.],
                },
            ],
        })
        .collect();
    RigClip {
        duration_ticks: 60,
        looped: true,
        tracks,
        markers: Vec::new(),
    }
}

fn animation_scene(rig_count: usize, blend_count: usize, joints_per_rig: usize) -> Scene {
    let mut entities = BTreeMap::new();
    let total = rig_count + blend_count;
    let mut next_id = 1usize;
    for idx in 0..total {
        let rig_id = format!("95000000-0000-4000-8000-{next_id:012}");
        next_id += 1;
        let is_blend = idx >= rig_count;
        let mut clips = BTreeMap::new();
        clips.insert("idle".into(), make_clip(joints_per_rig, 0.2));
        clips.insert("run".into(), make_clip(joints_per_rig, 1.0));
        let rig = Rig {
            autoplay: (!is_blend).then(|| "idle".into()),
            clips_asset: None,
            clips: clips.into(),
        };
        let mut components = BTreeMap::from([
            ("engine.transform3d@1".into(), json!(Transform::default())),
            (RIG.into(), json!(rig)),
        ]);
        if is_blend {
            let graph = AnimationBlendGraph {
                autoplay: true,
                root: "locomotion".into(),
                nodes: BTreeMap::from([
                    (
                        "idle_leaf".into(),
                        BlendNode::Clip {
                            clip: "idle".into(),
                        },
                    ),
                    ("run_leaf".into(), BlendNode::Clip { clip: "run".into() }),
                    (
                        "locomotion".into(),
                        BlendNode::Blend1d {
                            parameter: "speed".into(),
                            samples: vec![
                                BlendSample {
                                    node: "idle_leaf".into(),
                                    position: 0.0,
                                },
                                BlendSample {
                                    node: "run_leaf".into(),
                                    position: 1.0,
                                },
                            ],
                        },
                    ),
                ]),
            };
            let params = AnimationParameters {
                values: BTreeMap::from([("speed".into(), AnimationParameter::Number(0.35))]),
            };
            components.insert(ANIMATION_BLEND_GRAPH.into(), json!(graph));
            components.insert(ANIMATION_PARAMETERS.into(), json!(params));
        }
        entities.insert(
            rig_id.clone(),
            EntityDef {
                label: format!("Rig {idx}"),
                parent: None,
                components,
            },
        );
        for j in 0..joints_per_rig {
            let joint_id = format!("95000000-0000-4000-8000-{next_id:012}");
            next_id += 1;
            let rest = Transform {
                translation: [0., j as f32 * 0.1, 0.],
                ..Default::default()
            };
            entities.insert(
                joint_id,
                EntityDef {
                    label: format!("Rig {idx} Joint {j}"),
                    parent: Some(rig_id.clone()),
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(rest)),
                        (
                            JOINT.into(),
                            json!(Joint {
                                rig: rig_id.clone(),
                                name: format!("j{j:02}"),
                                rest,
                            }),
                        ),
                    ]),
                },
            );
        }
    }
    Scene {
        schema_version: 1,
        id: "93000000-0000-4000-8000-000000000011".into(),
        label: "Animation rig and blend benchmark".into(),
        entities,
    }
}

fn bench_physics_moving() -> Result<serde_json::Value, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin)?;
    let mut engine = builder.build(moving_bodies_3d_scene(256), 7)?;
    engine.advance(10, InputState::default())?;
    let mut times = Vec::with_capacity(60);
    for _ in 0..60 {
        let start = Instant::now();
        engine.step(InputState::default())?;
        times.push(start.elapsed().as_secs_f64() * 1000.);
    }
    let (alloc_res, alloc_calls, alloc_bytes) =
        allocation_counter::measure(|| engine.step(InputState::default()));
    alloc_res?;
    let checkpoint = engine.checkpoint()?;
    times.sort_by(f64::total_cmp);
    Ok(json!({
        "name": "physics3d_moving_256",
        "median_ms": times[times.len() / 2],
        "p95_ms": times[times.len() * 95 / 100],
        "alloc_calls_per_tick": alloc_calls,
        "alloc_bytes_per_tick": alloc_bytes,
        "checkpoint": checkpoint.checksum,
    }))
}

fn bench_animation() -> Result<serde_json::Value, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    let mut engine = builder.build(animation_scene(16, 16, 20), 11)?;
    engine.advance(10, InputState::default())?;
    let mut times = Vec::with_capacity(60);
    for _ in 0..60 {
        let start = Instant::now();
        engine.step(InputState::default())?;
        times.push(start.elapsed().as_secs_f64() * 1000.);
    }
    let (alloc_res, alloc_calls, alloc_bytes) =
        allocation_counter::measure(|| engine.step(InputState::default()));
    alloc_res?;
    let checkpoint = engine.checkpoint()?;
    times.sort_by(f64::total_cmp);
    Ok(json!({
        "name": "animation_16rigs_16blends_20joints",
        "median_ms": times[times.len() / 2],
        "p95_ms": times[times.len() * 95 / 100],
        "alloc_calls_per_tick": alloc_calls,
        "alloc_bytes_per_tick": alloc_bytes,
        "checkpoint": checkpoint.checksum,
    }))
}

fn main() -> Result<(), String> {
    let physics = bench_physics_moving()?;
    let animation = bench_animation()?;
    println!("{}", json!({"cases": [physics, animation]}));
    Ok(())
}
