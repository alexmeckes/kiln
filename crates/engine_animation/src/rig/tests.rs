use super::runtime::update_with_mode;
use super::validation::runtime_eligible;
use super::*;
use crate::{AnimationProperty, Keyframe};
use engine_core::{EngineBuilder, Transform};
use glam::Quat;
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn runtime_validation_checks_every_rig_key_scalar() {
    let rig = |last| Rig {
        autoplay: None,
        clips_asset: None,
        clips: BTreeMap::from([(
            "idle".into(),
            RigClip {
                duration_ticks: 2,
                looped: false,
                markers: vec![],
                tracks: vec![JointTrack {
                    joint: "root".into(),
                    property: AnimationProperty::Translation,
                    keys: vec![
                        Keyframe {
                            tick: 0,
                            value: vec![0.; 3],
                        },
                        Keyframe {
                            tick: 1,
                            value: vec![0., 0., last],
                        },
                    ],
                }],
            },
        )])
        .into(),
    };
    assert!(runtime_eligible(&rig(1.)));
    let limit = 9_007_199_254_740_992.0_f32;
    assert!(runtime_eligible(&rig(limit.next_down())));
    for scalar in [f32::NAN, f32::INFINITY, f32::MAX, -f32::MAX, limit, -limit] {
        assert!(!runtime_eligible(&rig(scalar)));
    }
}

#[test]
fn crossfade_endpoints_are_exact_and_antipodal_quaternions_take_short_arc() {
    let near_unit = std::f32::consts::FRAC_1_SQRT_2 * (1. - f32::EPSILON);
    let from = Transform {
        rotation: [0., near_unit, 0., near_unit],
        ..Default::default()
    };
    let to = Transform {
        translation: [2., 4., 6.],
        rotation: from.rotation.map(|v| -v),
        scale: [2.; 3],
    };
    assert_eq!(blend_pose(&from, &to, 0.), from);
    assert_eq!(blend_pose(&from, &to, 1.), to);
    let middle = blend_pose(&from, &to, 0.5);
    assert_eq!(middle.translation, [1., 2., 3.]);
    assert_eq!(middle.scale, [1.5; 3]);
    assert!(Quat::from_array(middle.rotation).dot(Quat::from_array(from.rotation)) > 0.9999);
    validate_pose(&middle).unwrap();
}

#[test]
fn parallel_multi_rig_evaluation_matches_sequential_bit_exact() {
    let make_clips = || {
        let mut clips = BTreeMap::new();
        clips.insert(
            "walk".into(),
            RigClip {
                duration_ticks: 10,
                looped: true,
                tracks: vec![
                    JointTrack {
                        joint: "root".into(),
                        property: AnimationProperty::Translation,
                        keys: vec![
                            Keyframe {
                                tick: 0,
                                value: vec![0.0, 0.0, 0.0],
                            },
                            Keyframe {
                                tick: 5,
                                value: vec![1.5, 0.25, -0.5],
                            },
                            Keyframe {
                                tick: 10,
                                value: vec![0.0, 0.0, 0.0],
                            },
                        ],
                    },
                    JointTrack {
                        joint: "arm".into(),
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
                markers: vec![AnimationMarker {
                    tick: 5,
                    name: "step".into(),
                }],
            },
        );
        clips.insert(
            "attack".into(),
            RigClip {
                duration_ticks: 6,
                looped: false,
                tracks: vec![JointTrack {
                    joint: "arm".into(),
                    property: AnimationProperty::Scale,
                    keys: vec![
                        Keyframe {
                            tick: 0,
                            value: vec![1.0, 1.0, 1.0],
                        },
                        Keyframe {
                            tick: 6,
                            value: vec![1.25, 1.25, 1.25],
                        },
                    ],
                }],
                markers: vec![AnimationMarker {
                    tick: 3,
                    name: "hit".into(),
                }],
            },
        );
        clips
    };

    type PoseBits = ([u32; 3], [u32; 4], [u32; 3]);
    type TickSnapshot = (Vec<RigState>, Vec<PoseBits>, usize);
    let run_mode = |parallel: bool| -> Vec<TickSnapshot> {
        let clips = make_clips();
        let mut entities = BTreeMap::new();
        let mut rig_ids = Vec::new();
        let mut joint_ids = Vec::new();
        for i in 0..12_u32 {
            let rig_id = format!("00000000-0000-4000-8000-00000000{:04x}", i + 1);
            let root_joint_id = format!("00000000-0000-4000-8000-00000100{:04x}", i + 1);
            let arm_joint_id = format!("00000000-0000-4000-8000-00000200{:04x}", i + 1);
            let rig = Rig {
                autoplay: if i == 11 {
                    None
                } else if i % 3 == 0 {
                    Some("attack".into())
                } else {
                    Some("walk".into())
                },
                clips_asset: None,
                clips: clips.clone().into(),
            };
            entities.insert(
                rig_id.clone(),
                engine_model::EntityDef {
                    label: format!("rig_{i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (RIG.into(), serde_json::to_value(rig).unwrap()),
                    ]),
                },
            );
            let root_joint = Joint {
                rig: rig_id.clone(),
                name: "root".into(),
                rest: Transform {
                    translation: [i as f32 * 0.1, 0.0, 0.0],
                    ..Default::default()
                },
            };
            entities.insert(
                root_joint_id.clone(),
                engine_model::EntityDef {
                    label: format!("root_{i}"),
                    parent: Some(rig_id.clone()),
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (JOINT.into(), serde_json::to_value(root_joint).unwrap()),
                    ]),
                },
            );
            let arm_joint = Joint {
                rig: rig_id.clone(),
                name: "arm".into(),
                rest: Transform::default(),
            };
            entities.insert(
                arm_joint_id.clone(),
                engine_model::EntityDef {
                    label: format!("arm_{i}"),
                    parent: Some(rig_id.clone()),
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (JOINT.into(), serde_json::to_value(arm_joint).unwrap()),
                    ]),
                },
            );
            rig_ids.push(rig_id);
            joint_ids.push(root_joint_id);
            joint_ids.push(arm_joint_id);
        }

        let mut builder = EngineBuilder::new();
        crate::animation_observations::register(&mut builder).unwrap();
        crate::rig::register(&mut builder).unwrap();
        crate::ik::register(&mut builder).unwrap();
        crate::full_body_ik::register(&mut builder).unwrap();
        builder
            .add_startup_system(
                engine_core::SystemDescriptor::new("rig.init"),
                crate::rig::initialize,
            )
            .unwrap();
        builder
            .add_system(
                engine_core::SystemDescriptor::new("features.rig"),
                crate::rig::update,
            )
            .unwrap();
        let engine = builder
            .build(
                engine_model::Scene {
                    schema_version: 1,
                    id: "11000000-0000-4000-8000-000000000001".into(),
                    label: "parallel rig parity".into(),
                    entities,
                },
                1,
            )
            .unwrap();

        let mut snapshots = Vec::new();
        let _ = engine
            .edited_candidate(|world| {
                for rig_id in &rig_ids {
                    initialize_rig(world, rig_id)?;
                }
                play_rig(world, &rig_ids[1], "attack", 4)?;
                play_rig(world, &rig_ids[4], "attack", 3)?;

                for _ in 0..16 {
                    update_with_mode(world, parallel)?;
                    let states: Vec<RigState> = rig_ids
                        .iter()
                        .map(|id| world.get::<RigState>(id).unwrap().clone())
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
                    let event_count = world.events().len();
                    snapshots.push((states, transforms, event_count));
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
        assert_eq!(s, p, "rig parallel parity mismatch on tick {tick}");
    }
}

#[test]
fn dense_rig_table_four_rigs_parallel_state_hash_and_live_invalidation() {
    let make_clips = || {
        BTreeMap::from([(
            "walk".into(),
            RigClip {
                duration_ticks: 8,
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
                                tick: 4,
                                value: vec![0.5, 0.2, -0.3],
                            },
                            Keyframe {
                                tick: 8,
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
                                tick: 8,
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
                markers: vec![],
            },
        )])
    };

    let run_four = |parallel: bool| -> String {
        let clips = make_clips();
        let mut entities = BTreeMap::new();
        let mut rig_ids = Vec::new();
        for i in 0..4_u32 {
            let rig_id = format!("00000000-0000-4000-8000-0000a000{:04x}", i + 1);
            let hips_id = format!("00000000-0000-4000-8000-0000a100{:04x}", i + 1);
            let spine_id = format!("00000000-0000-4000-8000-0000a200{:04x}", i + 1);
            let rig = Rig {
                autoplay: Some("walk".into()),
                clips_asset: None,
                clips: clips.clone().into(),
            };
            entities.insert(
                rig_id.clone(),
                engine_model::EntityDef {
                    label: format!("rig4_{i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (RIG.into(), serde_json::to_value(rig).unwrap()),
                    ]),
                },
            );
            entities.insert(
                hips_id.clone(),
                engine_model::EntityDef {
                    label: format!("hips4_{i}"),
                    parent: Some(rig_id.clone()),
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (
                            JOINT.into(),
                            serde_json::to_value(Joint {
                                rig: rig_id.clone(),
                                name: "hips".into(),
                                rest: Transform::default(),
                            })
                            .unwrap(),
                        ),
                    ]),
                },
            );
            entities.insert(
                spine_id,
                engine_model::EntityDef {
                    label: format!("spine4_{i}"),
                    parent: Some(hips_id),
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (
                            JOINT.into(),
                            serde_json::to_value(Joint {
                                rig: rig_id.clone(),
                                name: "spine".into(),
                                rest: Transform::default(),
                            })
                            .unwrap(),
                        ),
                    ]),
                },
            );
            rig_ids.push(rig_id);
        }
        let mut builder = EngineBuilder::new();
        crate::animation_observations::register(&mut builder).unwrap();
        crate::rig::register(&mut builder).unwrap();
        crate::ik::register(&mut builder).unwrap();
        crate::full_body_ik::register(&mut builder).unwrap();
        builder
            .add_startup_system(
                engine_core::SystemDescriptor::new("rig.init"),
                crate::rig::initialize,
            )
            .unwrap();
        builder
            .add_system(
                engine_core::SystemDescriptor::new("features.rig"),
                crate::rig::update,
            )
            .unwrap();
        let engine = builder
            .build(
                engine_model::Scene {
                    schema_version: 1,
                    id: "11000000-0000-4000-8000-00000000a000".into(),
                    label: "four rig parity".into(),
                    entities,
                },
                7,
            )
            .unwrap();
        let updated = engine
            .edited_candidate(|world| {
                for id in &rig_ids {
                    initialize_rig(world, id)?;
                }
                for _ in 0..10 {
                    update_with_mode(world, parallel)?;
                }
                // Mutate a joint rest pose in-place and confirm DenseRigTable invalidates cleanly.
                let hips0 = "00000000-0000-4000-8000-0000a1000001";
                world.get_mut::<Joint>(hips0).unwrap().rest.scale = [1.5, 1.5, 1.5];
                update_with_mode(world, parallel)?;
                assert_eq!(
                    world.get::<Transform>(hips0).unwrap().scale,
                    [1.5, 1.5, 1.5]
                );
                Ok(())
            })
            .unwrap();
        updated.checkpoint().unwrap().checksum
    };

    assert_eq!(run_four(false), run_four(true));
}

#[test]
fn external_rig_clips_asset_validates_hydrates_and_preserves_inline_fallback() {
    use sha2::{Digest, Sha256};

    let rig_id = "00000000-0000-4000-8000-000000009001";
    let joint_id = "00000000-0000-4000-8000-000000009002";
    let clips = BTreeMap::from([(
        "idle".to_owned(),
        RigClip {
            duration_ticks: 10,
            looped: true,
            markers: vec![],
            tracks: vec![JointTrack {
                joint: "root".into(),
                property: AnimationProperty::Translation,
                keys: vec![
                    Keyframe {
                        tick: 0,
                        value: vec![0.0, 0.0, 0.0],
                    },
                    Keyframe {
                        tick: 10,
                        value: vec![1.0, 0.0, 0.0],
                    },
                ],
            }],
        },
    )]);
    let asset_bytes = serde_json::to_vec(&RigClipsAsset {
        format: RIG_CLIPS_FORMAT.into(),
        version: RIG_CLIPS_VERSION,
        clips: clips.clone(),
    })
    .unwrap();
    let asset_id = format!("{:x}", Sha256::digest(&asset_bytes));

    let make_builder = || {
        let mut builder = EngineBuilder::new();
        crate::animation_observations::register(&mut builder).unwrap();
        crate::rig::register(&mut builder).unwrap();
        crate::ik::register(&mut builder).unwrap();
        crate::full_body_ik::register(&mut builder).unwrap();
        builder
            .add_startup_system(
                engine_core::SystemDescriptor::new("rig.init"),
                crate::rig::initialize,
            )
            .unwrap();
        builder
            .add_system(
                engine_core::SystemDescriptor::new("features.rig"),
                crate::rig::update,
            )
            .unwrap();
        builder
    };
    let builder = make_builder();

    let make_scene = |rig_component: serde_json::Value| engine_model::Scene {
        schema_version: 1,
        id: "11000000-0000-4000-8000-000000009000".into(),
        label: "rig asset test".into(),
        entities: BTreeMap::from([
            (
                rig_id.into(),
                engine_model::EntityDef {
                    label: "Rig".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (RIG.into(), rig_component),
                    ]),
                },
            ),
            (
                joint_id.into(),
                engine_model::EntityDef {
                    label: "Joint".into(),
                    parent: Some(rig_id.into()),
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (
                            JOINT.into(),
                            serde_json::to_value(Joint {
                                rig: rig_id.into(),
                                name: "root".into(),
                                rest: Transform::default(),
                            })
                            .unwrap(),
                        ),
                    ]),
                },
            ),
        ]),
    };

    // 1. Backwards-compatible inline scene validates and runs unchanged.
    let inline_scene = make_scene(json!({
        "autoplay": "idle",
        "clips": clips,
    }));
    assert!(
        inline_scene
            .validate_with_registry(builder.model_registry())
            .is_empty()
    );
    let inline_refs = builder
        .model_registry()
        .entity_asset_references(&inline_scene.entities[rig_id])
        .unwrap();
    assert!(inline_refs.is_empty());

    // 2. Externalized scene validates and declares AssetKind::RigClips.
    let mut external_scene = make_scene(json!({
        "autoplay": "idle",
        "clips_asset": asset_id,
    }));
    assert!(
        external_scene
            .validate_with_registry(builder.model_registry())
            .is_empty()
    );
    let refs = builder
        .model_registry()
        .entity_asset_references(&external_scene.entities[rig_id])
        .unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].kind, engine_model::AssetKind::RigClips);
    assert_eq!(refs[0].field, "/clips_asset");
    assert_eq!(refs[0].asset_id, asset_id);

    // 3. Explicit empty "clips": {} must still fail validation even when clips_asset is set.
    let explicit_empty = make_scene(json!({
        "autoplay": null,
        "clips_asset": asset_id,
        "clips": {},
    }));
    assert!(
        !explicit_empty
            .validate_with_registry(builder.model_registry())
            .is_empty()
    );

    // 4. Unhydrated externalized rig must fail cleanly if built for runtime playback.
    assert!(
        make_builder()
            .build(external_scene.clone(), 1)
            .err()
            .unwrap()
            .contains("hydrated")
    );

    // 5. Tampered bytes fail SHA-256 content check.
    let mut tampered = external_scene.clone();
    assert!(
        hydrate_scene_rig_clips(&mut tampered, |_| Ok::<_, String>(b"{}".to_vec()))
            .unwrap_err()
            .contains("hash mismatch")
    );

    // 6. Hydrating loads clips, preserves clips_asset, validates, and plays cleanly.
    assert!(
        hydrate_scene_rig_clips(&mut external_scene, |id| {
            assert_eq!(id, asset_id);
            Ok::<_, String>(asset_bytes.clone())
        })
        .unwrap()
    );
    assert!(
        external_scene
            .validate_with_registry(builder.model_registry())
            .is_empty()
    );
    let mut engine = make_builder().build(external_scene, 1).unwrap();
    engine.step(Default::default()).unwrap();
    let state = engine.world().get::<RigState>(rig_id).unwrap();
    assert_eq!(state.clip.as_deref(), Some("idle"));
    assert!(state.playing);
}

#[test]
fn shared_rig_clips_cow_caching_and_transparent_wire_json() {
    let sample_clip = RigClip {
        duration_ticks: 4,
        looped: true,
        markers: vec![AnimationMarker {
            name: "step".into(),
            tick: 2,
        }],
        tracks: vec![JointTrack {
            joint: "root".into(),
            property: AnimationProperty::Translation,
            keys: vec![
                Keyframe {
                    tick: 0,
                    value: vec![0.0, 0.0, 0.0],
                },
                Keyframe {
                    tick: 4,
                    value: vec![1.0, 0.0, 0.0],
                },
            ],
        }],
    };
    let raw_map = BTreeMap::from([("walk".to_owned(), sample_clip.clone())]);
    let shared: SharedRigClips = [("walk".to_owned(), sample_clip.clone())].into();
    assert_eq!(shared, raw_map);
    assert_eq!(shared["walk"].duration_ticks, 4);
    let key = "walk".to_owned();
    assert_eq!(shared[&key].duration_ticks, 4);

    // Wire JSON is 100% identical to BTreeMap<String, RigClip>.
    assert_eq!(
        serde_json::to_value(&shared).unwrap(),
        serde_json::to_value(&raw_map).unwrap()
    );
    let roundtrip: SharedRigClips =
        serde_json::from_value(serde_json::to_value(&raw_map).unwrap()).unwrap();
    assert_eq!(roundtrip, shared);

    // Clone is O(1) structural sharing via Arc.
    let mut rig_a = Rig {
        autoplay: Some("walk".into()),
        clips_asset: None,
        clips: shared.clone(),
    };
    let rig_b = rig_a.clone();
    assert!(rig_a.clips.ptr_eq(&rig_b.clips));

    // Warm validation, eligibility, and joint-name caches.
    validate_rig(&rig_a).unwrap();
    assert!(runtime_eligible(&rig_a));
    assert_eq!(rig_a.clips.track_joints_cached(), &["root".to_owned()]);

    // Mutating through DerefMut forks via copy-on-write and invalidates caches.
    rig_a.clips.get_mut("walk").unwrap().tracks[0].keys[1].value[0] = f32::NAN;
    assert!(!rig_a.clips.ptr_eq(&rig_b.clips));
    assert!(!runtime_eligible(&rig_a));
    assert!(validate_rig(&rig_a).is_err());
    // Original shared copy remains valid and unaffected.
    assert!(runtime_eligible(&rig_b));
    validate_rig(&rig_b).unwrap();

    // FromIterator / IntoIterator parity.
    let rebuilt: SharedRigClips = rig_b.clips.clone().into_iter().collect();
    assert_eq!(rebuilt, rig_b.clips);
}

#[test]
fn smallest_three_quat48_roundtrip_accuracy_unit_length_and_antipodal_invariance() {
    let rad_to_deg = 180.0 / std::f32::consts::PI;

    let mut samples: Vec<[f32; 4]> = vec![
        [0.0, 0.0, 0.0, 1.0],
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.5, 0.5, 0.5, 0.5],
        [-0.5, 0.5, -0.5, 0.5],
        [
            std::f32::consts::FRAC_1_SQRT_2,
            std::f32::consts::FRAC_1_SQRT_2,
            0.0,
            0.0,
        ],
        [
            0.0,
            std::f32::consts::FRAC_1_SQRT_2,
            0.0,
            std::f32::consts::FRAC_1_SQRT_2,
        ],
    ];

    // Axis rotations across X, Y, Z and a tilted axis.
    for step in 0..180 {
        let angle = (step as f32 / 180.0) * std::f32::consts::TAU;
        let s = libm::sinf(angle * 0.5);
        let c = libm::cosf(angle * 0.5);
        samples.push([s, 0.0, 0.0, c]);
        samples.push([0.0, s, 0.0, c]);
        samples.push([0.0, 0.0, s, c]);
        let inv = 1.0 / libm::sqrtf(3.0);
        samples.push([s * inv, s * inv, s * inv, c]);
    }

    // Deterministic LCG pseudo-random quaternions spanning all octants.
    let mut seed: u64 = 0x5EED_CAFE_BABE_1234;
    let mut next_signed = || -> f32 {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let bits = ((seed >> 40) as u32) as f32 / ((1u32 << 24) as f32);
        bits * 2.0 - 1.0
    };
    for _ in 0..2000 {
        let raw = [next_signed(), next_signed(), next_signed(), next_signed()];
        let len_sq = raw[0] * raw[0] + raw[1] * raw[1] + raw[2] * raw[2] + raw[3] * raw[3];
        if len_sq > 1e-4 {
            let inv = 1.0 / libm::sqrtf(len_sq);
            samples.push([raw[0] * inv, raw[1] * inv, raw[2] * inv, raw[3] * inv]);
        }
    }

    let mut max_half_angle_deg = 0.0f32;
    let mut max_full_angle_deg = 0.0f32;
    let mut sum_full_angle_deg = 0.0f32;

    for q in &samples {
        let packed = pack_quat48(*q);
        let neg = [-q[0], -q[1], -q[2], -q[3]];
        let packed_neg = pack_quat48(neg);
        assert_eq!(
            packed, packed_neg,
            "antipodal quaternion must pack identically"
        );

        let unpacked = unpack_quat48(packed).unwrap();
        let len = libm::sqrtf(
            unpacked[0] * unpacked[0]
                + unpacked[1] * unpacked[1]
                + unpacked[2] * unpacked[2]
                + unpacked[3] * unpacked[3],
        );
        assert!(
            (len - 1.0).abs() < 1e-6,
            "unpacked quaternion must be unit length, got {len}"
        );

        let full_angle_rad = super::binary::quat_angle_rad(*q, unpacked);
        let full_deg = full_angle_rad * rad_to_deg;
        let half_deg = full_deg * 0.5;
        max_full_angle_deg = max_full_angle_deg.max(full_deg);
        max_half_angle_deg = max_half_angle_deg.max(half_deg);
        sum_full_angle_deg += full_deg;
    }

    let mean_full_deg = sum_full_angle_deg / samples.len() as f32;
    assert!(
        max_half_angle_deg < 0.003,
        "max quaternion half-angle {max_half_angle_deg:.6} deg exceeded 0.003 deg"
    );
    assert!(
        mean_full_deg < 0.003,
        "mean full 3D rotation error {mean_full_deg:.6} deg exceeded 0.003 deg"
    );
    assert!(
        max_full_angle_deg < 0.005,
        "max full 3D rotation error {max_full_angle_deg:.6} deg exceeded 0.005 deg"
    );
}

#[test]
fn humanoid_64_joint_60hz_clip_compresses_over_10x_within_error_bounds() {
    let duration_ticks = 120u32;
    let mut tracks = Vec::with_capacity(64 * 3);

    for joint_idx in 0..64usize {
        let joint = format!("bone_{joint_idx:02}");
        // Translation: hips/feet/hands move smoothly; most bones remain static.
        let mut t_keys = Vec::with_capacity(duration_ticks as usize + 1);
        // Rotation: 24 animated limb/spine bones; 40 static finger/twist bones.
        let mut r_keys = Vec::with_capacity(duration_ticks as usize + 1);
        // Scale: uniform rest scale on all bones except 2 subtle squash/stretch bones.
        let mut s_keys = Vec::with_capacity(duration_ticks as usize + 1);

        for tick in 0..=duration_ticks {
            let phase = (tick as f32 / duration_ticks as f32) * std::f32::consts::TAU;
            let trans = if joint_idx == 0 {
                // Hips locomotion root arc.
                [
                    libm::sinf(phase) * 0.12,
                    0.95 + libm::cosf(phase * 2.0) * 0.045,
                    (tick as f32 / duration_ticks as f32) * 1.8,
                ]
            } else if joint_idx < 6 {
                let offset = joint_idx as f32 * 0.35;
                [
                    libm::sinf(phase + offset) * 0.06,
                    0.2 + libm::cosf(phase + offset) * 0.03,
                    libm::sinf(phase * 2.0 + offset) * 0.04,
                ]
            } else {
                [0.0, 0.15 + (joint_idx as f32) * 0.002, 0.0]
            };
            t_keys.push(Keyframe {
                tick,
                value: trans.to_vec(),
            });

            let rot = if joint_idx < 24 {
                let offset = joint_idx as f32 * 0.27;
                let angle = libm::sinf(phase + offset) * (0.35 + (joint_idx % 5) as f32 * 0.12);
                let axis_x = ((joint_idx % 3) == 0) as u8 as f32;
                let axis_y = ((joint_idx % 3) == 1) as u8 as f32;
                let axis_z = ((joint_idx % 3) == 2) as u8 as f32;
                let s = libm::sinf(angle * 0.5);
                let c = libm::cosf(angle * 0.5);
                [axis_x * s, axis_y * s, axis_z * s, c]
            } else {
                // Static bone with tiny sub-tolerance numerical drift (0.0001 rad).
                let eps = (tick as f32) * 1e-6;
                let len = libm::sqrtf(1.0 + eps * eps);
                [0.0, eps / len, 0.0, 1.0 / len]
            };
            r_keys.push(Keyframe {
                tick,
                value: rot.to_vec(),
            });

            let scale = if joint_idx == 1 || joint_idx == 2 {
                let s = 1.0 + libm::sinf(phase) * 0.03;
                [s, 1.0 / s, s]
            } else {
                [1.0, 1.0, 1.0]
            };
            s_keys.push(Keyframe {
                tick,
                value: scale.to_vec(),
            });
        }

        tracks.push(JointTrack {
            joint: joint.clone(),
            property: AnimationProperty::Translation,
            keys: t_keys,
        });
        tracks.push(JointTrack {
            joint: joint.clone(),
            property: AnimationProperty::Rotation,
            keys: r_keys,
        });
        tracks.push(JointTrack {
            joint,
            property: AnimationProperty::Scale,
            keys: s_keys,
        });
    }

    let raw_asset = RigClipsAsset {
        format: RIG_CLIPS_FORMAT.into(),
        version: RIG_CLIPS_VERSION,
        clips: BTreeMap::from([(
            "locomotion_walk".into(),
            RigClip {
                duration_ticks,
                looped: true,
                markers: vec![
                    AnimationMarker {
                        name: "left_foot".into(),
                        tick: 30,
                    },
                    AnimationMarker {
                        name: "right_foot".into(),
                        tick: 90,
                    },
                ],
                tracks,
            },
        )]),
    };

    let config = RigCompressConfig::default();
    let (v2_bytes, stats) = encode_rig_clips_v2_with_stats(&raw_asset, config).unwrap();
    assert!(v2_bytes.starts_with(RIG_CLIPS_BINARY_MAGIC));
    assert!(
        stats.compression_ratio >= 10.0,
        "expected >= 10x compression ratio vs v1 JSON, got {:.2}x (json={} B, v2={} B, keys {} -> {}, const={})",
        stats.compression_ratio,
        stats.raw_json_bytes,
        stats.binary_v2_bytes,
        stats.keys_before,
        stats.keys_after,
        stats.constant_tracks_collapsed
    );
    assert!(stats.keys_after < stats.keys_before / 5);
    assert!(stats.constant_tracks_collapsed >= 150);

    // Transparent parse via parse_rig_clips_asset handles binary v2 seamlessly.
    let decoded = parse_rig_clips_asset(&v2_bytes).unwrap();
    assert_eq!(decoded.format, RIG_CLIPS_FORMAT);
    assert_eq!(decoded.version, u32::from(RIG_CLIPS_BINARY_VERSION));

    let raw_clip = &raw_asset.clips["locomotion_walk"];
    let dec_clip = &decoded.clips["locomotion_walk"];
    assert_eq!(dec_clip.duration_ticks, raw_clip.duration_ticks);
    assert_eq!(dec_clip.looped, raw_clip.looped);
    assert_eq!(dec_clip.markers, raw_clip.markers);
    assert_eq!(dec_clip.tracks.len(), raw_clip.tracks.len());

    let mut max_trans_err = 0.0f32;
    let mut max_rot_err_deg = 0.0f32;
    let mut max_scale_err = 0.0f32;

    for (raw_track, dec_track) in raw_clip.tracks.iter().zip(&dec_clip.tracks) {
        assert_eq!(raw_track.joint, dec_track.joint);
        assert_eq!(raw_track.property, dec_track.property);
        for tick in 0..=duration_ticks {
            let mut raw_pose = Transform::default();
            let mut dec_pose = Transform::default();
            crate::animation::sample_keyframes_into_transform(
                raw_track.property,
                &raw_track.keys,
                tick,
                &mut raw_pose,
            )
            .unwrap();
            crate::animation::sample_keyframes_into_transform(
                dec_track.property,
                &dec_track.keys,
                tick,
                &mut dec_pose,
            )
            .unwrap();

            match raw_track.property {
                AnimationProperty::Translation => {
                    let dx = raw_pose.translation[0] - dec_pose.translation[0];
                    let dy = raw_pose.translation[1] - dec_pose.translation[1];
                    let dz = raw_pose.translation[2] - dec_pose.translation[2];
                    let err = libm::sqrtf(dx * dx + dy * dy + dz * dz);
                    max_trans_err = max_trans_err.max(err);
                }
                AnimationProperty::Rotation => {
                    let err_deg =
                        super::binary::quat_angle_rad(raw_pose.rotation, dec_pose.rotation)
                            * (180.0 / std::f32::consts::PI);
                    max_rot_err_deg = max_rot_err_deg.max(err_deg);
                }
                AnimationProperty::Scale => {
                    let dx = raw_pose.scale[0] - dec_pose.scale[0];
                    let dy = raw_pose.scale[1] - dec_pose.scale[1];
                    let dz = raw_pose.scale[2] - dec_pose.scale[2];
                    let err = libm::sqrtf(dx * dx + dy * dy + dz * dz);
                    max_scale_err = max_scale_err.max(err);
                }
                _ => unreachable!(),
            }
        }
    }

    assert!(
        max_trans_err < 0.001,
        "max translation reconstruction error {max_trans_err:.6} m >= 0.001 m"
    );
    assert!(
        max_rot_err_deg < 0.06,
        "max rotation reconstruction error {max_rot_err_deg:.6} deg >= 0.06 deg"
    );
    assert!(
        max_scale_err < 0.001,
        "max scale reconstruction error {max_scale_err:.6} >= 0.001"
    );
    println!(
        "KRIG2 64-joint 120-tick stats: json={} B -> v2={} B ({:.2}x), keys {} -> {}, const_collapsed={}, max_trans_err={:.6}m, max_rot_err={:.5}deg, max_scale_err={:.6}",
        stats.raw_json_bytes,
        stats.binary_v2_bytes,
        stats.compression_ratio,
        stats.keys_before,
        stats.keys_after,
        stats.constant_tracks_collapsed,
        max_trans_err,
        max_rot_err_deg,
        max_scale_err
    );
}

#[test]
fn parse_rig_clips_asset_supports_v1_json_and_v2_krig2_and_rejects_corrupt_binary() {
    use sha2::{Digest, Sha256};

    // Include a long clip (> u16::MAX ticks) to exercise TRACK_FLAG_U32_TICKS + u32 marker ticks.
    let asset = RigClipsAsset {
        format: RIG_CLIPS_FORMAT.into(),
        version: RIG_CLIPS_VERSION,
        clips: BTreeMap::from([
            (
                "short".into(),
                RigClip {
                    duration_ticks: 20,
                    looped: true,
                    markers: vec![AnimationMarker {
                        name: "beat".into(),
                        tick: 10,
                    }],
                    tracks: vec![
                        JointTrack {
                            joint: "root".into(),
                            property: AnimationProperty::Translation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: vec![0.0, 0.0, 0.0],
                                },
                                Keyframe {
                                    tick: 20,
                                    value: vec![2.0, -1.0, 0.5],
                                },
                            ],
                        },
                        JointTrack {
                            joint: "root".into(),
                            property: AnimationProperty::Rotation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: vec![0.0, 0.0, 0.0, 1.0],
                                },
                                Keyframe {
                                    tick: 20,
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
                },
            ),
            (
                "long_cutscene".into(),
                RigClip {
                    duration_ticks: 70_000,
                    looped: false,
                    markers: vec![AnimationMarker {
                        name: "finale".into(),
                        tick: 69_000,
                    }],
                    tracks: vec![JointTrack {
                        joint: "root".into(),
                        property: AnimationProperty::Translation,
                        keys: vec![
                            Keyframe {
                                tick: 0,
                                value: vec![0.0, 0.0, 0.0],
                            },
                            Keyframe {
                                tick: 70_000,
                                value: vec![10.0, 0.0, 0.0],
                            },
                        ],
                    }],
                },
            ),
        ]),
    };

    // 1. Both v1 JSON and v2 KRIG2 parse cleanly through parse_rig_clips_asset.
    let v1_json = serde_json::to_vec(&asset).unwrap();
    let v2_bin = encode_rig_clips_v2(&asset, RigCompressConfig::default()).unwrap();
    let parsed_v1 = parse_rig_clips_asset(&v1_json).unwrap();
    let parsed_v2 = parse_rig_clips_asset(&v2_bin).unwrap();
    assert_eq!(parsed_v1.version, 1);
    assert_eq!(parsed_v2.version, 2);
    assert_eq!(parsed_v2.clips["long_cutscene"].duration_ticks, 70_000);
    assert_eq!(parsed_v2.clips["long_cutscene"].markers[0].tick, 69_000);

    // 2. Scene hydration works transparently with content-addressed KRIG2 binary bytes.
    let rig_id = "00000000-0000-4000-8000-00000000c001";
    let joint_id = "00000000-0000-4000-8000-00000000c002";
    let asset_id = format!("{:x}", Sha256::digest(&v2_bin));
    let mut scene = engine_model::Scene {
        schema_version: 1,
        id: "11000000-0000-4000-8000-00000000c000".into(),
        label: "krig2 hydration".into(),
        entities: BTreeMap::from([
            (
                rig_id.into(),
                engine_model::EntityDef {
                    label: "Rig".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (
                            RIG.into(),
                            json!({
                                "autoplay": "short",
                                "clips_asset": asset_id,
                            }),
                        ),
                    ]),
                },
            ),
            (
                joint_id.into(),
                engine_model::EntityDef {
                    label: "Root".into(),
                    parent: Some(rig_id.into()),
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (
                            JOINT.into(),
                            serde_json::to_value(Joint {
                                rig: rig_id.into(),
                                name: "root".into(),
                                rest: Transform::default(),
                            })
                            .unwrap(),
                        ),
                    ]),
                },
            ),
        ]),
    };
    assert!(hydrate_scene_rig_clips(&mut scene, |_| Ok::<_, String>(v2_bin.clone())).unwrap());

    // 3. Exhaustive truncation rejection (every prefix must fail cleanly without panicking).
    for cut in 0..v2_bin.len() {
        assert!(
            parse_rig_clips_asset(&v2_bin[..cut]).is_err(),
            "truncated KRIG2 of length {cut} should be rejected"
        );
    }

    // 4. Trailing byte rejected.
    let mut with_trailing = v2_bin.clone();
    with_trailing.push(0);
    assert!(parse_rig_clips_asset(&with_trailing).is_err());

    // 5. Wrong version / non-zero flags / zero clips / huge string_table_len rejected.
    let mut bad_ver = v2_bin.clone();
    bad_ver[5] = 3;
    assert!(parse_rig_clips_asset(&bad_ver).is_err());

    let mut bad_flags = v2_bin.clone();
    bad_flags[6] = 1;
    assert!(parse_rig_clips_asset(&bad_flags).is_err());

    let mut bad_clips = v2_bin.clone();
    bad_clips[8] = 0;
    bad_clips[9] = 0;
    assert!(parse_rig_clips_asset(&bad_clips).is_err());

    let mut bad_st_len = v2_bin.clone();
    bad_st_len[10..14].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    assert!(parse_rig_clips_asset(&bad_st_len).is_err());

    // 6. Invalid UTF-8 in string table rejected.
    let mut bad_utf8 = v2_bin.clone();
    // Byte 18 is inside the first string payload ("beat" -> index 14..16 count, 16..18 len, 18.. bytes).
    bad_utf8[18] = 0xFF;
    assert!(parse_rig_clips_asset(&bad_utf8).is_err());

    // 7. Reserved quaternion bit / out-of-range quantized quaternion component rejected.
    assert!(unpack_quat48([0, 0, 0, 0, 0, 0x80]).is_err());
    let bad_comp = (0x7FFFu64 << 2).to_le_bytes();
    assert!(
        unpack_quat48([
            bad_comp[0],
            bad_comp[1],
            bad_comp[2],
            bad_comp[3],
            bad_comp[4],
            bad_comp[5]
        ])
        .is_err()
    );

    // 8. NaN / Inf in constant translation track rejected cleanly.
    let const_asset = RigClipsAsset {
        format: RIG_CLIPS_FORMAT.into(),
        version: RIG_CLIPS_VERSION,
        clips: BTreeMap::from([(
            "idle".into(),
            RigClip {
                duration_ticks: 10,
                looped: false,
                markers: vec![],
                tracks: vec![JointTrack {
                    joint: "root".into(),
                    property: AnimationProperty::Translation,
                    keys: vec![Keyframe {
                        tick: 0,
                        value: vec![1.0, 2.0, 3.0],
                    }],
                }],
            },
        )]),
    };
    let mut nan_bin = encode_rig_clips_v2(&const_asset, RigCompressConfig::default()).unwrap();
    let tail_start = nan_bin.len() - 4;
    nan_bin[tail_start..].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(parse_rig_clips_asset(&nan_bin).is_err());

    let mut inf_bin = encode_rig_clips_v2(&const_asset, RigCompressConfig::default()).unwrap();
    inf_bin[tail_start..].copy_from_slice(&f32::INFINITY.to_le_bytes());
    assert!(parse_rig_clips_asset(&inf_bin).is_err());

    // 9. Deterministic single-bit flip fuzz over payload: must never panic, and either
    // rejects invalid structure or returns a fully validated RigClipsAsset.
    let mut fuzzed = v2_bin.clone();
    for byte_idx in 0..fuzzed.len() {
        fuzzed[byte_idx] ^= 0x5A;
        if let Ok(decoded) = parse_rig_clips_asset(&fuzzed) {
            validate_rig_clips(&decoded.clips).unwrap();
        }
        fuzzed[byte_idx] ^= 0x5A;
    }
}

/// Pins the fixture shared with `scripts/host/check-rig-clips-krig2-host.mjs`: names that a
/// JavaScript decoder can silently alter (leading U+FEFF, `__proto__`, integer-like keys).
#[test]
fn krig2_preserves_names_that_are_special_in_javascript() {
    let clip = |joint: &str| RigClip {
        duration_ticks: 10,
        looped: false,
        markers: vec![AnimationMarker {
            name: "\u{feff}hit".into(),
            tick: 5,
        }],
        tracks: vec![JointTrack {
            joint: joint.into(),
            property: AnimationProperty::Translation,
            keys: vec![Keyframe {
                tick: 0,
                value: vec![0.5, 1.0, -2.0],
            }],
        }],
    };
    let asset = RigClipsAsset {
        format: RIG_CLIPS_FORMAT.into(),
        version: RIG_CLIPS_VERSION,
        clips: BTreeMap::from([
            ("10".into(), clip("root")),
            ("2".into(), clip("root")),
            ("__proto__".into(), clip("__proto__")),
            ("walk".into(), clip("root")),
            ("\u{feff}walk".into(), clip("\u{feff}root")),
        ]),
    };
    let bytes = encode_rig_clips_v2(&asset, RigCompressConfig::default()).unwrap();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        "4b5249473202000005003a00000008000200313001003209005f5f70726f746f5f5f0400726f6f74040077616c6b0600efbbbf6869740700efbbbf726f6f740700efbbbf77616c6b00000a00000000010005000500010003000001010000000000003f0000803f000000c001000a00000000010005000500010003000001010000000000003f0000803f000000c002000a00000000010005000500010002000001010000000000003f0000803f000000c004000a00000000010005000500010003000001010000000000003f0000803f000000c007000a00000000010005000500010006000001010000000000003f0000803f000000c0"
    );
    let decoded = decode_rig_clips_v2(&bytes).unwrap();
    assert_eq!(decoded.clips, asset.clips);
}

#[test]
fn krig2_encoder_rejects_tracks_whose_quantization_error_exceeds_tolerance() {
    let bank = |property, values: [f32; 3]| RigClipsAsset {
        format: RIG_CLIPS_FORMAT.into(),
        version: RIG_CLIPS_VERSION,
        clips: BTreeMap::from([(
            "drive".into(),
            RigClip {
                duration_ticks: 60,
                looped: false,
                markers: Vec::new(),
                tracks: vec![JointTrack {
                    joint: "root".into(),
                    property,
                    keys: values
                        .into_iter()
                        .zip([0, 30, 60])
                        .map(|(x, tick)| Keyframe {
                            tick,
                            value: vec![x, 1.0, 1.0],
                        })
                        .collect(),
                }],
            },
        )]),
    };
    let config = |tolerance| RigCompressConfig {
        translation_tolerance: tolerance,
        scale_tolerance: tolerance,
        ..RigCompressConfig::default()
    };
    let default = RigCompressConfig::default();

    for property in [AnimationProperty::Translation, AnimationProperty::Scale] {
        // 1000 units / 65535 steps: the middle key lands between two quantization steps.
        let wide = bank(property, [0.001, 333.337, 1000.0]);
        let error = encode_rig_clips_v2(&wide, default).unwrap_err();
        assert_eq!(
            encode_rig_clips_v2_with_stats(&wide, default).unwrap_err(),
            error
        );
        let RigEncodeError::QuantizationTolerance {
            clip,
            joint,
            property: reported,
            tick,
            error,
            tolerance,
        } = error
        else {
            panic!("expected a quantization error, got {error}");
        };
        assert_eq!((clip.as_str(), joint.as_str()), ("drive", "root"));
        assert_eq!((reported, tick, tolerance), (property, 30, 0.0005));
        assert!(error > tolerance && error < 1000.0 / 131_070.0 + 1e-4);

        // A looser configured tolerance accepts the same bank.
        encode_rig_clips_v2(&wide, config(0.05)).unwrap();

        // Zero is a pruning tolerance: ordinary ranges still encode, wide ones still do not.
        let ordinary = bank(property, [0.1, 1.2345, 3.0]);
        let bytes = encode_rig_clips_v2(&ordinary, config(0.0)).unwrap();
        assert_ne!(decode_rig_clips_v2(&bytes).unwrap().clips, ordinary.clips);
        assert!(matches!(
            encode_rig_clips_v2(&wide, config(0.0)),
            Err(RigEncodeError::QuantizationTolerance { .. })
        ));
    }

    // Invalid banks stay a separate error.
    let mut invalid = bank(AnimationProperty::Translation, [0.0, 1.0, 2.0]);
    invalid.clips.clear();
    assert!(matches!(
        encode_rig_clips_v2(&invalid, default),
        Err(RigEncodeError::Invalid(_))
    ));
}

#[test]
fn rig_supports_over_32_clips_and_over_128_joints_in_json_and_krig2() {
    let mut clips = BTreeMap::new();
    for clip_idx in 0..64usize {
        let mut tracks = Vec::new();
        // Clip 0 exercises 160 distinct joints (> old 128 joint cap), matching the 256-joint GPU UBO.
        let joint_count = if clip_idx == 0 { 160 } else { 2 };
        for j in 0..joint_count {
            tracks.push(JointTrack {
                joint: format!("bone_{j:03}"),
                property: AnimationProperty::Translation,
                keys: vec![
                    Keyframe {
                        tick: 0,
                        value: vec![0.0, 0.0, 0.0],
                    },
                    Keyframe {
                        tick: 30,
                        value: vec![0.1 * (j as f32), 0.25, -0.1],
                    },
                ],
            });
        }
        clips.insert(
            format!("clip_{clip_idx:03}"),
            RigClip {
                duration_ticks: 30,
                looped: true,
                markers: vec![],
                tracks,
            },
        );
    }
    validate_rig_clips(&clips).unwrap();
    let asset = RigClipsAsset {
        format: RIG_CLIPS_FORMAT.into(),
        version: RIG_CLIPS_VERSION,
        clips,
    };
    let v2 = encode_rig_clips_v2(&asset, RigCompressConfig::default()).unwrap();
    let decoded = parse_rig_clips_asset(&v2).unwrap();
    assert_eq!(decoded.clips.len(), 64);
    assert_eq!(decoded.clips["clip_000"].tracks.len(), 160);
}
