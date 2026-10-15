#[path = "../examples/support/retarget_demo.rs"]
mod demo;
use engine_assets::*;
use glam::{Quat, Vec3};

#[test]
fn local_delta_preserves_target_offsets_and_noncommuting_rest_basis() {
    let (source, target, request) = demo::fixture();
    let result = source.retarget(&target, &request).unwrap();
    let clip = &result.clips[0].clip;
    assert_eq!(clip.duration_ticks, 4);
    assert!(
        clip.tracks
            .iter()
            .all(|track| track.property != TransformProperty::Translation)
    );
    let rotation = &clip
        .tracks
        .iter()
        .find(|track| track.property == TransformProperty::Rotation)
        .unwrap()
        .samples;
    assert_eq!(rotation[0], target[1].local.rotation);
    let expected = Quat::from_array(target[1].local.rotation) * Quat::from_rotation_x(1.);
    assert!((Quat::from_array(rotation[4]) * Vec3::Z - expected * Vec3::Z).length() < 1e-6);
    let scale = &clip
        .tracks
        .iter()
        .find(|track| track.property == TransformProperty::Scale)
        .unwrap()
        .samples;
    assert_eq!(scale[0], [2., 3., 4., 0.]);
    assert_eq!(scale[4], [2.8, 3., 4., 0.]);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "retarget_translation_held")
    );
    assert_eq!(result.tick_hz, 60);
}
#[test]
fn explicit_translation_scale_override_and_zero_preserve_rest() {
    let (source, target, mut request) = demo::fixture();
    request.translation = TranslationPolicy::ScaledDelta { scale: 2. };
    let result = source.retarget(&target, &request).unwrap();
    let track = &result.clips[0].clip.tracks[0];
    assert_eq!(track.samples[4], [1., 4., 0., 0.]);
    request.mapping[0].translation = Some(TranslationPolicy::ScaledDelta { scale: 0. });
    let result = source.retarget(&target, &request).unwrap();
    assert!(
        result.clips[0].clip.tracks[0]
            .samples
            .iter()
            .all(|v| *v == [-7., 0., 0., 0.])
    );
}
#[test]
fn antipodal_samples_and_rest_rotations_transfer_identically() {
    let (mut source, target, request) = demo::fixture();
    let expected = source.retarget(&target, &request).unwrap();
    source.nodes[1].local.rotation = source.nodes[1].local.rotation.map(|v| -v);
    for sample in &mut source.clips[0].tracks[1].samples {
        *sample = sample.map(|v| -v);
    }
    assert_eq!(source.retarget(&target, &request).unwrap(), expected);
}
#[test]
fn explicit_missing_mapping_reports_dropped_channels_and_keeps_target_rest() {
    let (source, target, mut request) = demo::fixture();
    request.mapping.retain(|entry| entry.source_node != 2);
    let result = source.retarget(&target, &request).unwrap();
    assert_eq!(result.unmapped_target_nodes, vec![2]);
    assert!(
        result.clips[0]
            .clip
            .tracks
            .iter()
            .all(|track| track.node != 2)
    );
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "retarget_unmapped_channel")
    );
}
#[test]
fn invalid_mapping_ancestry_policy_samples_and_budgets_are_structured_errors() {
    for case in [
        "duplicate_source",
        "duplicate_target",
        "absent",
        "hierarchy",
        "cycle",
        "scale",
        "rest_scale",
        "clip",
        "samples",
        "quaternion",
        "output_scale",
        "output_translation",
        "budget",
    ] {
        let (mut source, mut target, mut request) = demo::fixture();
        match case {
            "duplicate_source" => request.mapping[1].source_node = 0,
            "duplicate_target" => request.mapping[1].target_node = 0,
            "absent" => request.mapping[1].target_node = 999,
            "hierarchy" => {
                request.mapping[1].target_node = 2;
                request.mapping[2].target_node = 1;
            }
            "cycle" => target[0].parent = Some(2),
            "scale" => request.translation = TranslationPolicy::ScaledDelta { scale: f32::NAN },
            "rest_scale" => source.nodes[1].local.scale[0] = 0.,
            "clip" => request.clips.get_mut("motion").unwrap().source = Some("missing".into()),
            "samples" => {
                source.clips[0].tracks[0].samples.pop();
            }
            "quaternion" => source.clips[0].tracks[1].samples[1] = [0.; 4],
            "output_scale" => target[2].local.scale[0] = 1000.,
            "output_translation" => {
                request.translation = TranslationPolicy::ScaledDelta { scale: 1000. };
                target[0].local.translation[0] = 100000.;
            }
            "budget" => {
                source.clips[0].duration_ticks = 36000;
                for track in &mut source.clips[0].tracks {
                    track.samples = vec![track.samples[0]; 36001];
                }
                let selection = request.clips["motion"].clone();
                request.clips.insert("second".into(), selection);
            }
            _ => unreachable!(),
        }
        let result = std::panic::catch_unwind(|| source.retarget(&target, &request));
        assert!(result.is_ok(), "{case} panicked");
        let errors = result.unwrap().unwrap_err();
        assert!(
            errors[0].code.starts_with("retarget_"),
            "{case}: {errors:?}"
        );
        assert!(errors[0].path.starts_with('/'));
    }
}
#[test]
fn real_asset_identity_mapping_preserves_all_source_ticks() {
    for bytes in [
        include_bytes!("../../../test-assets/characters/Fox/Fox.glb").as_slice(),
        include_bytes!("../../../test-assets/characters/CesiumMan/CesiumMan.glb").as_slice(),
    ] {
        let asset = CharacterAsset::parse(bytes).unwrap();
        let target = asset.nodes.clone();
        let source = RetargetSource::from(asset);
        let request = RetargetRequest {
            calibration: Vec::new(),
            mapping: source
                .nodes
                .iter()
                .map(|node| RetargetMapping {
                    source_node: node.index,
                    target_node: node.index,
                    translation: None,
                })
                .collect(),
            translation: TranslationPolicy::ScaledDelta { scale: 1. },
            clips: source
                .clips
                .iter()
                .map(|clip| {
                    (
                        clip.name.clone(),
                        RetargetClipSelection {
                            source: Some(clip.name.clone()),
                            looped: true,
                        },
                    )
                })
                .collect(),
        };
        let result = source.retarget(&target, &request).unwrap();
        for retargeted in result.clips {
            let original = source
                .clips
                .iter()
                .find(|c| c.name == retargeted.clip.name)
                .unwrap();
            assert_eq!(retargeted.clip.duration_ticks, original.duration_ticks);
            for track in retargeted.clip.tracks {
                let original = original
                    .tracks
                    .iter()
                    .find(|t| t.node == track.node && t.property == track.property)
                    .unwrap();
                for (actual, expected) in track.samples.iter().zip(&original.samples) {
                    for (a, b) in actual.iter().zip(expected) {
                        assert!(
                            (a - b).abs() < 1e-4,
                            "{} {:?} {actual:?} {expected:?}",
                            track.node,
                            track.property
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn clip_selection_requires_explicit_source_or_null() {
    assert!(
        serde_json::from_value::<RetargetClipSelection>(serde_json::json!({"looped":true}))
            .is_err()
    );
    let rest: RetargetClipSelection =
        serde_json::from_value(serde_json::json!({"source":null})).unwrap();
    assert_eq!(rest.source, None);
    assert!(
        serde_json::from_value::<RetargetClipSelection>(serde_json::json!({"source":false}))
            .is_err()
    );
}

#[test]
fn calibrated_anatomical_frames_rotate_bending_axes_and_scale_parent_travel() {
    let (mut source, mut target, mut request) = demo::fixture();
    target[2].local.translation = [4., 0., 0.];
    source.clips[0].tracks.push(TransformTrack {
        node: 1,
        property: TransformProperty::Translation,
        samples: (0..=4).map(|t| [t as f32, 1., 0., 0.]).collect(),
    });
    request.translation = TranslationPolicy::ScaledDelta { scale: 1. };
    request.calibration = vec![AnatomicalCalibration {
        source_node: 1,
        source: AnatomicalAxis::Child {
            node: 2,
            pole: [1., 0., 0.],
        },
        target: AnatomicalAxis::Child {
            node: 2,
            pole: [0., 1., 0.],
        },
        scale_translation: true,
    }];
    let result = source.retarget(&target, &request).unwrap();
    let frame = &result.calibration[0];
    assert_eq!(
        (
            frame.source_length,
            frame.target_length,
            frame.translation_scale
        ),
        (2., 4., 2.)
    );
    let rotation = &result.clips[0]
        .clip
        .tracks
        .iter()
        .find(|t| t.node == 1 && t.property == TransformProperty::Rotation)
        .unwrap()
        .samples;
    let expected = Quat::from_array(target[1].local.rotation) * Quat::from_rotation_y(1.);
    assert!((Quat::from_array(rotation[4]) * Vec3::Z - expected * Vec3::Z).length() < 1e-6);
    assert_eq!(rotation[0], target[1].local.rotation);
    let translation = &result.clips[0]
        .clip
        .tracks
        .iter()
        .find(|t| t.node == 1 && t.property == TransformProperty::Translation)
        .unwrap()
        .samples;
    let basis = Quat::from_axis_angle(Vec3::new(1., 1., 0.).normalize(), std::f32::consts::PI);
    let expected = Vec3::from_array(target[1].local.translation)
        + Quat::from_array(target[1].local.rotation)
            * basis
            * Quat::from_array(source.nodes[1].local.rotation).conjugate()
            * Vec3::X
            * 8.;
    assert!((Vec3::from_slice(&translation[4]) - expected).length() < 0.00001);
    assert_eq!(
        source
            .retarget(
                &target,
                &serde_json::from_value(serde_json::to_value(&request).unwrap()).unwrap()
            )
            .unwrap(),
        result
    );
    request.calibration[0].source = AnatomicalAxis::Explicit {
        axis: [0., 1., 0.],
        pole: [1., 0., 0.],
        length: 2.,
    };
    assert_eq!(source.retarget(&target, &request).unwrap(), result);
}

#[test]
fn calibrated_retarget_rejects_ambiguous_roll_conflicting_tips_and_extreme_scale() {
    let (source, target, mut request) = demo::fixture();
    let valid = AnatomicalCalibration {
        source_node: 1,
        source: AnatomicalAxis::Child {
            node: 2,
            pole: [1., 0., 0.],
        },
        target: AnatomicalAxis::Child {
            node: 2,
            pole: [1., 0., 0.],
        },
        scale_translation: true,
    };
    request.calibration = vec![valid.clone(), valid.clone()];
    assert!(source.retarget(&target, &request).is_err());
    for invalid in [
        AnatomicalCalibration {
            source_node: 99,
            ..valid.clone()
        },
        AnatomicalCalibration {
            source: AnatomicalAxis::Child {
                node: 2,
                pole: [0., 1., 0.],
            },
            ..valid.clone()
        },
        AnatomicalCalibration {
            source: AnatomicalAxis::Child {
                node: 0,
                pole: [1., 0., 0.],
            },
            ..valid.clone()
        },
        AnatomicalCalibration {
            target: AnatomicalAxis::Explicit {
                axis: [0., 1., 0.],
                pole: [1., 0., 0.],
                length: 100000.,
            },
            ..valid.clone()
        },
    ] {
        request.calibration = vec![invalid];
        assert_eq!(
            source.retarget(&target, &request).unwrap_err()[0].code,
            "retarget_calibration"
        );
    }
}
