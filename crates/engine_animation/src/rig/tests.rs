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
