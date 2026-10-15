#[path = "../examples/support/background.rs"]
mod background;
#[test]
fn reduced_models_preserve_session_and_candidate_contracts() {
    background::run().unwrap();
}
#[test]
fn authoring_rejects_unknown_models_and_invalid_bounds() {
    let mut bundle = background::bundle();
    bundle
        .scenes
        .get_mut(background::BASE)
        .unwrap()
        .entities
        .get_mut(background::META)
        .unwrap()
        .components
        .get_mut(engine_features::background::WORLD_BACKGROUND)
        .unwrap()["regions"][background::OTHER]["model"] = serde_json::json!("missing@1");
    assert!(
        engine_runtime::session::WorldSession::from_builder(
            bundle,
            1,
            background::builder().unwrap()
        )
        .is_err()
    );
}

#[test]
fn root_metadata_can_seed_another_entry_without_layers_or_archives() {
    use engine_features::{SCENE_LAYERS, WORLD, WORLD_ARCHIVE, background::BackgroundState};
    let mut bundle = background::bundle();
    let meta = &mut bundle
        .scenes
        .get_mut(background::BASE)
        .unwrap()
        .entities
        .get_mut(background::META)
        .unwrap()
        .components;
    meta.remove(WORLD_ARCHIVE);
    meta.remove(SCENE_LAYERS);
    meta.get_mut(WORLD).unwrap()["entry_scene"] = serde_json::json!(background::OTHER);
    // Layer must remain reachable in a replacement-only graph.
    meta.get_mut(WORLD).unwrap()["scenes"]
        .as_object_mut()
        .unwrap()
        .remove(background::LAYER);
    meta.get_mut(engine_features::background::WORLD_BACKGROUND)
        .unwrap()["regions"]
        .as_object_mut()
        .unwrap()
        .remove(background::LAYER);
    bundle.scenes.remove(background::LAYER);
    let mut session = engine_runtime::session::WorldSession::from_builder(
        bundle.clone(),
        4,
        background::builder().unwrap(),
    )
    .unwrap();
    for _ in 0..3 {
        session.step(Default::default()).unwrap();
    }
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .resource::<BackgroundState>()
            .unwrap()
            .regions[background::BASE]
            .pending_ticks,
        3
    );
    session
        .prepare_transition(background::BACK, session.status().epoch)
        .unwrap();
    session.activate_pending().unwrap();
    assert_eq!(session.active().engine().tick(), 3);
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .resource::<BackgroundState>()
            .unwrap()
            .regions[background::BASE]
            .value["channels"]["stock"]["value"],
        6
    );
}

#[test]
fn failed_pure_model_quarantines_runtime_without_partial_model_publication() {
    use engine_core::{EngineBuilder, Plugin};
    use engine_features::{FeaturesPlugin, background::*};
    let mut models = BackgroundModels::default();
    models
        .register::<u32>(
            "fixture.fails@1",
            serde_json::json!({"version":1}),
            |_| Ok(()),
            |_, _| Err("model failure".into()),
        )
        .unwrap();
    let mut builder = EngineBuilder::new();
    models.install(&mut builder).unwrap();
    FeaturesPlugin.build(&mut builder).unwrap();
    let mut bundle = background::bundle();
    bundle
        .scenes
        .get_mut(background::BASE)
        .unwrap()
        .entities
        .get_mut(background::META)
        .unwrap()
        .components
        .get_mut(WORLD_BACKGROUND)
        .unwrap()["regions"][background::OTHER] =
        serde_json::json!({"model":"fixture.fails@1","period_ticks":1,"initial":0});
    let mut session =
        engine_runtime::session::WorldSession::from_builder(bundle, 1, builder).unwrap();
    let before = background::state(&session);
    assert!(session.step(Default::default()).is_err());
    assert_eq!(background::state(&session), before);
    assert!(session.step(Default::default()).is_err());
    assert!(session.save_game("fault").is_err());
}
