use engine_assets::NodeTransform;
use engine_assets::moldpack::{
    Clip, ClipBlendLayer, Frame, MoldPackAnimBlender, MoldPackBoneSockets, MoldPackPoseEvaluator,
    PackBone, PackSkin, PackSocket, Pose, PoseKey,
};
use glam::{Mat4, Quat, Vec3};
use std::collections::BTreeMap;

fn rot_z_row_major(angle: f32) -> [[f32; 3]; 3] {
    let c = libm::cosf(angle);
    let s = libm::sinf(angle);
    [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
}

fn identity_rot() -> [[f32; 3]; 3] {
    [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
}

fn make_test_skin() -> PackSkin {
    // 4-bone arm chain: root (0,0,0) -> spine (0,1,0) -> arm_r (0.5,0.4,0) -> hand_r (0.6,0,0)
    let rest_translations = [
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.5, 0.4, 0.0],
        [0.6, 0.0, 0.0],
    ];
    let parents: [Option<u32>; 4] = [None, Some(0), Some(1), Some(2)];
    let names = ["root", "spine", "arm_r", "hand_r"];

    let mut world = Vec::new();
    let mut bones = Vec::new();
    for i in 0..4 {
        let local = Mat4::from_translation(Vec3::from_array(rest_translations[i]));
        let w = match parents[i] {
            Some(p) => world[p as usize] * local,
            None => local,
        };
        world.push(w);
        bones.push(PackBone {
            index: i as u32,
            name: names[i].into(),
            parent: parents[i],
            rest_translation: rest_translations[i],
            rest_rotation: identity_rot(),
            inverse_bind_matrix: w.inverse().to_cols_array(),
        });
    }

    let rest_frames = || {
        rest_translations
            .iter()
            .map(|&t| Frame {
                translation: t,
                rotation: identity_rot(),
            })
            .collect::<Vec<_>>()
    };

    let mut walk_mid = rest_frames();
    walk_mid[2].rotation = rot_z_row_major(0.4);
    walk_mid[0].translation = [0.0, 0.1, 0.0];

    let mut attack_peak = rest_frames();
    attack_peak[1].rotation = rot_z_row_major(0.35);
    attack_peak[2].rotation = rot_z_row_major(1.2);
    attack_peak[3].rotation = rot_z_row_major(0.5);

    let idle_clip = Clip {
        name: "idle".into(),
        keys: vec![
            PoseKey {
                time: 0.0,
                pose: Pose {
                    local_transforms: rest_frames(),
                    morph_weights: BTreeMap::from([("brow".into(), 0.0)]),
                },
            },
            PoseKey {
                time: 1.0,
                pose: Pose {
                    local_transforms: rest_frames(),
                    morph_weights: BTreeMap::from([("brow".into(), 0.2)]),
                },
            },
        ],
        events: Vec::new(),
    };

    let walk_clip = Clip {
        name: "walk".into(),
        keys: vec![
            PoseKey {
                time: 0.0,
                pose: Pose {
                    local_transforms: rest_frames(),
                    morph_weights: BTreeMap::from([("brow".into(), 0.1)]),
                },
            },
            PoseKey {
                time: 0.5,
                pose: Pose {
                    local_transforms: walk_mid,
                    morph_weights: BTreeMap::from([("brow".into(), 0.5)]),
                },
            },
            PoseKey {
                time: 1.0,
                pose: Pose {
                    local_transforms: rest_frames(),
                    morph_weights: BTreeMap::from([("brow".into(), 0.1)]),
                },
            },
        ],
        events: Vec::new(),
    };

    let attack_clip = Clip {
        name: "attack".into(),
        keys: vec![
            PoseKey {
                time: 0.0,
                pose: Pose {
                    local_transforms: rest_frames(),
                    morph_weights: BTreeMap::from([("brow".into(), 0.0)]),
                },
            },
            PoseKey {
                time: 0.5,
                pose: Pose {
                    local_transforms: attack_peak,
                    morph_weights: BTreeMap::from([("brow".into(), 1.0)]),
                },
            },
            PoseKey {
                time: 1.0,
                pose: Pose {
                    local_transforms: rest_frames(),
                    morph_weights: BTreeMap::from([("brow".into(), 0.0)]),
                },
            },
        ],
        events: Vec::new(),
    };

    PackSkin {
        bones,
        joints: Vec::new(),
        weights: Vec::new(),
        morph_targets: Vec::new(),
        clips: vec![idle_clip, walk_clip, attack_clip],
        ragdoll_capsules: Vec::new(),
        sockets: vec![PackSocket {
            name: "weapon_grip".into(),
            bone_index: 3,
            bone_name: "hand_r".into(),
            local_translation: [0.0, 0.15, 0.0],
            local_rotation_quat: [0.0, 0.0, 0.0, 1.0],
        }],
    }
}

#[test]
fn moldpack_pose_evaluator_hierarchy_skin_palette_and_clip_sampling() {
    let skin = make_test_skin();
    let eval = MoldPackPoseEvaluator::from_pack_skin(&skin).expect("skin validates");
    assert_eq!(eval.bone_count(), 4);
    assert_eq!(eval.bone_index("hand_r"), Some(3));
    assert_eq!(eval.clip_names(), vec!["attack", "idle", "walk"]);

    // Rest pose skinning matrices must be identity (`bone_world * inverse_bind == I`).
    let rest = eval.evaluate_rest();
    for (i, skin_mat) in rest.skin_matrices.iter().enumerate() {
        let m = Mat4::from_cols_array_2d(skin_mat);
        assert!(
            m.abs_diff_eq(Mat4::IDENTITY, 1e-5),
            "rest skin matrix {i} must equal identity"
        );
    }

    // Rest hand_r world position = (0 + 0 + 0.5 + 0.6, 0 + 1.0 + 0.4 + 0, 0) = (1.1, 1.4, 0.0).
    let hand_rest = Mat4::from_cols_array_2d(&rest.world_matrices[3]);
    let hand_pos = hand_rest.transform_point3(Vec3::ZERO);
    assert!((hand_pos - Vec3::new(1.1, 1.4, 0.0)).length() < 1e-5);

    // Sample attack at t=0.5 (peak swing) vs t=0.0: hand_r moves strongly upward/left!
    let t0 = eval.evaluate_clip("attack", 0.0, true).unwrap();
    let t_half = eval.evaluate_clip("attack", 0.5, true).unwrap();
    let t_wrap = eval.evaluate_clip("attack", 1.5, true).unwrap();
    assert_eq!(
        t_half, t_wrap,
        "looping wrap at t=1.5 must match t=0.5 bit-for-bit"
    );

    let p0 = Mat4::from_cols_array_2d(&t0.world_matrices[3]).transform_point3(Vec3::ZERO);
    let p_half = Mat4::from_cols_array_2d(&t_half.world_matrices[3]).transform_point3(Vec3::ZERO);
    assert!(
        (p_half - p0).length() > 0.5,
        "attack peak must move hand_r substantially: p0={p0:?}, p_half={p_half:?}"
    );
}

#[test]
fn moldpack_anim_blender_multi_clip_and_stateful_crossfade() {
    let eval = MoldPackPoseEvaluator::from_pack_skin(&make_test_skin()).unwrap();
    let mut blender = MoldPackAnimBlender::new(eval.clone());

    let idle_pose = eval.evaluate_clip("idle", 0.5, true).unwrap();
    let attack_pose = eval.evaluate_clip("attack", 0.5, true).unwrap();
    let blended = blender
        .blend_clips(&[
            ClipBlendLayer {
                clip_name: "idle".into(),
                time_sec: 0.5,
                weight: 0.25,
                looping: true,
            },
            ClipBlendLayer {
                clip_name: "walk".into(),
                time_sec: 0.5,
                weight: 0.25,
                looping: true,
            },
            ClipBlendLayer {
                clip_name: "attack".into(),
                time_sec: 0.5,
                weight: 0.5,
                looping: true,
            },
        ])
        .unwrap();

    let p_idle =
        Mat4::from_cols_array_2d(&idle_pose.world_matrices[3]).transform_point3(Vec3::ZERO);
    let p_attack =
        Mat4::from_cols_array_2d(&attack_pose.world_matrices[3]).transform_point3(Vec3::ZERO);
    let p_blend = Mat4::from_cols_array_2d(&blended.world_matrices[3]).transform_point3(Vec3::ZERO);
    assert!((p_blend - p_idle).length() > 0.2);
    assert!((p_blend - p_attack).length() > 0.1);
    assert!(blended.morph_weights["brow"] > 0.5 && blended.morph_weights["brow"] < 0.8);

    // Stateful crossfade: idle -> attack over 0.4s.
    blender.set_clip("idle", true).unwrap();
    blender.advance(0.1).unwrap();
    blender.transition_to("attack", 0.4, true).unwrap();
    assert!(blender.is_transitioning());
    blender.advance(0.2).unwrap();
    assert!(blender.is_transitioning());
    let mid_xf = blender.evaluate().unwrap();
    blender.advance(0.25).unwrap();
    assert!(!blender.is_transitioning());
    let post_xf = blender.evaluate().unwrap();
    assert_ne!(mid_xf.world_matrices[3], post_xf.world_matrices[3]);
}

#[test]
fn moldpack_bone_sockets_track_animated_bones_and_authored_sockets() {
    let eval = MoldPackPoseEvaluator::from_pack_skin(&make_test_skin()).unwrap();
    let mut sockets = MoldPackBoneSockets::new();
    let sword_offset = NodeTransform {
        translation: [0.0, 0.3, 0.0],
        rotation: Quat::IDENTITY.to_array(),
        scale: [1.0, 1.0, 1.0],
    };
    sockets
        .attach_to_bone_socket(
            "hero-1",
            "right_sword",
            "hand_r",
            sword_offset.clone(),
            "sword_hash",
        )
        .unwrap();
    sockets
        .attach_to_bone_socket(
            "hero-1",
            "grip_blade",
            "weapon_grip",
            NodeTransform {
                translation: [0.0, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            },
            "blade_hash",
        )
        .unwrap();

    let owner_world = Mat4::from_translation(Vec3::new(2.0, 0.0, -3.0)).to_cols_array_2d();
    let pose_rest = eval.evaluate_clip("attack", 0.0, true).unwrap();
    let pose_peak = eval.evaluate_clip("attack", 0.5, true).unwrap();

    let res_rest = sockets.resolve_owner_attachments("hero-1", &eval, &pose_rest, owner_world);
    let res_peak = sockets.resolve_owner_attachments("hero-1", &eval, &pose_peak, owner_world);
    assert_eq!(res_rest.len(), 2);
    assert_eq!(res_peak.len(), 2);

    // Ordered deterministically by attachment_id: "grip_blade" then "right_sword".
    assert_eq!(res_rest[0].attachment_id, "grip_blade");
    assert_eq!(res_rest[1].attachment_id, "right_sword");
    // Authored weapon_grip socket includes local_translation [0, 0.15, 0] above hand_r (1.1, 1.4, 0) + owner (2, 0, -3).
    assert!(
        (Vec3::from_array(res_rest[0].translation) - Vec3::new(3.1, 1.55, -3.0)).length() < 1e-4
    );
    // Direct hand_r attachment includes sword_offset [0, 0.3, 0].
    assert!(
        (Vec3::from_array(res_rest[1].translation) - Vec3::new(3.1, 1.7, -3.0)).length() < 1e-4
    );
    // At attack peak, both attachments moved dramatically with the animated bone!
    assert!(
        (Vec3::from_array(res_peak[0].translation) - Vec3::from_array(res_rest[0].translation))
            .length()
            > 0.5
    );
    assert!(
        (Vec3::from_array(res_peak[1].translation) - Vec3::from_array(res_rest[1].translation))
            .length()
            > 0.5
    );
}

#[test]
fn moldpack_skin_rejects_cyclic_bones_and_nonfinite_transforms() {
    let mut bad_skin = make_test_skin();
    bad_skin.bones[0].parent = Some(1);
    bad_skin.bones[1].parent = Some(0);
    let err = MoldPackPoseEvaluator::from_pack_skin(&bad_skin)
        .expect_err("cyclic bone hierarchy must be rejected");
    assert!(err.contains("cycle"));

    let mut sockets = MoldPackBoneSockets::new();
    let err = sockets
        .attach_to_bone_socket(
            "hero-1",
            "bad",
            "hand_r",
            NodeTransform {
                translation: [f32::NAN, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            },
            "asset",
        )
        .expect_err("non-finite offset must be rejected");
    assert!(err.contains("non-finite"));
}
