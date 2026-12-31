//! Full-stack Phase 1-4 determinism & scale regression test.
//!
//! Exercises static + dynamic 3D rigid bodies with complex colliders (box, sphere, capsule,
//! trimesh, convex_hull, compound), animated skeletal rigs (AnimationMachine, AnimationBlendGraph,
//! TwoBoneIK), CPU cohort SoA + GPU particle emitters, occluded 3D perception sensors, pure
//! `SelfOnly` and global-mutating scripts with spatial queries, deterministic gameplay rules,
//! and `WorldSession` persistent entities across scene transitions — asserting bit-exact
//! `state_hash()`, `checkpoint()`, and `save_game()` parity between single-threaded
//! (`parallel_systems = false`) and multi-threaded (`parallel_systems = true`) execution.

use engine_core::{EngineBuilder, InputState, Plugin, Transform};
use engine_features::{
    ANIMATION_BLEND_GRAPH, ANIMATION_MACHINE, ANIMATION_PARAMETERS, FeaturesPlugin, JOINT,
    PARTICLE_EMITTER, PERCEPTION, PERCEPTION_TARGET, PERSISTENT_ENTITY, ParticleState,
    PerceptionPlugin, RIG, RULES, RigState, RulesPlugin, RulesState, SCRIPT, ScriptPlugin,
    ScriptState, TWO_BONE_IK, WORLD, inspect_perception,
};
use engine_model::{EntityDef, Scene, gpu_particles::GPU_PARTICLE_EMITTER};
use engine_runtime::session::{WorldBundle, WorldSession};
use serde_json::json;
use std::collections::BTreeMap;

const HUB: &str = "804b0000-0000-4000-8000-000000000001";
const ARENA: &str = "804b0000-0000-4000-8000-000000000002";
const TRANSITION_TO_ARENA: &str = "804b0000-0000-4000-8000-000000000003";
const META: &str = "804b0000-0000-4000-8000-000000000004";

const PERSISTENT_HERO: &str = "804b0000-0000-4000-8000-000000000100";
const PERSISTENT_HERO_ROOT: &str = "804b0000-0000-4000-8000-000000000101";
const PERSISTENT_HERO_MID: &str = "804b0000-0000-4000-8000-000000000102";
const PERSISTENT_HERO_TIP: &str = "804b0000-0000-4000-8000-000000000103";
const PERSISTENT_PARTICLES: &str = "804b0000-0000-4000-8000-000000000110";
const PERSISTENT_RULES: &str = "804b0000-0000-4000-8000-000000000120";
const PERSISTENT_SCRIPT: &str = "804b0000-0000-4000-8000-000000000130";

fn uuid(group: u16, index: u32) -> String {
    format!("804b{group:04x}-0000-4000-8000-{index:012x}")
}

fn full_stack_builder(parallel: bool) -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    #[cfg(feature = "physics3d")]
    engine_physics::PhysicsPlugin.build(&mut builder).unwrap();
    FeaturesPlugin.build(&mut builder).unwrap();
    PerceptionPlugin.build(&mut builder).unwrap();
    ScriptPlugin.build(&mut builder).unwrap();
    RulesPlugin.build(&mut builder).unwrap();
    builder
        .register_action("pulse", "Deterministic gameplay pulse", 0.0, 1.0)
        .unwrap();
    builder.set_parallel_systems(parallel);
    builder
}

fn rig_clips_json() -> serde_json::Value {
    json!({
        "idle": {
            "duration_ticks": 16,
            "looped": true,
            "markers": [{ "tick": 8, "name": "idle_mid" }],
            "tracks": [
                {
                    "joint": "root",
                    "property": "translation",
                    "keys": [
                        { "tick": 0, "value": [0.0, 0.0, 0.0] },
                        { "tick": 8, "value": [0.0, 0.25, 0.0] },
                        { "tick": 16, "value": [0.0, 0.0, 0.0] }
                    ]
                },
                {
                    "joint": "mid",
                    "property": "translation",
                    "keys": [
                        { "tick": 0, "value": [0.0, 1.0, 0.0] },
                        { "tick": 8, "value": [0.15, 1.1, 0.0] },
                        { "tick": 16, "value": [0.0, 1.0, 0.0] }
                    ]
                }
            ]
        },
        "run": {
            "duration_ticks": 12,
            "looped": true,
            "markers": [{ "tick": 6, "name": "stride" }],
            "tracks": [
                {
                    "joint": "root",
                    "property": "translation",
                    "keys": [
                        { "tick": 0, "value": [0.0, 0.0, 0.0] },
                        { "tick": 6, "value": [0.0, 0.15, 0.6] },
                        { "tick": 12, "value": [0.0, 0.0, 1.2] }
                    ]
                },
                {
                    "joint": "tip",
                    "property": "translation",
                    "keys": [
                        { "tick": 0, "value": [0.0, 1.0, 0.0] },
                        { "tick": 6, "value": [-0.2, 1.05, 0.2] },
                        { "tick": 12, "value": [0.0, 1.0, 0.0] }
                    ]
                }
            ]
        }
    })
}

fn octahedron_hull_vertices() -> serde_json::Value {
    json!([
        [0.6, 0.0, 0.0],
        [-0.6, 0.0, 0.0],
        [0.0, 0.8, 0.0],
        [0.0, -0.8, 0.0],
        [0.0, 0.0, 0.6],
        [0.0, 0.0, -0.6]
    ])
}

#[cfg(feature = "physics3d")]
fn add_physics_3d_entities(entities: &mut BTreeMap<String, EntityDef>, group_offset: u16) {
    use engine_physics::{
        COLLIDER, COMPOUND_COLLIDER, CONVEX_COLLIDER, RIGID_BODY, TRIMESH_COLLIDER,
    };

    // Fixed ground slab.
    entities.insert(
        uuid(10 + group_offset, 0),
        EntityDef {
            label: "GroundFloor".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [0.0, -0.5, 0.0],
                        scale: [80.0, 1.0, 80.0],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!({
                        "kind": "fixed",
                        "mass": 1.0,
                        "restitution": 0.15,
                        "friction": 0.7,
                        "velocity": [0.0, 0.0, 0.0],
                        "gravity_scale": 0.0
                    }),
                ),
                (COLLIDER.into(), json!({ "shape": "box", "sensor": false })),
            ]),
        },
    );

    // Fixed static trimesh ramp.
    entities.insert(
        uuid(10 + group_offset, 1),
        EntityDef {
            label: "StaticRamp".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [-8.0, 0.0, 0.0],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!({
                        "kind": "fixed",
                        "mass": 1.0,
                        "restitution": 0.2,
                        "friction": 0.5,
                        "velocity": [0.0, 0.0, 0.0],
                        "gravity_scale": 0.0
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!({ "shape": "trimesh", "sensor": false }),
                ),
                (
                    TRIMESH_COLLIDER.into(),
                    json!({
                        "vertices": [
                            [-3.0, 0.0, -3.0],
                            [3.0, 1.5, -3.0],
                            [3.0, 1.5, 3.0],
                            [-3.0, 0.0, 3.0]
                        ],
                        "triangles": [[0, 1, 2], [0, 2, 3]]
                    }),
                ),
            ]),
        },
    );

    // Fixed static compound barrier (also occludes perception sight lines).
    entities.insert(
        uuid(10 + group_offset, 2),
        EntityDef {
            label: "StaticCompoundBarrier".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [3.0, 1.0, 0.0],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!({
                        "kind": "fixed",
                        "mass": 1.0,
                        "restitution": 0.2,
                        "friction": 0.6,
                        "velocity": [0.0, 0.0, 0.0],
                        "gravity_scale": 0.0
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!({ "shape": "compound", "sensor": false }),
                ),
                (
                    COMPOUND_COLLIDER.into(),
                    json!({
                        "parts": [
                            {
                                "shape": { "kind": "box", "size": [0.8, 2.0, 2.4] },
                                "translation": [0.0, 0.0, 0.0],
                                "rotation": [0.0, 0.0, 0.0, 1.0]
                            },
                            {
                                "shape": { "kind": "capsule", "radius": 0.35, "height": 1.2 },
                                "translation": [0.0, 1.4, 0.0],
                                "rotation": [0.0, 0.0, 0.0, 1.0]
                            }
                        ]
                    }),
                ),
            ]),
        },
    );

    // Dynamic convex_hull bodies (exercises cached QuickHull + two-tier BVH + Rapier 0.36 solver).
    for i in 0..8u32 {
        let x = -9.5 + (i as f32) * 1.4;
        let y = 2.6 + (i % 3) as f32 * 1.1;
        let z = -2.0 + (i % 4) as f32 * 1.3;
        entities.insert(
            uuid(11 + group_offset, i),
            EntityDef {
                label: format!("HullBody_{i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [x, y, z],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!({
                            "kind": "dynamic",
                            "mass": 2.0 + (i % 3) as f32 * 0.5,
                            "restitution": 0.3,
                            "friction": 0.5,
                            "velocity": [0.6 - (i % 2) as f32 * 1.2, 0.0, 0.25],
                            "gravity_scale": 1.0
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!({ "shape": "convex_hull", "sensor": false }),
                    ),
                    (
                        CONVEX_COLLIDER.into(),
                        json!({ "vertices": octahedron_hull_vertices() }),
                    ),
                ]),
            },
        );
    }

    // Dynamic compound bodies.
    for i in 0..6u32 {
        let x = -4.0 + (i as f32) * 1.8;
        let y = 3.2 + (i % 2) as f32 * 1.2;
        let z = 3.5 + (i % 3) as f32 * 1.2;
        entities.insert(
            uuid(12 + group_offset, i),
            EntityDef {
                label: format!("CompoundBody_{i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [x, y, z],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!({
                            "kind": "dynamic",
                            "mass": 3.0,
                            "restitution": 0.25,
                            "friction": 0.6,
                            "velocity": [-0.3, 0.0, -0.4],
                            "gravity_scale": 1.0
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!({ "shape": "compound", "sensor": false }),
                    ),
                    (
                        COMPOUND_COLLIDER.into(),
                        json!({
                            "parts": [
                                {
                                    "shape": { "kind": "box", "size": [0.7, 0.5, 0.7] },
                                    "translation": [0.0, 0.0, 0.0],
                                    "rotation": [0.0, 0.0, 0.0, 1.0]
                                },
                                {
                                    "shape": { "kind": "sphere", "radius": 0.35 },
                                    "translation": [0.0, 0.45, 0.0],
                                    "rotation": [0.0, 0.0, 0.0, 1.0]
                                }
                            ]
                        }),
                    ),
                    (PERCEPTION_TARGET.into(), json!({})),
                ]),
            },
        );
    }

    // Dynamic spheres and capsules (tagged as perception targets to exercise moving raycast/cone hits).
    for i in 0..10u32 {
        let is_capsule = i % 2 == 0;
        let x = 5.0 + (i % 5) as f32 * 1.5;
        let y = 2.0 + (i / 5) as f32 * 2.2;
        let z = -3.0 + (i % 4) as f32 * 1.8;
        let scale = if is_capsule {
            [0.8, 1.6, 0.8]
        } else {
            [0.9, 0.9, 0.9]
        };
        entities.insert(
            uuid(13 + group_offset, i),
            EntityDef {
                label: format!("DynActor_{i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [x, y, z],
                            scale,
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!({
                            "kind": "dynamic",
                            "mass": 1.5,
                            "restitution": 0.35,
                            "friction": 0.45,
                            "velocity": [-0.5, 0.0, 0.2],
                            "gravity_scale": 1.0
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!({
                            "shape": if is_capsule { "capsule" } else { "sphere" },
                            "sensor": false
                        }),
                    ),
                    (PERCEPTION_TARGET.into(), json!({})),
                ]),
            },
        );
    }
}

fn add_scene_rigs_particles_perception_scripts_rules(
    entities: &mut BTreeMap<String, EntityDef>,
    group_offset: u16,
) {
    // Scene-local animated skeletal rigs (6 rigs x 3 joints = 18 joints + TwoBoneIK on rig 0).
    for r in 0..6u32 {
        let rig_id = uuid(20 + group_offset, r * 10);
        let root_j = uuid(20 + group_offset, r * 10 + 1);
        let mid_j = uuid(20 + group_offset, r * 10 + 2);
        let tip_j = uuid(20 + group_offset, r * 10 + 3);
        let ik_target = uuid(20 + group_offset, r * 10 + 4);
        let ik_pole = uuid(20 + group_offset, r * 10 + 5);
        let ik_mod = uuid(20 + group_offset, r * 10 + 6);

        let mut rig_comps = BTreeMap::from([
            (
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: [-6.0 + (r as f32) * 2.5, 0.0, -7.0],
                    ..Default::default()
                }),
            ),
            (
                RIG.into(),
                json!({
                    "autoplay": if r % 2 == 0 { json!("idle") } else { json!(null) },
                    "clips": rig_clips_json()
                }),
            ),
        ]);
        if r % 2 == 0 {
            rig_comps.insert(
                ANIMATION_PARAMETERS.into(),
                json!({ "values": { "moving": true } }),
            );
            rig_comps.insert(
                ANIMATION_MACHINE.into(),
                json!({
                    "initial": "idle",
                    "blend_ticks": 4,
                    "states": {
                        "idle": { "clip": "idle" },
                        "run": { "clip": "run" }
                    },
                    "transitions": [{
                        "from": "idle",
                        "to": "run",
                        "priority": 1,
                        "conditions": [{ "parameter": "moving", "op": "eq", "value": true }]
                    }]
                }),
            );
        } else {
            rig_comps.insert(
                ANIMATION_PARAMETERS.into(),
                json!({ "values": { "speed": 0.65 } }),
            );
            rig_comps.insert(
                ANIMATION_BLEND_GRAPH.into(),
                json!({
                    "root": "locomotion",
                    "autoplay": true,
                    "nodes": {
                        "idle": { "kind": "clip", "clip": "idle" },
                        "run": { "kind": "clip", "clip": "run" },
                        "locomotion": {
                            "kind": "blend_1d",
                            "parameter": "speed",
                            "samples": [
                                { "position": 0.0, "node": "idle" },
                                { "position": 1.0, "node": "run" }
                            ]
                        }
                    }
                }),
            );
        }

        entities.insert(
            rig_id.clone(),
            EntityDef {
                label: format!("Rig_{r}"),
                parent: None,
                components: rig_comps,
            },
        );
        let mid_rest = Transform {
            translation: [0.0, 1.0, 0.0],
            ..Default::default()
        };
        let tip_rest = Transform {
            translation: [0.0, 1.0, 0.0],
            ..Default::default()
        };
        entities.insert(
            root_j.clone(),
            EntityDef {
                label: format!("Rig_{r}_root"),
                parent: Some(rig_id.clone()),
                components: BTreeMap::from([
                    (engine_model::TRANSFORM.into(), json!(Transform::default())),
                    (
                        JOINT.into(),
                        json!({ "rig": rig_id, "name": "root", "rest": Transform::default() }),
                    ),
                ]),
            },
        );
        entities.insert(
            mid_j.clone(),
            EntityDef {
                label: format!("Rig_{r}_mid"),
                parent: Some(root_j.clone()),
                components: BTreeMap::from([
                    (engine_model::TRANSFORM.into(), json!(mid_rest)),
                    (
                        JOINT.into(),
                        json!({ "rig": rig_id, "name": "mid", "rest": mid_rest }),
                    ),
                ]),
            },
        );
        entities.insert(
            tip_j.clone(),
            EntityDef {
                label: format!("Rig_{r}_tip"),
                parent: Some(mid_j.clone()),
                components: BTreeMap::from([
                    (engine_model::TRANSFORM.into(), json!(tip_rest)),
                    (
                        JOINT.into(),
                        json!({ "rig": rig_id, "name": "tip", "rest": tip_rest }),
                    ),
                ]),
            },
        );
        if r == 0 {
            entities.insert(
                ik_target.clone(),
                EntityDef {
                    label: "IKTarget".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [-5.5, 1.4, -6.4],
                            ..Default::default()
                        }),
                    )]),
                },
            );
            entities.insert(
                ik_pole.clone(),
                EntityDef {
                    label: "IKPole".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [-6.0, 1.0, -5.0],
                            ..Default::default()
                        }),
                    )]),
                },
            );
            entities.insert(
                ik_mod,
                EntityDef {
                    label: "IKModifier".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        TWO_BONE_IK.into(),
                        json!({
                            "rig": rig_id,
                            "root_joint": root_j,
                            "middle_joint": mid_j,
                            "tip_joint": tip_j,
                            "target": ik_target,
                            "pole": ik_pole,
                            "weight": 0.8,
                            "enabled": true
                        }),
                    )]),
                },
            );
        }
    }

    // CPU cohort SoA particle emitters + GPU particle emitters.
    for i in 0..4u32 {
        entities.insert(
            uuid(30 + group_offset, i),
            EntityDef {
                label: format!("CpuEmitter_{i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [-3.0 + (i as f32) * 2.0, 1.0, 6.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        PARTICLE_EMITTER.into(),
                        json!({
                            "capacity": 64,
                            "autoplay": true,
                            "lifetime_ticks": [14, 24],
                            "shape": { "kind": "sphere", "inner_radius": 0.1, "outer_radius": 0.6 },
                            "velocity_shape": { "kind": "cone", "axis": [0, 1, 0], "half_angle_radians": 0.45, "speed": [1.0, 2.5] },
                            "timed_bursts": [{ "tick": 0, "count": 6 }, { "tick": 4, "count": 4 }],
                            "burst_period_ticks": 10
                        }),
                    ),
                ]),
            },
        );
        entities.insert(
            uuid(31 + group_offset, i),
            EntityDef {
                label: format!("GpuEmitter_{i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [-3.0 + (i as f32) * 2.0, 0.5, 8.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        GPU_PARTICLE_EMITTER.into(),
                        json!(engine_model::gpu_particles::GpuParticleEmitter {
                            billboard: None,
                            shape: Default::default(),
                            velocity_shape: Default::default(),
                            count: 256,
                            lifetime_ticks: 24,
                            seed: 100 + i + u32::from(group_offset),
                            position_extent: [1.0; 3],
                            velocity_min: [-1.0, 1.0, -1.0],
                            velocity_max: [1.0, 2.5, 1.0],
                            acceleration: [0.0, -1.5, 0.0],
                            size: 0.12,
                            color: [0.9, 0.6, 0.2, 0.8],
                            additive: true,
                            playing: true,
                            texture: None,
                            size_curve: Vec::new(),
                            color_curve: Vec::new(),
                            rotation_curve: Vec::new(),
                            emission: None,
                            soft_distance: 0.0,
                        }),
                    ),
                ]),
            },
        );
    }

    // Beacons for spatial queries + perception targets.
    for i in 0..4u32 {
        entities.insert(
            uuid(40 + group_offset, i),
            EntityDef {
                label: format!("Beacon_{i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [8.0 + (i as f32) * 2.0, 1.0, -4.0 + (i as f32) * 2.5],
                            ..Default::default()
                        }),
                    ),
                    (PERCEPTION_TARGET.into(), json!({})),
                ]),
            },
        );
    }

    // 4 occluded 3D perception sensors scanning dynamic bodies and beacons.
    let sensor_positions = [
        ([-1.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
        ([0.0, 1.2, 4.0], [1.0, 0.0, 0.0]),
        ([4.0, 1.5, -5.0], [0.0, 0.0, 1.0]),
        ([12.0, 1.0, 4.0], [-1.0, 0.0, 0.0]),
    ];
    for (idx, (pos, fwd)) in sensor_positions.into_iter().enumerate() {
        entities.insert(
            uuid(41 + group_offset, idx as u32),
            EntityDef {
                label: format!("Sensor_{idx}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: pos,
                            ..Default::default()
                        }),
                    ),
                    (
                        PERCEPTION.into(),
                        json!({
                            "dimension": "xyz",
                            "range": 25.0,
                            "forward": fwd,
                            "cone_cos": 0.25,
                            "memory_ticks": 8,
                            "occlusion": cfg!(feature = "physics3d")
                        }),
                    ),
                ]),
            },
        );
    }

    // 12 pure SelfOnly scripts with spatial queries (exercises parallel SelfOnly script dispatch
    // and deterministic script spatial hash).
    let self_only_script = r#"
        let nearest_beacon = find_nearest_entity("Beacon_", 45.0);
        set_var("nearest_beacon", nearest_beacon);
        let nearest_body = find_nearest_with_component("engine.rigid_body@1", 45.0);
        set_var("nearest_body", nearest_body);
        let dist = distance_to(nearest_beacon);
        set_var("beacon_dist", dist);
        move_by(0.02, 0.0, -0.01);
    "#;
    for i in 0..12u32 {
        entities.insert(
            uuid(50 + group_offset, i),
            EntityDef {
                label: format!("SpatialProbe_{i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [
                                -5.0 + (i % 4) as f32 * 4.0,
                                1.0,
                                -3.0 + (i / 4) as f32 * 3.0,
                            ],
                            ..Default::default()
                        }),
                    ),
                    (
                        SCRIPT.into(),
                        json!({
                            "enabled": true,
                            "source": self_only_script,
                            "fuel_limit": 4096
                        }),
                    ),
                ]),
            },
        );
    }

    // 2 global-mutating scripts (exercises mixed sequential + parallel script batching).
    let global_script = r#"
        let count = get_global("global_pings");
        if count == null {
            set_global("global_pings", 1);
        } else {
            set_global("global_pings", count + 1);
        }
        let near = find_nearest_entity("Beacon_", 50.0);
        set_var("seen_beacon", near);
    "#;
    for i in 0..2u32 {
        entities.insert(
            uuid(51 + group_offset, i),
            EntityDef {
                label: format!("GlobalCoordinator_{i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [2.0 + (i as f32) * 3.0, 1.0, 2.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        SCRIPT.into(),
                        json!({
                            "enabled": true,
                            "source": global_script,
                            "fuel_limit": 4096
                        }),
                    ),
                ]),
            },
        );
    }

    // 4 scene-local rules entities exercising periodic triggers, cooldowns, signals, and transforms.
    for i in 0..4u32 {
        entities.insert(
            uuid(60 + group_offset, i),
            EntityDef {
                label: format!("RuleNode_{i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [0.0, 0.5, -10.0 - (i as f32)],
                            ..Default::default()
                        }),
                    ),
                    (
                        RULES.into(),
                        json!({
                            "enabled": true,
                            "rules": [
                                {
                                    "id": "heartbeat",
                                    "trigger": { "kind": "every_ticks", "interval": 5 + i },
                                    "actions": [
                                        { "kind": "add_stat", "name": "scene_heartbeats", "delta": 1 },
                                        { "kind": "translate", "delta": [0.05, 0.0, 0.0] },
                                        { "kind": "emit_signal", "name": "scene_wave" }
                                    ]
                                },
                                {
                                    "id": "wave_react",
                                    "trigger": { "kind": "on_signal", "name": "scene_wave" },
                                    "cooldown_ticks": 4,
                                    "conditions": [{ "kind": "cooldown_ready" }],
                                    "actions": [
                                        { "kind": "add_stat", "name": "wave_reactions", "delta": 1 },
                                        { "kind": "toggle_flag", "name": "wave_parity" }
                                    ]
                                }
                            ]
                        }),
                    ),
                ]),
            },
        );
    }
}

fn build_full_stack_bundle() -> WorldBundle {
    let mut hub_entities = BTreeMap::new();

    // World definition entity.
    hub_entities.insert(
        META.into(),
        EntityDef {
            label: "WorldDefinition".into(),
            parent: None,
            components: BTreeMap::from([(
                WORLD.into(),
                json!({
                    "entry_scene": HUB,
                    "scenes": {
                        HUB: { "path": "scenes/hub.scene.json" },
                        ARENA: { "path": "scenes/arena.scene.json" }
                    },
                    "transitions": {
                        TRANSITION_TO_ARENA: {
                            "label": "Enter arena",
                            "from": HUB,
                            "to": ARENA
                        }
                    }
                }),
            )]),
        },
    );

    // Persistent animated skeletal rig + joints (survives WorldSession transition).
    hub_entities.insert(
        PERSISTENT_HERO.into(),
        EntityDef {
            label: "PersistentHeroRig".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [0.0, 0.0, -2.0],
                        ..Default::default()
                    }),
                ),
                (PERSISTENT_ENTITY.into(), json!({})),
                (
                    RIG.into(),
                    json!({
                        "autoplay": "idle",
                        "clips": rig_clips_json()
                    }),
                ),
                (
                    ANIMATION_PARAMETERS.into(),
                    json!({ "values": { "moving": true } }),
                ),
                (
                    ANIMATION_MACHINE.into(),
                    json!({
                        "initial": "idle",
                        "blend_ticks": 4,
                        "states": {
                            "idle": { "clip": "idle" },
                            "run": { "clip": "run" }
                        },
                        "transitions": [{
                            "from": "idle",
                            "to": "run",
                            "priority": 1,
                            "conditions": [{ "parameter": "moving", "op": "eq", "value": true }]
                        }]
                    }),
                ),
            ]),
        },
    );
    let rest_up = Transform {
        translation: [0.0, 1.0, 0.0],
        ..Default::default()
    };
    hub_entities.insert(
        PERSISTENT_HERO_ROOT.into(),
        EntityDef {
            label: "PersistentHeroRoot".into(),
            parent: Some(PERSISTENT_HERO.into()),
            components: BTreeMap::from([
                (engine_model::TRANSFORM.into(), json!(Transform::default())),
                (
                    JOINT.into(),
                    json!({ "rig": PERSISTENT_HERO, "name": "root", "rest": Transform::default() }),
                ),
            ]),
        },
    );
    hub_entities.insert(
        PERSISTENT_HERO_MID.into(),
        EntityDef {
            label: "PersistentHeroMid".into(),
            parent: Some(PERSISTENT_HERO_ROOT.into()),
            components: BTreeMap::from([
                (engine_model::TRANSFORM.into(), json!(rest_up)),
                (
                    JOINT.into(),
                    json!({ "rig": PERSISTENT_HERO, "name": "mid", "rest": rest_up }),
                ),
            ]),
        },
    );
    hub_entities.insert(
        PERSISTENT_HERO_TIP.into(),
        EntityDef {
            label: "PersistentHeroTip".into(),
            parent: Some(PERSISTENT_HERO_MID.into()),
            components: BTreeMap::from([
                (engine_model::TRANSFORM.into(), json!(rest_up)),
                (
                    JOINT.into(),
                    json!({ "rig": PERSISTENT_HERO, "name": "tip", "rest": rest_up }),
                ),
            ]),
        },
    );

    // Persistent CPU particle emitter.
    hub_entities.insert(
        PERSISTENT_PARTICLES.into(),
        EntityDef {
            label: "PersistentParticles".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [1.0, 1.5, -2.0],
                        ..Default::default()
                    }),
                ),
                (PERSISTENT_ENTITY.into(), json!({})),
                (
                    PARTICLE_EMITTER.into(),
                    json!({
                        "capacity": 64,
                        "autoplay": true,
                        "lifetime_ticks": [16, 26],
                        "shape": { "kind": "sphere", "inner_radius": 0.15, "outer_radius": 0.5 },
                        "velocity_shape": { "kind": "cone", "axis": [0, 1, 0], "half_angle_radians": 0.4, "speed": [1.0, 2.0] },
                        "timed_bursts": [{ "tick": 0, "count": 4 }, { "tick": 4, "count": 3 }],
                        "burst_period_ticks": 8
                    }),
                ),
            ]),
        },
    );

    // Persistent rules entity.
    hub_entities.insert(
        PERSISTENT_RULES.into(),
        EntityDef {
            label: "PersistentRules".into(),
            parent: None,
            components: BTreeMap::from([
                (engine_model::TRANSFORM.into(), json!(Transform::default())),
                (PERSISTENT_ENTITY.into(), json!({})),
                (
                    RULES.into(),
                    json!({
                        "enabled": true,
                        "rules": [
                            {
                                "id": "tick_counter",
                                "trigger": { "kind": "every_ticks", "interval": 4 },
                                "actions": [
                                    { "kind": "add_stat", "name": "persistent_beats", "delta": 1 },
                                    { "kind": "emit_signal", "name": "hero_beat" }
                                ]
                            },
                            {
                                "id": "beat_listener",
                                "trigger": { "kind": "on_signal", "name": "hero_beat" },
                                "actions": [
                                    { "kind": "toggle_flag", "name": "hero_parity" },
                                    { "kind": "emit_event", "name": "beat", "value": 1 }
                                ]
                            },
                            {
                                "id": "action_pulse",
                                "trigger": { "kind": "on_action", "action": "pulse" },
                                "actions": [
                                    { "kind": "add_stat", "name": "action_pulses", "delta": 1 }
                                ]
                            }
                        ]
                    }),
                ),
            ]),
        },
    );

    // Persistent spatial-query script entity.
    hub_entities.insert(
        PERSISTENT_SCRIPT.into(),
        EntityDef {
            label: "PersistentScout".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [0.0, 1.0, 0.0],
                        ..Default::default()
                    }),
                ),
                (PERSISTENT_ENTITY.into(), json!({})),
                (
                    SCRIPT.into(),
                    json!({
                        "enabled": true,
                        "source": r#"
                            let b = find_nearest_entity("Beacon_", 45.0);
                            set_var("tracked_beacon", b);
                            let rb = find_nearest_with_component("engine.rigid_body@1", 45.0);
                            set_var("tracked_body", rb);
                        "#,
                        "fuel_limit": 4096
                    }),
                ),
            ]),
        },
    );

    #[cfg(feature = "physics3d")]
    add_physics_3d_entities(&mut hub_entities, 0);
    add_scene_rigs_particles_perception_scripts_rules(&mut hub_entities, 0);

    // Companion destination scene for testing persistent-entity carryover across transitions.
    let mut arena_entities = BTreeMap::new();
    #[cfg(feature = "physics3d")]
    add_physics_3d_entities(&mut arena_entities, 100);
    add_scene_rigs_particles_perception_scripts_rules(&mut arena_entities, 100);

    WorldBundle {
        format: "engine-world".into(),
        version: 1,
        root_scene: HUB.into(),
        scenes: BTreeMap::from([
            (
                HUB.into(),
                Scene {
                    schema_version: 1,
                    id: HUB.into(),
                    label: "Full-Stack Perf Hub".into(),
                    entities: hub_entities,
                },
            ),
            (
                ARENA.into(),
                Scene {
                    schema_version: 1,
                    id: ARENA.into(),
                    label: "Full-Stack Perf Arena".into(),
                    entities: arena_entities,
                },
            ),
        ]),
    }
}

fn deterministic_input(tick: u32) -> InputState {
    let mut input = InputState::default();
    if tick % 10 == 3 {
        input.actions.insert("pulse".into(), 1.0);
    }
    input
}

#[test]
fn full_stack_phase1_to_4_parallel_vs_serial_bit_exact_determinism() {
    let bundle = build_full_stack_bundle();
    const SEED: u64 = 0x5EED_040B;

    let mut serial =
        WorldSession::from_builder(bundle.clone(), SEED, full_stack_builder(false)).unwrap();
    let mut parallel = WorldSession::from_builder(bundle, SEED, full_stack_builder(true)).unwrap();

    // Confirm parallel wave scheduling is genuinely active on the NT session and off on 1T.
    assert!(!serial.active().engine().parallel_systems());
    assert!(parallel.active().engine().parallel_systems());
    let summary = parallel.active().engine().tick_stage_summary();
    assert!(
        summary.parallel_waves >= 4 && summary.parallel_systems >= 12,
        "expected active parallel waves in full-stack session: {summary:?}"
    );

    // Step 64 ticks in HUB, asserting bit-exact parity at periodic checkpoints.
    for tick in 1..=64u32 {
        let input = deterministic_input(tick);
        serial.step(input.clone()).unwrap();
        parallel.step(input).unwrap();

        if tick == 1 || tick % 16 == 0 {
            assert_eq!(
                serial.state_hash().unwrap(),
                parallel.state_hash().unwrap(),
                "WorldSession::state_hash diverged at tick {tick}"
            );
            assert_eq!(
                serial.active().engine().state_hash().unwrap(),
                parallel.active().engine().state_hash().unwrap(),
                "Engine::state_hash diverged at tick {tick}"
            );
            assert_eq!(
                serial.active().engine().checkpoint().unwrap(),
                parallel.active().engine().checkpoint().unwrap(),
                "Engine::checkpoint diverged at tick {tick}"
            );
        }
    }

    // Verify all subsystems genuinely executed meaningful state transitions (no silent no-ops).
    let world = parallel.active().engine().world();
    let script_state = world.resource::<ScriptState>().unwrap();
    assert!(
        script_state.last_errors.is_empty(),
        "unexpected script errors: {:?}",
        script_state.last_errors
    );
    assert!(
        script_state.globals.contains_key("global_pings"),
        "expected global coordinator script to update global_pings"
    );
    assert!(
        script_state
            .entity_vars
            .get(PERSISTENT_SCRIPT)
            .is_some_and(|vars| vars.contains_key("tracked_beacon")),
        "expected persistent script spatial query to record tracked_beacon"
    );

    let rules_state = world.resource::<RulesState>().unwrap();
    assert!(
        rules_state
            .stats
            .get("persistent_beats")
            .copied()
            .unwrap_or(0)
            >= 15,
        "expected persistent rules beats to advance: {:?}",
        rules_state.stats
    );
    assert!(
        rules_state.stats.get("action_pulses").copied().unwrap_or(0) >= 6,
        "expected pulse action rule firings: {:?}",
        rules_state.stats
    );

    let rig_state = world.get::<RigState>(PERSISTENT_HERO).unwrap();
    assert!(rig_state.playing && rig_state.cycles > 0);
    let particle_state = world
        .get::<ParticleState>(PERSISTENT_PARTICLES)
        .unwrap()
        .clone();
    assert_eq!(particle_state.emission_ticks, 64);

    let any_sensor_saw_target = (0..4u32).any(|idx| {
        inspect_perception(world, &uuid(41, idx))
            .unwrap()
            .selected
            .is_some()
    });
    assert!(
        any_sensor_saw_target,
        "expected at least one perception sensor to observe a target"
    );

    #[cfg(feature = "physics3d")]
    {
        // Confirm dynamic convex_hull bodies actually fell under 3D gravity.
        let hull_transform = world.get::<Transform>(&uuid(11, 0)).unwrap();
        assert!(
            hull_transform.translation[1] < 2.5,
            "expected dynamic convex_hull body to fall from y=2.6, got {:?}",
            hull_transform.translation
        );
    }

    // Verify full save_game parity before scene transition.
    assert_eq!(
        serde_json::to_vec(&serial.save_game("hub-64").unwrap()).unwrap(),
        serde_json::to_vec(&parallel.save_game("hub-64").unwrap()).unwrap()
    );

    // The streamed save text and digest equal the ones built from a whole checkpoint.
    let live = parallel.active();
    assert_eq!(
        live.save_game_json("Slot").unwrap(),
        serde_json::to_string(&serde_json::to_value(live.save_game("Slot").unwrap()).unwrap())
            .unwrap()
    );
    assert_eq!(
        live.engine()
            .live_checkpoint()
            .unwrap()
            .canonical_hash()
            .unwrap(),
        engine_core::canonical_hash(&live.engine().checkpoint().unwrap()).unwrap()
    );

    // Transition both sessions to ARENA with persistent entities carried over and step 16 more ticks.
    let serial_epoch = serial.status().epoch;
    let parallel_epoch = parallel.status().epoch;
    serial
        .prepare_transition(TRANSITION_TO_ARENA, serial_epoch)
        .unwrap();
    parallel
        .prepare_transition(TRANSITION_TO_ARENA, parallel_epoch)
        .unwrap();
    serial.activate_pending().unwrap();
    parallel.activate_pending().unwrap();

    assert_eq!(serial.active_scene(), ARENA);
    assert_eq!(parallel.active_scene(), ARENA);
    assert_eq!(
        serial
            .active()
            .engine()
            .world()
            .get::<ParticleState>(PERSISTENT_PARTICLES),
        Some(&particle_state),
        "persistent particle clock must survive WorldSession transition"
    );

    for tick in 65..=80u32 {
        let input = deterministic_input(tick);
        serial.step(input.clone()).unwrap();
        parallel.step(input).unwrap();
    }

    assert_eq!(
        serial.state_hash().unwrap(),
        parallel.state_hash().unwrap(),
        "post-transition WorldSession::state_hash diverged"
    );
    assert_eq!(
        serial.active().engine().state_hash().unwrap(),
        parallel.active().engine().state_hash().unwrap(),
        "post-transition Engine::state_hash diverged"
    );
    assert_eq!(
        serial.active().engine().checkpoint().unwrap(),
        parallel.active().engine().checkpoint().unwrap(),
        "post-transition Engine::checkpoint diverged"
    );
    assert_eq!(
        serde_json::to_vec(&serial.save_game("arena-80").unwrap()).unwrap(),
        serde_json::to_vec(&parallel.save_game("arena-80").unwrap()).unwrap(),
        "post-transition SessionSave diverged"
    );
}
