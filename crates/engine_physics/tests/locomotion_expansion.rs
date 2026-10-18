#[path = "../examples/support/locomotion_expansion.rs"]
mod fixture;
#[test]
fn arbitrary_gravity_and_mass_limited_push_preserve_solver_continuation() {
    fixture::run().unwrap();
}
#[test]
fn gravity_frame_rejects_misalignment_and_world_y_adapters() {
    let mut scene = fixture::scene(Some(glam::Quat::from_rotation_z(1.)), None);
    scene
        .entities
        .get_mut(fixture::PLAYER)
        .unwrap()
        .components
        .insert(
            engine_physics::CHARACTER_MOTION.into(),
            serde_json::json!({}),
        );
    assert!(fixture::builder().build(scene, 1).is_err());
    let mut scene = fixture::scene(Some(glam::Quat::from_rotation_z(1.)), None);
    scene
        .entities
        .get_mut(fixture::PLAYER)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["rotation"] = serde_json::json!([0., 0., 0., 1.]);
    assert!(fixture::builder().build(scene, 1).is_err());
}
