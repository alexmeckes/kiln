use super::runtime::update_graphs_with_mode;
use super::*;
use crate::{AnimationParameter, AnimationParameters, Joint, Rig};
use crate::{AnimationProperty, JointTrack, Keyframe, RigClip};
use engine_core::{EngineBuilder, Transform};
use std::collections::BTreeMap;

#[test]
fn parallel_multi_blend_graph_evaluation_matches_sequential_bit_exact() {
    let make_clips_and_graph = || {
        let mut clips = BTreeMap::new();
        clips.insert(
            "idle".into(),
            RigClip {
                duration_ticks: 8,
                looped: true,
                tracks: vec![JointTrack {
                    joint: "hips".into(),
                    property: AnimationProperty::Translation,
                    keys: vec![
                        Keyframe {
                            tick: 0,
                            value: vec![0.0, 0.0, 0.0],
                        },
                        Keyframe {
                            tick: 8,
                            value: vec![0.0, 0.2, 0.0],
                        },
                    ],
                }],
                markers: Vec::new(),
            },
        );
        clips.insert(
            "run".into(),
            RigClip {
                duration_ticks: 10,
                looped: true,
                tracks: vec![
                    JointTrack {
                        joint: "hips".into(),
                        property: AnimationProperty::Translation,
                        keys: vec![
                            Keyframe {
                                tick: 0,
                                value: vec![0.0, 0.0, 0.0],
                            },
                            Keyframe {
                                tick: 5,
                                value: vec![2.0, 0.5, -1.0],
                            },
                            Keyframe {
                                tick: 10,
                                value: vec![0.0, 0.0, 0.0],
                            },
                        ],
                    },
                    JointTrack {
                        joint: "spine".into(),
                        property: AnimationProperty::Rotation,
                        keys: vec![
                            Keyframe {
                                tick: 0,
                                value: vec![0.0, 0.0, 0.0, 1.0],
                            },
                            Keyframe {
                                tick: 10,
                                value: vec![
                                    0.0,
                                    std::f32::consts::FRAC_1_SQRT_2,
                                    0.0,
                                    std::f32::consts::FRAC_1_SQRT_2,
                                ],
                            },
                        ],
                    },
                ],
                markers: Vec::new(),
            },
        );

        let mut nodes = BTreeMap::new();
        nodes.insert(
            "idle_leaf".into(),
            BlendNode::Clip {
                clip: "idle".into(),
            },
        );
        nodes.insert("run_leaf".into(), BlendNode::Clip { clip: "run".into() });
        nodes.insert(
            "locomotion".into(),
            BlendNode::Blend1d {
                parameter: "speed".into(),
                samples: vec![
                    BlendSample {
                        position: 0.0,
                        node: "idle_leaf".into(),
                    },
                    BlendSample {
                        position: 1.0,
                        node: "run_leaf".into(),
                    },
                ],
            },
        );
        let graph = AnimationBlendGraph {
            root: "locomotion".into(),
            nodes,
            autoplay: true,
        };
        (clips, graph)
    };

    type PoseBits = ([u32; 3], [u32; 4], [u32; 3]);
    type TickSnapshot = (Vec<AnimationBlendState>, Vec<PoseBits>);
    let run_mode = |parallel: bool| -> Vec<TickSnapshot> {
        let (clips, graph) = make_clips_and_graph();
        let mut entities = BTreeMap::new();
        let mut graph_ids = Vec::new();
        let mut joint_ids = Vec::new();
        for i in 0..12_u32 {
            let id = format!("00000000-0000-4000-8000-00001000{:04x}", i + 1);
            let hips_id = format!("00000000-0000-4000-8000-00001100{:04x}", i + 1);
            let spine_id = format!("00000000-0000-4000-8000-00001200{:04x}", i + 1);
            let rig = Rig {
                autoplay: None,
                clips_asset: None,
                clips: clips.clone().into(),
            };
            let mut g = graph.clone();
            g.autoplay = i != 11;
            let mut params = BTreeMap::new();
            params.insert(
                "speed".into(),
                AnimationParameter::Number(f64::from(i) / 11.0),
            );
            let anim_params = AnimationParameters { values: params };
            entities.insert(
                id.clone(),
                engine_model::EntityDef {
                    label: format!("actor_{i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (crate::RIG.into(), serde_json::to_value(rig).unwrap()),
                        (
                            ANIMATION_BLEND_GRAPH.into(),
                            serde_json::to_value(g).unwrap(),
                        ),
                        (
                            crate::ANIMATION_PARAMETERS.into(),
                            serde_json::to_value(anim_params).unwrap(),
                        ),
                    ]),
                },
            );
            let hips_joint = Joint {
                rig: id.clone(),
                name: "hips".into(),
                rest: Transform::default(),
            };
            entities.insert(
                hips_id.clone(),
                engine_model::EntityDef {
                    label: format!("hips_{i}"),
                    parent: Some(id.clone()),
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (
                            crate::JOINT.into(),
                            serde_json::to_value(hips_joint).unwrap(),
                        ),
                    ]),
                },
            );
            let spine_joint = Joint {
                rig: id.clone(),
                name: "spine".into(),
                rest: Transform::default(),
            };
            entities.insert(
                spine_id.clone(),
                engine_model::EntityDef {
                    label: format!("spine_{i}"),
                    parent: Some(id.clone()),
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (
                            crate::JOINT.into(),
                            serde_json::to_value(spine_joint).unwrap(),
                        ),
                    ]),
                },
            );
            graph_ids.push(id);
            joint_ids.push(hips_id);
            joint_ids.push(spine_id);
        }

        let mut builder = EngineBuilder::new();
        crate::animation_observations::register(&mut builder).unwrap();
        crate::rig::register(&mut builder).unwrap();
        crate::ik::register(&mut builder).unwrap();
        crate::full_body_ik::register(&mut builder).unwrap();
        crate::animation_machine::register(&mut builder).unwrap();
        crate::animation_blend::register(&mut builder).unwrap();
        crate::animation_controller::register(&mut builder).unwrap();
        crate::root_motion::register(&mut builder).unwrap();
        builder
            .add_startup_system(
                engine_core::SystemDescriptor::new("anim.init"),
                |world, ctx| {
                    crate::rig::initialize(world, ctx)?;
                    crate::animation_blend::initialize(world)?;
                    crate::animation_controller::initialize(world)
                },
            )
            .unwrap();
        builder
            .add_system(
                engine_core::SystemDescriptor::new("features.animation_blend"),
                crate::animation_blend::update,
            )
            .unwrap();
        let engine = builder
            .build(
                engine_model::Scene {
                    schema_version: 1,
                    id: "11000000-0000-4000-8000-000000000002".into(),
                    label: "parallel blend parity".into(),
                    entities,
                },
                1,
            )
            .unwrap();

        let mut snapshots = Vec::new();
        let _ = engine
            .edited_candidate(|world| {
                initialize(world)?;

                for _ in 0..15 {
                    update_graphs_with_mode(world, parallel)?;
                    let states: Vec<AnimationBlendState> = graph_ids
                        .iter()
                        .map(|id| world.get::<AnimationBlendState>(id).unwrap().clone())
                        .collect();
                    let transforms = joint_ids
                        .iter()
                        .map(|jid| {
                            let t = world.get::<Transform>(jid).unwrap();
                            (
                                t.translation.map(f32::to_bits),
                                t.rotation.map(f32::to_bits),
                                t.scale.map(f32::to_bits),
                            )
                        })
                        .collect();
                    snapshots.push((states, transforms));
                }
                Ok(())
            })
            .unwrap();
        snapshots
    };

    let seq = run_mode(false);
    let par = run_mode(true);
    assert_eq!(seq.len(), par.len());
    for (tick, (s, p)) in seq.iter().zip(par.iter()).enumerate() {
        assert_eq!(s, p, "blend graph parallel parity mismatch on tick {tick}");
    }
}

#[test]
fn wave43_indexed_blend_parity_1d_2d_override_additive_and_scratch_reuse() {
    use glam::Quat;

    // Build a 4-joint rig with non-identity rest poses and 5 clips exercising
    // translation, antipodal quaternion rotation, and non-uniform scale.
    let rest_hips = Transform {
        translation: [0.0, 1.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 1.0, 1.0],
    };
    let rest_spine = Transform {
        translation: [0.0, 0.5, 0.0],
        rotation: Quat::from_rotation_y(0.25).to_array(),
        scale: [1.0, 1.1, 1.0],
    };
    let rest_left_arm = Transform {
        translation: [-0.4, 0.4, 0.0],
        rotation: Quat::from_rotation_z(0.2).to_array(),
        scale: [1.0, 1.0, 1.0],
    };
    let rest_right_arm = Transform {
        translation: [0.4, 0.4, 0.0],
        rotation: Quat::from_rotation_z(-0.2).to_array(),
        scale: [1.0, 1.0, 1.0],
    };

    let joints: crate::rig::RigJoints = BTreeMap::from([
        ("hips".into(), ("j-hips".into(), rest_hips.clone())),
        ("left_arm".into(), ("j-la".into(), rest_left_arm.clone())),
        ("right_arm".into(), ("j-ra".into(), rest_right_arm.clone())),
        ("spine".into(), ("j-spine".into(), rest_spine.clone())),
    ]);

    let make_clip = |hips_t: [f32; 3], spine_q: Quat, la_t: [f32; 3], ra_s: [f32; 3]| -> RigClip {
        RigClip {
            duration_ticks: 10,
            looped: true,
            markers: Vec::new(),
            tracks: vec![
                JointTrack {
                    joint: "hips".into(),
                    property: AnimationProperty::Translation,
                    keys: vec![
                        Keyframe {
                            tick: 0,
                            value: rest_hips.translation.to_vec(),
                        },
                        Keyframe {
                            tick: 10,
                            value: hips_t.to_vec(),
                        },
                    ],
                },
                JointTrack {
                    joint: "spine".into(),
                    property: AnimationProperty::Rotation,
                    keys: vec![
                        Keyframe {
                            tick: 0,
                            value: rest_spine.rotation.to_vec(),
                        },
                        Keyframe {
                            tick: 10,
                            value: spine_q.normalize().to_array().to_vec(),
                        },
                    ],
                },
                JointTrack {
                    joint: "left_arm".into(),
                    property: AnimationProperty::Translation,
                    keys: vec![
                        Keyframe {
                            tick: 0,
                            value: rest_left_arm.translation.to_vec(),
                        },
                        Keyframe {
                            tick: 10,
                            value: la_t.to_vec(),
                        },
                    ],
                },
                JointTrack {
                    joint: "right_arm".into(),
                    property: AnimationProperty::Scale,
                    keys: vec![
                        Keyframe {
                            tick: 0,
                            value: rest_right_arm.scale.to_vec(),
                        },
                        Keyframe {
                            tick: 10,
                            value: ra_s.to_vec(),
                        },
                    ],
                },
            ],
        }
    };

    let rig = Rig {
        autoplay: None,
        clips_asset: None,
        clips: BTreeMap::from([
            (
                "idle".into(),
                make_clip(
                    [0.0, 1.05, 0.0],
                    Quat::from_rotation_y(0.35),
                    [-0.4, 0.45, 0.0],
                    [1.0, 1.0, 1.0],
                ),
            ),
            (
                "walk".into(),
                make_clip(
                    [0.0, 1.15, 0.8],
                    -Quat::from_rotation_y(0.95), // antipodal hemisphere
                    [-0.45, 0.5, 0.25],
                    [1.05, 1.0, 1.0],
                ),
            ),
            (
                "run".into(),
                make_clip(
                    [0.0, 1.25, 2.2],
                    Quat::from_rotation_x(0.3) * Quat::from_rotation_y(1.1),
                    [-0.5, 0.6, 0.5],
                    [1.15, 1.05, 0.95],
                ),
            ),
            (
                "strafe".into(),
                make_clip(
                    [1.4, 1.1, 0.4],
                    Quat::from_rotation_z(0.5),
                    [-0.3, 0.4, -0.3],
                    [0.95, 1.1, 1.0],
                ),
            ),
            (
                "aim".into(),
                make_clip(
                    [0.0, 1.0, 0.0],
                    Quat::from_rotation_x(-0.4) * Quat::from_rotation_y(0.6),
                    [-0.2, 0.8, 0.6],
                    [1.2, 1.2, 1.2],
                ),
            ),
        ])
        .into(),
    };

    let graph = AnimationBlendGraph {
        root: "additive_root".into(),
        autoplay: true,
        nodes: BTreeMap::from([
            (
                "c_idle".into(),
                BlendNode::Clip {
                    clip: "idle".into(),
                },
            ),
            (
                "c_walk".into(),
                BlendNode::Clip {
                    clip: "walk".into(),
                },
            ),
            ("c_run".into(), BlendNode::Clip { clip: "run".into() }),
            (
                "c_strafe".into(),
                BlendNode::Clip {
                    clip: "strafe".into(),
                },
            ),
            ("c_aim".into(), BlendNode::Clip { clip: "aim".into() }),
            (
                "b1d".into(),
                BlendNode::Blend1d {
                    parameter: "speed".into(),
                    samples: vec![
                        BlendSample {
                            position: 0.0,
                            node: "c_idle".into(),
                        },
                        BlendSample {
                            position: 1.0,
                            node: "c_walk".into(),
                        },
                        BlendSample {
                            position: 2.0,
                            node: "c_run".into(),
                        },
                    ],
                },
            ),
            (
                "b2d".into(),
                BlendNode::Blend2d {
                    parameters: ["vx".into(), "vy".into()],
                    samples: vec![
                        BlendSample2d {
                            position: [0.0, 0.0],
                            node: "c_idle".into(),
                        },
                        BlendSample2d {
                            position: [1.0, 0.0],
                            node: "c_strafe".into(),
                        },
                        BlendSample2d {
                            position: [0.0, 1.0],
                            node: "c_run".into(),
                        },
                        BlendSample2d {
                            position: [1.0, 1.0],
                            node: "b1d".into(),
                        },
                    ],
                    triangles: vec![[0, 1, 2], [1, 3, 2]],
                },
            ),
            (
                "override_layer".into(),
                BlendNode::Layer {
                    base: "b2d".into(),
                    overlay: "c_aim".into(),
                    mask: vec!["spine".into(), "right_arm".into()],
                    weight: BlendWeight::Parameter {
                        parameter: "aim_override".into(),
                    },
                    mode: BlendLayerMode::Override,
                },
            ),
            (
                "additive_root".into(),
                BlendNode::Layer {
                    base: "override_layer".into(),
                    overlay: "c_aim".into(),
                    mask: vec!["spine".into(), "left_arm".into()],
                    weight: BlendWeight::Parameter {
                        parameter: "aim_add".into(),
                    },
                    mode: BlendLayerMode::Additive,
                },
            ),
        ]),
    };
    validate_blend_graph(&graph).unwrap();

    // Direct reference BTreeMap evaluator matching the exact specification.
    let reference_eval = |state: &AnimationBlendState| -> BTreeMap<String, Transform> {
        let sample = |node_id: &str, clip: &str| {
            crate::rig::sample_clip_poses_from_joints(
                &joints,
                &rig.clips[clip],
                state.clips[node_id].position_ticks,
            )
            .unwrap()
        };
        let interp_map = |a: &BTreeMap<String, Transform>,
                          b: &BTreeMap<String, Transform>,
                          amount: f32|
         -> BTreeMap<String, Transform> {
            a.iter()
                .map(|(n, p)| (n.clone(), crate::rig::blend_pose(p, &b[n], amount)))
                .collect()
        };
        let p_idle = sample("c_idle", "idle");
        let p_walk = sample("c_walk", "walk");
        let p_run = sample("c_run", "run");
        let p_strafe = sample("c_strafe", "strafe");
        let p_aim = sample("c_aim", "aim");

        let speed = state.sampled_parameters["speed"];
        let p_b1d = if speed <= 0.0 {
            p_idle.clone()
        } else if speed >= 2.0 {
            p_run.clone()
        } else if speed < 1.0 {
            interp_map(&p_idle, &p_walk, speed as f32)
        } else {
            interp_map(&p_walk, &p_run, (speed - 1.0) as f32)
        };

        let BlendNode::Blend2d {
            samples, triangles, ..
        } = &graph.nodes["b2d"]
        else {
            unreachable!()
        };
        let sel = space::select(
            samples,
            triangles,
            [
                state.sampled_parameters["vx"],
                state.sampled_parameters["vy"],
            ],
        );
        let sample_maps = [&p_idle, &p_strafe, &p_run, &p_b1d];
        let contributors = sel.as_slice();
        let (first, mut total) = contributors[0];
        let mut p_b2d = sample_maps[first].clone();
        for &(idx, w) in &contributors[1..] {
            let next = total + w;
            p_b2d = interp_map(&p_b2d, sample_maps[idx], w / next);
            total = next;
        }

        let ov_w = state.sampled_parameters["aim_override"].clamp(0., 1.) as f32;
        let mut p_ov = p_b2d;
        for name in ["spine", "right_arm"] {
            let cur = p_ov.get_mut(name).unwrap();
            *cur = crate::rig::blend_pose(cur, &p_aim[name], ov_w);
        }

        let add_w = state.sampled_parameters["aim_add"].clamp(0., 1.) as f32;
        let mut p_add = p_ov;
        for name in ["spine", "left_arm"] {
            let cur = p_add.get_mut(name).unwrap();
            *cur = eval::additive_pose(cur, &p_aim[name], &joints[name].1, add_w);
        }
        p_add
    };

    type JointPoseBits = (String, [u32; 3], [u32; 4], [u32; 3]);
    let pose_bits = |map: &BTreeMap<String, Transform>| -> Vec<JointPoseBits> {
        map.iter()
            .map(|(k, t)| {
                (
                    k.clone(),
                    t.translation.map(f32::to_bits),
                    t.rotation.map(f32::to_bits),
                    t.scale.map(f32::to_bits),
                )
            })
            .collect()
    };

    let cases = [
        // (speed, vx, vy, aim_override, aim_add, tick)
        (0.0, 0.0, 0.0, 0.0, 0.0, 3_u32),
        (0.37, 0.25, 0.45, 0.5, 0.65, 5_u32),
        (1.62, 0.8, 0.7, 1.0, 1.0, 7_u32),
        (2.0, 1.5, 0.5, 0.25, 0.0, 9_u32), // outside-domain clamped 2D blend
    ];

    let mut scratch = eval::BlendEvalScratch::default();
    let mut warmed_cap = 0usize;
    for rep in 0..4 {
        for (case_idx, &(speed, vx, vy, aim_override, aim_add, tick)) in cases.iter().enumerate() {
            let state = AnimationBlendState {
                playing: true,
                clips: BTreeMap::from([
                    (
                        "c_idle".into(),
                        BlendClipState {
                            clip: "idle".into(),
                            position_ticks: tick,
                            cycles: 0,
                        },
                    ),
                    (
                        "c_walk".into(),
                        BlendClipState {
                            clip: "walk".into(),
                            position_ticks: tick,
                            cycles: 0,
                        },
                    ),
                    (
                        "c_run".into(),
                        BlendClipState {
                            clip: "run".into(),
                            position_ticks: tick,
                            cycles: 0,
                        },
                    ),
                    (
                        "c_strafe".into(),
                        BlendClipState {
                            clip: "strafe".into(),
                            position_ticks: tick,
                            cycles: 0,
                        },
                    ),
                    (
                        "c_aim".into(),
                        BlendClipState {
                            clip: "aim".into(),
                            position_ticks: tick,
                            cycles: 0,
                        },
                    ),
                ]),
                sampled_parameters: BTreeMap::from([
                    ("speed".into(), speed),
                    ("vx".into(), vx),
                    ("vy".into(), vy),
                    ("aim_override".into(), aim_override),
                    ("aim_add".into(), aim_add),
                ]),
                weights: BTreeMap::new(),
                sampled_tick: tick as u64,
            };

            let evaluated =
                eval::evaluate_with_scratch(&graph, &rig, &joints, &state, &mut scratch).unwrap();
            let expected = reference_eval(&state);
            assert_eq!(
                pose_bits(&evaluated.poses),
                pose_bits(&expected),
                "bit-exact mismatch for rep={rep} case={case_idx}"
            );
            if rep == 0 && case_idx == 0 {
                warmed_cap = scratch.pose_arena_capacity();
                assert!(warmed_cap >= graph.nodes.len() * joints.len());
            } else {
                assert_eq!(
                    scratch.pose_arena_capacity(),
                    warmed_cap,
                    "pose_arena must not reallocate across repeated evaluations"
                );
            }
        }
    }

    // Direct unit check on slice helpers: interpolate_into, interpolate_in_place, additive_into.
    let a = vec![rest_hips.clone(), rest_spine.clone()];
    let b = vec![rest_left_arm.clone(), rest_right_arm.clone()];
    let mut out = vec![Transform::default(); 2];
    eval::interpolate_into(&mut out, &a, &b, 0.35);
    let mut in_place = a.clone();
    eval::interpolate_in_place(&mut in_place, &b, 0.35);
    assert_eq!(out, in_place);
    let mut add_slice = a.clone();
    eval::additive_into(&mut add_slice, &b, &a, &[1], 0.5);
    assert_eq!(add_slice[0], a[0]);
    assert_eq!(add_slice[1], eval::additive_pose(&a[1], &b[1], &a[1], 0.5));
}

#[test]
fn animation_blend_update_parallel_1t_matches_nt_bit_exact_across_64_ticks() {
    use glam::Quat;

    let make_clips_and_graph = || {
        let clips = BTreeMap::from([
            (
                "idle".into(),
                RigClip {
                    duration_ticks: 10,
                    looped: true,
                    markers: Vec::new(),
                    tracks: vec![
                        JointTrack {
                            joint: "hips".into(),
                            property: AnimationProperty::Translation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: vec![0.0, 1.0, 0.0],
                                },
                                Keyframe {
                                    tick: 10,
                                    value: vec![0.0, 1.1, 0.2],
                                },
                            ],
                        },
                        JointTrack {
                            joint: "spine".into(),
                            property: AnimationProperty::Rotation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: Quat::IDENTITY.to_array().to_vec(),
                                },
                                Keyframe {
                                    tick: 10,
                                    value: Quat::from_rotation_y(0.2).to_array().to_vec(),
                                },
                            ],
                        },
                    ],
                },
            ),
            (
                "run".into(),
                RigClip {
                    duration_ticks: 12,
                    looped: true,
                    markers: Vec::new(),
                    tracks: vec![
                        JointTrack {
                            joint: "hips".into(),
                            property: AnimationProperty::Translation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: vec![0.0, 1.0, 0.0],
                                },
                                Keyframe {
                                    tick: 6,
                                    value: vec![0.4, 1.25, 1.5],
                                },
                                Keyframe {
                                    tick: 12,
                                    value: vec![0.0, 1.0, 3.0],
                                },
                            ],
                        },
                        JointTrack {
                            joint: "spine".into(),
                            property: AnimationProperty::Rotation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: Quat::IDENTITY.to_array().to_vec(),
                                },
                                Keyframe {
                                    tick: 12,
                                    value: (-Quat::from_rotation_y(0.95))
                                        .normalize()
                                        .to_array()
                                        .to_vec(),
                                },
                            ],
                        },
                    ],
                },
            ),
            (
                "aim".into(),
                RigClip {
                    duration_ticks: 8,
                    looped: true,
                    markers: Vec::new(),
                    tracks: vec![JointTrack {
                        joint: "spine".into(),
                        property: AnimationProperty::Rotation,
                        keys: vec![
                            Keyframe {
                                tick: 0,
                                value: Quat::from_rotation_x(0.15).to_array().to_vec(),
                            },
                            Keyframe {
                                tick: 8,
                                value: Quat::from_rotation_x(-0.25).to_array().to_vec(),
                            },
                        ],
                    }],
                },
            ),
        ]);
        let graph = AnimationBlendGraph {
            root: "additive".into(),
            autoplay: true,
            nodes: BTreeMap::from([
                (
                    "c_idle".into(),
                    BlendNode::Clip {
                        clip: "idle".into(),
                    },
                ),
                ("c_run".into(), BlendNode::Clip { clip: "run".into() }),
                ("c_aim".into(), BlendNode::Clip { clip: "aim".into() }),
                (
                    "loco".into(),
                    BlendNode::Blend1d {
                        parameter: "speed".into(),
                        samples: vec![
                            BlendSample {
                                position: 0.0,
                                node: "c_idle".into(),
                            },
                            BlendSample {
                                position: 1.0,
                                node: "c_run".into(),
                            },
                        ],
                    },
                ),
                (
                    "additive".into(),
                    BlendNode::Layer {
                        base: "loco".into(),
                        overlay: "c_aim".into(),
                        mask: vec!["spine".into()],
                        weight: BlendWeight::Parameter {
                            parameter: "aim_w".into(),
                        },
                        mode: BlendLayerMode::Additive,
                    },
                ),
            ]),
        };
        (clips, graph)
    };

    type PoseBits = ([u32; 3], [u32; 4], [u32; 3]);
    type HashPoseSnapshot = (String, Vec<PoseBits>);
    let run_mode = |parallel: bool| -> Vec<HashPoseSnapshot> {
        let (clips, graph) = make_clips_and_graph();
        let mut entities = BTreeMap::new();
        let mut actor_ids = Vec::new();
        let mut joint_ids = Vec::new();
        for i in 0..16u32 {
            let id = format!("00000000-0000-4000-8000-0000e000{:04x}", i + 1);
            let hips_id = format!("00000000-0000-4000-8000-0000e100{:04x}", i + 1);
            let spine_id = format!("00000000-0000-4000-8000-0000e200{:04x}", i + 1);
            let mut g = graph.clone();
            g.autoplay = i != 15;
            let params = AnimationParameters {
                values: BTreeMap::from([
                    (
                        "speed".into(),
                        AnimationParameter::Number(f64::from(i) / 15.0),
                    ),
                    (
                        "aim_w".into(),
                        AnimationParameter::Number(f64::from(i % 5) * 0.25),
                    ),
                ]),
            };
            let mut comps = BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    serde_json::to_value(Transform::default()).unwrap(),
                ),
                (
                    crate::RIG.into(),
                    serde_json::to_value(Rig {
                        autoplay: None,
                        clips: clips.clone().into(),
                        clips_asset: None,
                    })
                    .unwrap(),
                ),
                (
                    ANIMATION_BLEND_GRAPH.into(),
                    serde_json::to_value(g).unwrap(),
                ),
                (
                    crate::ANIMATION_PARAMETERS.into(),
                    serde_json::to_value(params).unwrap(),
                ),
            ]);
            if i % 2 == 0 {
                comps.insert(
                    crate::ROOT_MOTION.into(),
                    serde_json::to_value(crate::RootMotion {
                        source_joint: hips_id.clone(),
                        axes: [true, false, true],
                        yaw: false,
                        rotation: false,
                    })
                    .unwrap(),
                );
            }
            entities.insert(
                id.clone(),
                engine_model::EntityDef {
                    label: format!("blend_actor_{i}"),
                    parent: None,
                    components: comps,
                },
            );
            for (jid, parent, name) in [(&hips_id, &id, "hips"), (&spine_id, &hips_id, "spine")] {
                entities.insert(
                    jid.clone(),
                    engine_model::EntityDef {
                        label: format!("{name}_{i}"),
                        parent: Some(parent.clone()),
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(Transform::default()).unwrap(),
                            ),
                            (
                                crate::JOINT.into(),
                                serde_json::to_value(Joint {
                                    rig: id.clone(),
                                    name: name.into(),
                                    rest: Transform::default(),
                                })
                                .unwrap(),
                            ),
                        ]),
                    },
                );
                joint_ids.push(jid.clone());
            }
            actor_ids.push(id);
        }

        let mut builder = EngineBuilder::new();
        crate::animation_observations::register(&mut builder).unwrap();
        crate::rig::register(&mut builder).unwrap();
        crate::animation_lod::register(&mut builder).unwrap();
        crate::ik::register(&mut builder).unwrap();
        crate::full_body_ik::register(&mut builder).unwrap();
        crate::foot_plant::register(&mut builder).unwrap();
        crate::pose_constraints::register(&mut builder).unwrap();
        crate::animation_machine::register(&mut builder).unwrap();
        crate::animation_blend::register(&mut builder).unwrap();
        crate::animation_controller::register(&mut builder).unwrap();
        crate::root_motion::register(&mut builder).unwrap();

        let runner: engine_core::system_access::ParallelWriteSystemFn = if parallel {
            |w, c, o| super::update_parallel_with_mode(w, c, o, true)
        } else {
            |w, c, o| super::update_parallel_with_mode(w, c, o, false)
        };
        builder
            .add_parallel_write_system(
                engine_core::SystemDescriptor::new("features.animation_blend")
                    .writes(crate::ANIMATION_OBSERVATIONS)
                    .reads(engine_core::system_access::ENTITIES)
                    .reads(ANIMATION_BLEND_GRAPH)
                    .reads(crate::ANIMATION_CONTROLLER)
                    .reads(crate::ANIMATION_PARAMETERS)
                    .reads(crate::ANIMATION_MACHINE)
                    .reads(crate::ANIMATION_MACHINE_STATE)
                    .reads(crate::RIG)
                    .reads(crate::RIG_STATE)
                    .reads(crate::ANIMATION_LOD_STATE)
                    .reads(crate::JOINT)
                    .reads(crate::ROOT_MOTION)
                    .reads(crate::TWO_BONE_IK)
                    .reads(crate::FULL_BODY_IK)
                    .reads(crate::FOOT_PLANT)
                    .reads(crate::FOOT_PLANT_SURFACE)
                    .reads(crate::JOINT_CONSTRAINT)
                    .writes(crate::TWO_BONE_IK_STATE)
                    .writes(crate::FULL_BODY_IK_STATE)
                    .writes(crate::FOOT_PLANT_STATE)
                    .writes(crate::JOINT_CONSTRAINT_STATE)
                    .writes(ANIMATION_BLEND_STATE)
                    .writes(crate::ANIMATION_CONTROLLER_STATE)
                    .writes(crate::ROOT_MOTION_STATE)
                    .writes("engine.transform3d@1"),
                runner,
            )
            .unwrap();

        let mut engine = builder
            .build(
                engine_model::Scene {
                    schema_version: 1,
                    id: "11000000-0000-4000-8000-00000000e064".into(),
                    label: "blend update_parallel 1T==NT".into(),
                    entities,
                },
                101,
            )
            .unwrap();

        let mut snaps = Vec::with_capacity(64);
        for tick in 0..64u32 {
            if tick % 16 == 8 {
                engine = engine
                    .edited_candidate(|world| {
                        for (idx, aid) in actor_ids.iter().enumerate() {
                            let p = world.get_mut::<AnimationParameters>(aid).unwrap();
                            p.values.insert(
                                "speed".into(),
                                AnimationParameter::Number(
                                    ((tick as usize + idx) % 10) as f64 / 9.0,
                                ),
                            );
                        }
                        Ok(())
                    })
                    .unwrap();
            }
            engine.step(Default::default()).unwrap();
            let hash = engine.state_hash().unwrap();
            let poses = joint_ids
                .iter()
                .map(|jid| {
                    let t = engine.world().get::<Transform>(jid).unwrap();
                    (
                        t.translation.map(f32::to_bits),
                        t.rotation.map(f32::to_bits),
                        t.scale.map(f32::to_bits),
                    )
                })
                .collect();
            snaps.push((hash, poses));
        }
        snaps
    };

    let seq = run_mode(false);
    let par = run_mode(true);
    assert_eq!(seq.len(), 64);
    for (tick, (s, p)) in seq.iter().zip(par.iter()).enumerate() {
        assert_eq!(
            s, p,
            "animation_blend::update_parallel 1T vs NT mismatch on tick {tick}"
        );
    }
}

#[test]
fn animation_controller_update_parallel_1t_matches_nt_and_serial_bit_exact_across_64_ticks() {
    use crate::{
        AnimationComparison, AnimationCondition, AnimationController, AnimationControllerNode,
        AnimationControllerTransition, AnimationEventPolicy, AnimationFadeMode,
        AnimationTransitionSync,
    };
    use glam::Quat;

    let make_controller_assets = || {
        let clips = BTreeMap::from([
            (
                "idle".into(),
                RigClip {
                    duration_ticks: 10,
                    looped: true,
                    markers: vec![crate::AnimationMarker {
                        name: "breathe".into(),
                        tick: 5,
                    }],
                    tracks: vec![
                        JointTrack {
                            joint: "hips".into(),
                            property: AnimationProperty::Translation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: vec![0.0, 1.0, 0.0],
                                },
                                Keyframe {
                                    tick: 10,
                                    value: vec![0.0, 1.05, 0.0],
                                },
                            ],
                        },
                        JointTrack {
                            joint: "spine".into(),
                            property: AnimationProperty::Rotation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: Quat::IDENTITY.to_array().to_vec(),
                                },
                                Keyframe {
                                    tick: 10,
                                    value: Quat::from_rotation_y(0.15).to_array().to_vec(),
                                },
                            ],
                        },
                    ],
                },
            ),
            (
                "run".into(),
                RigClip {
                    duration_ticks: 12,
                    looped: true,
                    markers: vec![crate::AnimationMarker {
                        name: "footstep".into(),
                        tick: 6,
                    }],
                    tracks: vec![
                        JointTrack {
                            joint: "hips".into(),
                            property: AnimationProperty::Translation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: vec![0.0, 1.0, 0.0],
                                },
                                Keyframe {
                                    tick: 12,
                                    value: vec![0.0, 1.15, 2.4],
                                },
                            ],
                        },
                        JointTrack {
                            joint: "spine".into(),
                            property: AnimationProperty::Rotation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: Quat::IDENTITY.to_array().to_vec(),
                                },
                                Keyframe {
                                    tick: 12,
                                    value: (-Quat::from_rotation_y(0.8))
                                        .normalize()
                                        .to_array()
                                        .to_vec(),
                                },
                            ],
                        },
                    ],
                },
            ),
        ]);

        let idle_graph = AnimationBlendGraph {
            root: "leaf".into(),
            autoplay: true,
            nodes: BTreeMap::from([(
                "leaf".into(),
                BlendNode::Clip {
                    clip: "idle".into(),
                },
            )]),
        };
        let run_graph = AnimationBlendGraph {
            root: "leaf".into(),
            autoplay: true,
            nodes: BTreeMap::from([("leaf".into(), BlendNode::Clip { clip: "run".into() })]),
        };

        let controller = AnimationController {
            initial: "idle".into(),
            autoplay: true,
            graphs: BTreeMap::from([("g_idle".into(), idle_graph), ("g_run".into(), run_graph)]),
            states: BTreeMap::from([
                (
                    "idle".into(),
                    AnimationControllerNode {
                        graph: "g_idle".into(),
                        sync_groups: Vec::new(),
                        events: AnimationEventPolicy::Leaf {
                            leaf: "leaf".into(),
                        },
                    },
                ),
                (
                    "run".into(),
                    AnimationControllerNode {
                        graph: "g_run".into(),
                        sync_groups: Vec::new(),
                        events: AnimationEventPolicy::Leaf {
                            leaf: "leaf".into(),
                        },
                    },
                ),
            ]),
            transitions: vec![
                AnimationControllerTransition {
                    from: "idle".into(),
                    to: "run".into(),
                    priority: 10,
                    conditions: vec![AnimationCondition {
                        parameter: "moving".into(),
                        op: AnimationComparison::Eq,
                        value: AnimationParameter::Bool(true),
                    }],
                    blend_ticks: 6,
                    interruptible: true,
                    sync: AnimationTransitionSync::Restart,
                    fade_mode: AnimationFadeMode::Live,
                },
                AnimationControllerTransition {
                    from: "run".into(),
                    to: "idle".into(),
                    priority: 10,
                    conditions: vec![AnimationCondition {
                        parameter: "moving".into(),
                        op: AnimationComparison::Eq,
                        value: AnimationParameter::Bool(false),
                    }],
                    blend_ticks: 5,
                    interruptible: true,
                    sync: AnimationTransitionSync::Restart,
                    fade_mode: AnimationFadeMode::Frozen,
                },
            ],
        };
        (clips, controller)
    };

    #[derive(Clone, Copy)]
    enum Mode {
        SerialWorld,
        Parallel1T,
        ParallelNT,
    }

    type PoseBits = ([u32; 3], [u32; 4], [u32; 3]);
    type HashPoseSnapshot = (String, Vec<PoseBits>);
    let run_mode = |mode: Mode| -> Vec<HashPoseSnapshot> {
        let (clips, controller) = make_controller_assets();
        let mut entities = BTreeMap::new();
        let mut actor_ids = Vec::new();
        let mut joint_ids = Vec::new();
        for i in 0..16u32 {
            let id = format!("00000000-0000-4000-8000-0000f000{:04x}", i + 1);
            let hips_id = format!("00000000-0000-4000-8000-0000f100{:04x}", i + 1);
            let spine_id = format!("00000000-0000-4000-8000-0000f200{:04x}", i + 1);
            let mut ctrl = controller.clone();
            ctrl.autoplay = i != 15;
            let params = AnimationParameters {
                values: BTreeMap::from([("moving".into(), AnimationParameter::Bool(i % 2 == 0))]),
            };
            let mut comps = BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    serde_json::to_value(Transform::default()).unwrap(),
                ),
                (
                    crate::RIG.into(),
                    serde_json::to_value(Rig {
                        autoplay: None,
                        clips: clips.clone().into(),
                        clips_asset: None,
                    })
                    .unwrap(),
                ),
                (
                    crate::ANIMATION_CONTROLLER.into(),
                    serde_json::to_value(ctrl).unwrap(),
                ),
                (
                    crate::ANIMATION_PARAMETERS.into(),
                    serde_json::to_value(params).unwrap(),
                ),
            ]);
            if i % 3 == 0 {
                comps.insert(
                    crate::ROOT_MOTION.into(),
                    serde_json::to_value(crate::RootMotion {
                        source_joint: hips_id.clone(),
                        axes: [true, false, true],
                        yaw: false,
                        rotation: false,
                    })
                    .unwrap(),
                );
            }
            entities.insert(
                id.clone(),
                engine_model::EntityDef {
                    label: format!("ctrl_actor_{i}"),
                    parent: None,
                    components: comps,
                },
            );
            for (jid, parent, name) in [(&hips_id, &id, "hips"), (&spine_id, &hips_id, "spine")] {
                entities.insert(
                    jid.clone(),
                    engine_model::EntityDef {
                        label: format!("{name}_{i}"),
                        parent: Some(parent.clone()),
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(Transform::default()).unwrap(),
                            ),
                            (
                                crate::JOINT.into(),
                                serde_json::to_value(Joint {
                                    rig: id.clone(),
                                    name: name.into(),
                                    rest: Transform::default(),
                                })
                                .unwrap(),
                            ),
                        ]),
                    },
                );
                joint_ids.push(jid.clone());
            }
            actor_ids.push(id);
        }

        let mut builder = EngineBuilder::new();
        crate::animation_observations::register(&mut builder).unwrap();
        crate::rig::register(&mut builder).unwrap();
        crate::animation_lod::register(&mut builder).unwrap();
        crate::ik::register(&mut builder).unwrap();
        crate::full_body_ik::register(&mut builder).unwrap();
        crate::foot_plant::register(&mut builder).unwrap();
        crate::pose_constraints::register(&mut builder).unwrap();
        crate::animation_machine::register(&mut builder).unwrap();
        crate::animation_blend::register(&mut builder).unwrap();
        crate::animation_controller::register(&mut builder).unwrap();
        crate::root_motion::register(&mut builder).unwrap();

        match mode {
            Mode::SerialWorld => {
                builder
                    .add_system(
                        engine_core::SystemDescriptor::new("features.animation_blend"),
                        crate::animation_controller::update,
                    )
                    .unwrap();
            }
            Mode::Parallel1T | Mode::ParallelNT => {
                let runner: engine_core::system_access::ParallelWriteSystemFn = match mode {
                    Mode::ParallelNT => |w, c, o| {
                        crate::animation_controller::update_parallel_with_mode(w, c, o, true)
                    },
                    _ => |w, c, o| {
                        crate::animation_controller::update_parallel_with_mode(w, c, o, false)
                    },
                };
                builder
                    .add_parallel_write_system(
                        engine_core::SystemDescriptor::new("features.animation_blend")
                            .writes(crate::ANIMATION_OBSERVATIONS)
                            .reads(engine_core::system_access::ENTITIES)
                            .reads(ANIMATION_BLEND_GRAPH)
                            .reads(crate::ANIMATION_CONTROLLER)
                            .reads(crate::ANIMATION_PARAMETERS)
                            .reads(crate::ANIMATION_MACHINE)
                            .reads(crate::ANIMATION_MACHINE_STATE)
                            .reads(crate::RIG)
                            .reads(crate::RIG_STATE)
                            .reads(crate::ANIMATION_LOD_STATE)
                            .reads(crate::JOINT)
                            .reads(crate::ROOT_MOTION)
                            .reads(crate::TWO_BONE_IK)
                            .reads(crate::FULL_BODY_IK)
                            .reads(crate::FOOT_PLANT)
                            .reads(crate::FOOT_PLANT_SURFACE)
                            .reads(crate::JOINT_CONSTRAINT)
                            .writes(crate::TWO_BONE_IK_STATE)
                            .writes(crate::FULL_BODY_IK_STATE)
                            .writes(crate::FOOT_PLANT_STATE)
                            .writes(crate::JOINT_CONSTRAINT_STATE)
                            .writes(ANIMATION_BLEND_STATE)
                            .writes(crate::ANIMATION_CONTROLLER_STATE)
                            .writes(crate::ROOT_MOTION_STATE)
                            .writes("engine.transform3d@1"),
                        runner,
                    )
                    .unwrap();
            }
        }

        let mut engine = builder
            .build(
                engine_model::Scene {
                    schema_version: 1,
                    id: "11000000-0000-4000-8000-00000000f064".into(),
                    label: "controller update_parallel 1T==NT".into(),
                    entities,
                },
                202,
            )
            .unwrap();

        let mut snaps = Vec::with_capacity(64);
        for tick in 0..64u32 {
            // Flip `moving` mid-fade and at steady intervals to exercise both Live and Frozen fades
            // including interrupted fades!
            if tick == 4 || tick == 12 || tick == 15 || tick == 30 || tick == 45 {
                engine = engine
                    .edited_candidate(|world| {
                        for (idx, aid) in actor_ids.iter().enumerate() {
                            let p = world.get_mut::<AnimationParameters>(aid).unwrap();
                            let next_moving = (tick as usize + idx).is_multiple_of(2);
                            p.values
                                .insert("moving".into(), AnimationParameter::Bool(next_moving));
                        }
                        Ok(())
                    })
                    .unwrap();
            }
            engine.step(Default::default()).unwrap();
            let hash = engine.state_hash().unwrap();
            let poses = joint_ids
                .iter()
                .map(|jid| {
                    let t = engine.world().get::<Transform>(jid).unwrap();
                    (
                        t.translation.map(f32::to_bits),
                        t.rotation.map(f32::to_bits),
                        t.scale.map(f32::to_bits),
                    )
                })
                .collect();
            snaps.push((hash, poses));
        }
        snaps
    };

    let serial = run_mode(Mode::SerialWorld);
    let par_1t = run_mode(Mode::Parallel1T);
    let par_nt = run_mode(Mode::ParallelNT);
    assert_eq!(serial.len(), 64);
    for tick in 0..64 {
        assert_eq!(
            serial[tick], par_1t[tick],
            "controller serial vs parallel 1T mismatch on tick {tick}"
        );
        assert_eq!(
            par_1t[tick], par_nt[tick],
            "controller parallel 1T vs NT mismatch on tick {tick}"
        );
    }
}
