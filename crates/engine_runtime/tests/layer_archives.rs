#[allow(dead_code)]
#[path = "../examples/support/layer_archives.rs"]
mod fixture;
use engine_core::InputState;
use engine_features::*;
use engine_runtime::session::WorldSession;
use fixture::*;
use serde_json::json;

#[test]
fn ordinary_entities_deletions_descendants_clocks_and_base_scope_continue() {
    run().unwrap();
}
#[test]
fn budget_rejection_and_cancel_leave_live_state_and_archives_unchanged() {
    let mut source = bundle();
    source
        .scenes
        .get_mut(BASE)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .get_mut(WORLD_LAYER_ARCHIVE)
        .unwrap()["max_bytes"] = json!(1);
    let mut session = WorldSession::from_builder(source, 17, builder().unwrap()).unwrap();
    load(&mut session, true).unwrap();
    let before = session.snapshot().unwrap();
    assert!(
        session
            .prepare_layers(layers::request(false), session.status().epoch)
            .is_err()
    );
    assert_eq!(session.snapshot().unwrap(), before);
    session.cancel(session.status().epoch).unwrap();
    assert_eq!(session.snapshot().unwrap(), before);
    session.step(InputState::default()).unwrap();
}
#[test]
fn initial_load_on_travel_restores_retained_ordinary_state() {
    let mut source = bundle();
    source
        .scenes
        .get_mut(BASE)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .get_mut(SCENE_LAYERS)
        .unwrap()["layers"][LAYER]["initially_loaded"] = json!(true);
    let mut session = WorldSession::from_builder(source, 17, builder().unwrap()).unwrap();
    session
        .step(InputState {
            actions: std::collections::BTreeMap::from([("edit".into(), 1.)]),
            ..InputState::default()
        })
        .unwrap();
    travel(&mut session, OUT).unwrap();
    travel(&mut session, BACK).unwrap();
    let scene = session.snapshot().unwrap().active.scene;
    assert!(scene.entities.contains_key(SPAWN));
    assert!(!scene.entities.contains_key(&layer_entity_id(LAYER, CHILD)));
    assert_eq!(
        scene.entities[&layer_entity_id(LAYER, DOOR)].components["engine.transform3d@1"]["translation"]
            [0],
        json!(42.)
    );
}

fn digest(save: &mut engine_runtime::session::SessionSave) {
    let legacy = engine_core::canonical_hash(&(
        &save.format,
        save.version,
        &save.label,
        &save.world_id,
        &save.world_revision,
        &save.active_scene,
        save.session_tick,
        save.transition_sequence,
        &save.checkpoint,
    ))
    .unwrap();
    let base = if save.archives.is_empty() {
        legacy
    } else {
        engine_core::canonical_hash(&(legacy, &save.archives)).unwrap()
    };
    save.checksum = engine_core::canonical_hash(&(base, &save.layer_archives)).unwrap();
}
#[test]
fn rehashed_dormant_identity_and_clock_forgeries_reject_atomically() {
    let mut session = WorldSession::from_builder(bundle(), 17, builder().unwrap()).unwrap();
    load(&mut session, true).unwrap();
    session.step(InputState::default()).unwrap();
    load(&mut session, false).unwrap();
    let original = session.save_game("original").unwrap();
    let before = session.snapshot().unwrap();
    assert_eq!(session.state_hash().unwrap(), before.state_hash);
    for kind in 0..3 {
        let mut save = original.clone();
        let record = save
            .layer_archives
            .get_mut(BASE)
            .unwrap()
            .get_mut(LAYER)
            .unwrap();
        match kind {
            0 => record.session_tick += 1,
            1 => record.transition_sequence += 1,
            _ => {
                let record = save
                    .layer_archives
                    .get_mut(BASE)
                    .unwrap()
                    .remove(LAYER)
                    .unwrap();
                save.layer_archives
                    .get_mut(BASE)
                    .unwrap()
                    .insert(layers::OTHER.into(), record);
            }
        }
        digest(&mut save);
        assert!(session.load_game(save).is_err());
        assert_eq!(session.snapshot().unwrap(), before);
    }
}
#[test]
fn layer_retention_coexists_with_complete_base_archives() {
    let mut source = bundle();
    source
        .scenes
        .get_mut(BASE)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .insert(WORLD_ARCHIVE.into(), json!({"scenes":[BASE,layers::OTHER]}));
    let mut session = WorldSession::from_builder(source.clone(), 17, builder().unwrap()).unwrap();
    let before = session.snapshot().unwrap();
    let ticket = session
        .prepare_layers(layers::request(true), session.status().epoch)
        .unwrap();
    assert_eq!(ticket.source_state_hash, before.active.state_hash);
    assert_eq!(session.state_hash().unwrap(), before.state_hash);
    session.activate_pending().unwrap();
    session
        .step(InputState {
            actions: std::collections::BTreeMap::from([("edit".into(), 1.)]),
            ..InputState::default()
        })
        .unwrap();
    // Give the tick and transition counters distinct values to check field order.
    session.step(InputState::default()).unwrap();
    travel(&mut session, OUT).unwrap();
    // Pin the original wire order independently of the shared session hash helper.
    let dormant = session.snapshot().unwrap();
    assert!(!dormant.archives.is_empty() && !dormant.layer_archives.is_empty());
    let active = engine_core::canonical_hash(&(
        &dormant.world_id,
        &dormant.world_revision,
        &dormant.active_scene,
        dormant.session_tick,
        dormant.transition_sequence,
        &dormant.active.state_hash,
    ))
    .unwrap();
    let base = engine_core::canonical_hash(&(active, &dormant.archives)).unwrap();
    let expected = engine_core::canonical_hash(&(base, &dormant.layer_archives)).unwrap();
    assert_eq!(dormant.state_hash, expected);
    assert_eq!(session.state_hash().unwrap(), expected);
    let save = session.save_game("both").unwrap();
    let mut restored = WorldSession::from_builder_save(source, save, builder().unwrap()).unwrap();
    assert_eq!(restored.state_hash().unwrap(), expected);
    for current in [&mut session, &mut restored] {
        travel(current, BACK).unwrap();
        assert!(current.loaded_layers().contains(LAYER));
        load(current, false).unwrap();
        load(current, true).unwrap();
    }
    assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
}
