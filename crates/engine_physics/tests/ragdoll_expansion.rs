#[path = "../examples/support/ragdoll_expansion.rs"]
mod fixture;
#[test]
fn active_balance_recovery_and_fitting_use_real_physics_and_exact_saves() {
    fixture::run().unwrap();
}
#[test]
fn forged_balance_outputs_and_missing_recovery_bindings_are_rejected() {
    use engine_physics::*;
    let mut engine = fixture::builder().build(fixture::scene(), 3).unwrap();
    engine
        .step(engine_core::InputState {
            actions: [("fall".into(), 1.)].into(),
            ..Default::default()
        })
        .unwrap();
    let mut checkpoint = engine.checkpoint().unwrap();
    checkpoint
        .scene
        .entities
        .get_mut(fixture::RIG_ID)
        .unwrap()
        .components
        .get_mut(RAGDOLL_BALANCE_STATE)
        .unwrap()["sample"]["impulse"] = serde_json::json!([1., 0., 0.]);
    checkpoint.checksum = engine_core::canonical_hash(&(
        checkpoint.format,
        &checkpoint.engine,
        &checkpoint.catalog_hash,
        &checkpoint.scene_revision,
        checkpoint.tick,
        checkpoint.seed,
        &checkpoint.scene,
        &checkpoint.resources,
        &checkpoint.events,
    ))
    .unwrap();
    assert!(engine.restored_candidate(checkpoint).is_err());
    let mut scene = fixture::scene();
    scene
        .entities
        .get_mut(fixture::RIG_ID)
        .unwrap()
        .components
        .get_mut(RAGDOLL_RECOVERY)
        .unwrap()["face_up_clip"] = serde_json::json!("missing");
    assert!(fixture::builder().build(scene, 1).is_err());
}
