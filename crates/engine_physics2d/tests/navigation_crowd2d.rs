#[allow(dead_code)]
#[path = "../examples/support/navigation_crowd2d.rs"]
mod fixture;
#[allow(dead_code)]
#[path = "../examples/support/navigation2d.rs"]
mod navigation_base;
#[test]
fn head_on_followers_pass_and_save_exactly() {
    fixture::run().unwrap();
}
#[test]
fn forged_crowd_observations_reject_atomically() {
    use engine_physics2d::*;
    use fixture::*;
    let mut e = builder().unwrap().build(scene(), 17).unwrap();
    e.step(engine_core::InputState::default()).unwrap();
    let before = e.checkpoint().unwrap();
    let mut cp = before.clone();
    cp.scene
        .entities
        .get_mut(ACTOR)
        .unwrap()
        .components
        .get_mut(NAVIGATION_AGENT_STATE2D)
        .unwrap()["sample"]["crowd"]["owner"] = serde_json::json!(OTHER);
    cp.checksum = engine_core::canonical_hash(&(
        cp.format,
        &cp.engine,
        &cp.catalog_hash,
        &cp.scene_revision,
        cp.tick,
        cp.seed,
        &cp.scene,
        &cp.resources,
        &cp.events,
    ))
    .unwrap();
    assert!(e.restore(cp).is_err());
    assert_eq!(e.checkpoint().unwrap(), before);
}
