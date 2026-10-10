#[allow(dead_code)]
mod support;
use engine_assets::*;
use serde_json::json;
use support::Fixture;
fn morph_fixture() -> Fixture {
    let mut f = Fixture::new();
    let delta = f.floats(&[0., 0., 1., 0., 0., 2., 0., 0., 3.], 3, "VEC3");
    f.document["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION":delta}]);
    f.document["meshes"][0]["weights"] = json!([0.25]);
    f
}
#[test]
fn source_defaults_and_node_overrides_morph_before_skin_and_bounds() {
    let mut f = morph_fixture();
    f.document["nodes"][0]["weights"] = json!([0.5]);
    let asset = CharacterAsset::parse(&f.bytes()).unwrap();
    let p = &asset.primitives[0];
    assert_eq!(p.morph_weights, vec![0.5]);
    let vertices = p.morphed_vertices(&p.morph_weights).unwrap();
    assert_eq!(vertices[2].position, [0., 1., 1.5]);
    assert_eq!(asset.rest_bounds.max[2], 1.5);
    assert_eq!(p.morphed_vertices(&[0.]).unwrap(), p.vertices);
    assert_eq!(asset.inspect().morph_targets, 1);
}
#[test]
fn morph_deltas_and_weights_are_strictly_bounded() {
    for weights in [json!([]), json!([9]), json!([0, 1])] {
        let mut f = morph_fixture();
        f.document["nodes"][0]["weights"] = weights;
        assert!(CharacterAsset::parse(&f.bytes()).is_err());
    }
    let mut f = morph_fixture();
    f.document["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION":1}]);
    let asset = CharacterAsset::parse(&f.bytes()).unwrap();
    assert!(asset.primitives[0].morphed_vertices(&[f32::NAN]).is_err());
    assert!(asset.primitives[0].morphed_vertices(&[]).is_err());
}
#[test]
fn morph_linear_step_and_cubic_channels_bake_fixed_ticks() {
    for interpolation in ["LINEAR", "STEP", "CUBICSPLINE"] {
        let mut f = morph_fixture();
        let input = f.floats(&[0., 1.], 2, "SCALAR");
        let values = if interpolation == "CUBICSPLINE" {
            vec![0., 0., 1., 1., 1., 0.]
        } else {
            vec![0., 1.]
        };
        let output = f.floats(&values, values.len(), "SCALAR");
        f.document["animations"] = json!([{"name":"Face","channels":[{"sampler":0,"target":{"node":0,"path":"weights"}}],"samplers":[{"input":input,"output":output,"interpolation":interpolation}]}]);
        let asset = CharacterAsset::parse(&f.bytes()).unwrap();
        let clip = &asset.clips[0];
        assert!(clip.tracks.is_empty());
        assert_eq!(clip.morph_tracks[0].samples.len(), 61);
        assert_eq!(
            clip.morph_tracks[0].samples[30],
            vec![if interpolation == "STEP" { 0. } else { 0.5 }]
        );
        assert_eq!(clip.morph_tracks[0].samples[60], vec![1.]);
    }
}
