mod support;
use engine_assets::{CharacterAsset, TransformProperty};
use serde_json::json;
use support::Fixture;

fn error(fixture: Fixture) -> String {
    CharacterAsset::parse(&fixture.bytes()).unwrap_err()[0]
        .code
        .clone()
}
#[test]
fn mesh_local_geometry_preserves_root_transform_and_skin_identity() {
    let asset = CharacterAsset::parse(&Fixture::new().bytes()).unwrap();
    assert_eq!(asset.nodes[0].local.translation, [5., 0., 0.]);
    assert_eq!(asset.primitives[0].node, 0);
    assert_eq!(asset.primitives[0].skin, Some(0));
    assert_eq!(asset.primitives[0].vertices[0].position, [0.; 3]);
    assert_eq!(asset.skins[0].joints, vec![1, 2]);
    assert_eq!(asset.skins[0].inverse_bind_matrices.len(), 2);
    assert_eq!(asset.nodes[2].parent, Some(1));
}
#[test]
fn hierarchy_cycles_and_multiple_parents_are_rejected() {
    let mut cycle = Fixture::new();
    cycle.document["nodes"][2]["children"] = json!([1]);
    assert_eq!(error(cycle), "node_cycle");
    let mut shared = Fixture::new();
    shared.document["nodes"][0]["children"] = json!([2]);
    assert_eq!(error(shared), "node_multiple_parents");
}
#[test]
fn local_shear_is_rejected_but_composed_shear_is_preserved() {
    let mut shear = Fixture::new();
    shear.document["nodes"][0]
        .as_object_mut()
        .unwrap()
        .remove("translation");
    shear.document["nodes"][0]["matrix"] =
        json!([1, 0, 0, 0, 0.5, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
    assert_eq!(error(shear), "unsupported_local_shear");
    let mut composed = Fixture::new();
    composed.document["nodes"][1]["scale"] = json!([2, 1, 1]);
    composed.document["nodes"][2]["rotation"] = json!([0, 0, 0.38268343, 0.9238795]);
    let asset = CharacterAsset::parse(&composed.bytes()).unwrap();
    let matrix = glam::Mat4::from_cols_array_2d(&asset.nodes[2].world_matrix);
    assert!(matrix.x_axis.truncate().dot(matrix.y_axis.truncate()).abs() > 1.);
}
#[test]
fn bounded_ranges_are_checked_before_readers_allocate_or_index() {
    let mut range = Fixture::new();
    range.document["accessors"][0]["count"] = json!(u32::MAX);
    assert_eq!(error(range), "accessor_budget");
    let mut truncated = Fixture::new();
    truncated.document["accessors"][0]["byteOffset"] = json!(4);
    assert_eq!(error(truncated), "accessor_bounds");
    let mut joints = Fixture::new();
    let view = joints.document["accessors"][2]["bufferView"]
        .as_u64()
        .unwrap() as usize;
    let offset = joints.document["bufferViews"][view]["byteOffset"]
        .as_u64()
        .unwrap() as usize;
    joints.binary[offset] = 2;
    assert_eq!(error(joints), "joint_index");
}
#[test]
fn nonfinite_positions_and_zero_weights_fail_without_panicking() {
    let mut nonfinite = Fixture::new();
    nonfinite.binary[..4].copy_from_slice(&f32::NAN.to_le_bytes());
    assert_eq!(error(nonfinite), "vertex_values");
    let mut zero = Fixture::new();
    let view = zero.document["accessors"][3]["bufferView"]
        .as_u64()
        .unwrap() as usize;
    let offset = zero.document["bufferViews"][view]["byteOffset"]
        .as_u64()
        .unwrap() as usize;
    zero.binary[offset..offset + 16].fill(0);
    assert_eq!(error(zero), "vertex_values");
}
#[test]
fn skin_palette_and_unsupported_features_have_structured_errors() {
    let mut skin = Fixture::new();
    skin.document["skins"][0]["joints"] = json!([1, 1]);
    assert_eq!(error(skin), "skin_joints");
    let mut material = Fixture::new();
    material.document["materials"] = json!([{"alphaMode":"BLEND"}]);
    material.document["meshes"][0]["primitives"][0]["material"] = json!(0);
    let imported = CharacterAsset::parse(&material.bytes()).unwrap();
    assert_eq!(
        imported.primitives[0].material.alpha_mode,
        engine_assets::AlphaMode::Blend
    );
    let mut extra = Fixture::new();
    extra.document["meshes"][0]["primitives"][0]["attributes"]["JOINTS_1"] = json!(2);
    let errors = CharacterAsset::parse(&extra.bytes()).unwrap_err();
    assert_eq!(errors[0].code, "unsupported_vertex_attribute");
    assert!(errors[0].path.contains("/attributes"));
}
#[test]
fn step_linear_and_cubic_channels_are_sampled_at_exact_ticks() {
    for interpolation in ["STEP", "LINEAR", "CUBICSPLINE"] {
        let mut fixture = Fixture::new();
        let values = if interpolation == "CUBICSPLINE" {
            vec![
                0., 0., 0., 0., 1., 0., 0., 0., 0., 0., 0., 0., 0., 3., 0., 0., 0., 0.,
            ]
        } else {
            vec![0., 1., 0., 0., 3., 0.]
        };
        fixture.animation(interpolation, "translation", &[0., 1.], &values);
        let asset = CharacterAsset::parse(&fixture.bytes()).unwrap();
        let track = &asset.clips[0].tracks[0];
        assert_eq!(track.property, TransformProperty::Translation);
        assert_eq!(asset.clips[0].duration_ticks, 60);
        assert_eq!(track.samples[0], [0., 1., 0., 0.]);
        assert_eq!(track.samples[60], [0., 3., 0., 0.]);
        let expected = match interpolation {
            "STEP" => 1.,
            "LINEAR" => 1.5,
            _ => 1.3125,
        };
        assert_eq!(track.samples[15][1], expected);
    }
}
#[test]
fn rotation_uses_shortest_arc_and_cubic_zero_quaternion_is_rejected() {
    let mut linear = Fixture::new();
    linear.animation(
        "LINEAR",
        "rotation",
        &[0., 1.],
        &[0., 0., 0., 1., 0., 0., -1., 0.],
    );
    let asset = CharacterAsset::parse(&linear.bytes()).unwrap();
    let q = glam::Quat::from_array(asset.clips[0].tracks[0].samples[30]);
    assert!((q.length_squared() - 1.).abs() < 1e-6);
    assert!((q.z.abs() - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
    let mut cubic = Fixture::new();
    cubic.animation(
        "CUBICSPLINE",
        "rotation",
        &[0., 1.],
        &[
            0., 0., 0., 0., 0., 0., 0., 1., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., -1., 0.,
            0., 0., 0.,
        ],
    );
    assert_eq!(error(cubic), "animation_zero_quaternion");
}
#[test]
fn duplicate_times_and_large_bakes_are_rejected() {
    let mut duplicate = Fixture::new();
    duplicate.animation(
        "LINEAR",
        "translation",
        &[0., 0.],
        &[0., 0., 0., 1., 1., 1.],
    );
    assert_eq!(error(duplicate), "animation_times");
    let mut overlong = Fixture::new();
    let overlong_secs = (engine_assets::MAX_CLIP_TICKS as f32 / 60.0) + 1.0;
    overlong.animation(
        "LINEAR",
        "translation",
        &[0., overlong_secs],
        &[0., 0., 0., 1., 1., 1.],
    );
    assert_eq!(error(overlong), "animation_times");
}

#[test]
fn malformed_accessor_shapes_return_diagnostics_instead_of_reader_panics() {
    for (accessor, shape) in [(0, "VEC2"), (1, "VEC4"), (2, "SCALAR"), (3, "VEC3")] {
        let mut fixture = Fixture::new();
        fixture.document["accessors"][accessor]["type"] = json!(shape);
        assert!(CharacterAsset::parse(&fixture.bytes()).is_err());
    }
}
