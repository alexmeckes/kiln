use engine_assets::*;
use glam::Quat;
use std::collections::BTreeMap;

pub fn fixture() -> (RetargetSource, Vec<AssetNode>, RetargetRequest) {
    let node = |index, parent, translation, rotation, scale| {
        let local = NodeTransform {
            translation,
            rotation,
            scale,
        };
        AssetNode {
            index,
            name: format!("explicit_{index}"),
            parent,
            children: vec![],
            world_matrix: local.matrix(),
            local,
            mesh: None,
            skin: None,
            active: true,
        }
    };
    let source_rotation = Quat::from_rotation_z(0.4);
    let nodes = vec![
        node(0, None, [10., 0., 0.], Quat::IDENTITY.to_array(), [1.; 3]),
        node(
            1,
            Some(0),
            [0., 1., 0.],
            source_rotation.to_array(),
            [1.; 3],
        ),
        node(
            2,
            Some(1),
            [0., 2., 0.],
            Quat::IDENTITY.to_array(),
            [1., 2., 1.],
        ),
    ];
    let target = vec![
        node(0, None, [-7., 0., 0.], Quat::IDENTITY.to_array(), [1.; 3]),
        node(
            1,
            Some(0),
            [0., 3., 0.],
            Quat::from_rotation_y(0.8).to_array(),
            [1.; 3],
        ),
        node(
            2,
            Some(1),
            [0., 4., 0.],
            Quat::IDENTITY.to_array(),
            [2., 3., 4.],
        ),
    ];
    let clip = AnimationClip {
        morph_tracks: Vec::new(),
        index: 0,
        name: "source_motion".into(),
        duration_ticks: 4,
        tracks: vec![
            TransformTrack {
                node: 0,
                property: TransformProperty::Translation,
                samples: (0..=4)
                    .map(|tick| [10. + tick as f32, tick as f32 * 0.5, 0., 0.])
                    .collect(),
            },
            TransformTrack {
                node: 1,
                property: TransformProperty::Rotation,
                samples: (0..=4)
                    .map(|tick| {
                        (source_rotation * Quat::from_rotation_x(tick as f32 * 0.25)).to_array()
                    })
                    .collect(),
            },
            TransformTrack {
                node: 2,
                property: TransformProperty::Scale,
                samples: (0..=4)
                    .map(|tick| [1. + tick as f32 * 0.1, 2., 1., 0.])
                    .collect(),
            },
        ],
    };
    let request = RetargetRequest {
        calibration: Vec::new(),
        mapping: (0..3)
            .map(|index| RetargetMapping {
                source_node: index,
                target_node: index,
                translation: None,
            })
            .collect(),
        translation: TranslationPolicy::Rest,
        clips: BTreeMap::from([
            (
                "motion".into(),
                RetargetClipSelection {
                    source: Some("source_motion".into()),
                    looped: true,
                },
            ),
            (
                "rest".into(),
                RetargetClipSelection {
                    source: None,
                    looped: true,
                },
            ),
        ]),
    };
    (
        RetargetSource {
            nodes,
            clips: vec![clip],
        },
        target,
        request,
    )
}
