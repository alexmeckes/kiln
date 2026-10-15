#[path = "../examples/support/skeletal2d.rs"]
mod fixture;
use engine_core::*;
use serde_json::json;
#[test]
fn weighted_rig_and_graph_continue_from_paused_and_blended_saves() {
    fixture::conformance().unwrap();
}
#[test]
fn rejects_bad_bones_weights_triangles_frames_and_capacity() {
    for case in [
        "missing",
        "weight",
        "index",
        "triangle",
        "degenerate",
        "plane",
        "inverse",
        "capacity",
    ] {
        let mut s = fixture::scene(false).unwrap();
        let skin = s
            .entities
            .get_mut(fixture::OWNER)
            .unwrap()
            .components
            .get_mut(SPRITE_SKIN2D)
            .unwrap();
        match case {
            "missing" => skin["bones"][0]["entity"] = json!("76000000-0000-4000-8000-000000000099"),
            "weight" => skin["vertices"][0]["weights"] = json!([0.2, 0., 0., 0.]),
            "index" => skin["vertices"][0]["joints"][3] = json!(2),
            "triangle" => skin["triangles"][0] = json!([0, 1, 99]),
            "degenerate" => {
                skin["vertices"][1]["position"] = skin["vertices"][0]["position"].clone()
            }
            "inverse" => skin["bones"][0]["inverse_bind"][0][2] = json!(0.1),
            "capacity" => skin["vertices"] = json!(vec![skin["vertices"][0].clone(); 513]),
            "plane" => {
                s.entities
                    .get_mut(fixture::ROOT)
                    .unwrap()
                    .components
                    .get_mut("engine.transform3d@1")
                    .unwrap()["rotation"] = json!(glam::Quat::from_rotation_x(0.5).to_array())
            }
            _ => unreachable!(),
        }
        assert!(fixture::builder().unwrap().build(s, 1).is_err(), "{case}");
    }
}
#[test]
fn rest_binding_is_explicit_and_nonuniform_planar_hierarchy_stays_affine() {
    let mut s = fixture::scene(false).unwrap();
    let skin: SpriteSkin2d =
        serde_json::from_value(s.entities[fixture::OWNER].components[SPRITE_SKIN2D].clone())
            .unwrap();
    let before = skin.clone();
    s.entities
        .get_mut(fixture::RIG_ID)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["scale"] = json!([2., 1., 1.]);
    let prepared = prepare_sprite_skin2d(
        &s,
        fixture::OWNER,
        vec![fixture::ROOT.into(), fixture::TIP.into()],
        skin.vertices.clone(),
        skin.triangles.clone(),
    )
    .unwrap();
    assert_ne!(prepared.bones, before.bones);
    assert_eq!(
        s.entities[fixture::OWNER].components[SPRITE_SKIN2D],
        json!(before)
    );
    s.entities
        .get_mut(fixture::OWNER)
        .unwrap()
        .components
        .insert(SPRITE_SKIN2D.into(), json!(prepared));
    let mut e = fixture::builder().unwrap().build(s, 1).unwrap();
    e.advance(20, InputState::default()).unwrap();
    let p = e.presentation();
    let owner = p.iter().find(|p| p.id == fixture::OWNER).unwrap();
    assert!(
        deform_sprite_skin(owner.sprite_skin.as_ref().unwrap(), glam::Mat4::IDENTITY)
            .unwrap()
            .iter()
            .flatten()
            .all(|v| v.is_finite())
    );
}
