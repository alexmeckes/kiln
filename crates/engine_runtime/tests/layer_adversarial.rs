//! Coordinator ownership survives valid checksum recomputation; a checksum is
//! an integrity observation, not permission to change layer or clock authority.
#[allow(dead_code)]
#[path = "../examples/support/layers.rs"]
mod fixture;
use engine_core::{InputState, Transform, canonical_hash};
use engine_features::{PERSISTENT_ENTITY, SCENE_ORIGIN, layer_entity_id};
use engine_runtime::session::{SessionSave, WorldSession};
use fixture::*;
use serde_json::json;

fn resign(save: &mut SessionSave) {
    let checkpoint = &mut save.checkpoint;
    checkpoint.checksum = canonical_hash(&(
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
    save.checksum = canonical_hash(&(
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
}

#[test]
fn separate_base_scenes_cannot_silently_merge_persistent_groups_with_reused_local_ids() {
    let mut source = bundle();
    source.scenes.get_mut(OTHER).unwrap().entities.insert(
        FOCUS.into(),
        entity(
            "Unrelated persistent focus in another scene",
            json!({"engine.transform3d@1":Transform::default(),PERSISTENT_ENTITY:{}}),
        ),
    );
    assert!(WorldSession::from_builder(source, 1, builder().unwrap()).is_err());
}

#[test]
fn composed_world_rejects_resigned_save_with_divergent_session_and_engine_clocks() {
    let source = bundle();
    let mut session = WorldSession::from_builder(source.clone(), 2, builder().unwrap()).unwrap();
    session.step(InputState::default()).unwrap();
    let before = session.snapshot().unwrap();
    let mut save = session.save_game("clock authority").unwrap();
    save.session_tick += 1;
    resign(&mut save);
    assert!(session.load_game(save.clone()).is_err());
    assert_eq!(session.snapshot().unwrap(), before);
    assert!(WorldSession::from_builder_save(source, save, builder().unwrap()).is_err());
}

#[test]
fn loaded_entity_cannot_escape_unload_by_removing_its_coordinator_origin() {
    let source = bundle();
    let mut session = WorldSession::from_builder(source.clone(), 3, builder().unwrap()).unwrap();
    session.prepare_layers(request(true), 0).unwrap();
    session.activate_pending().unwrap();
    let before = session.snapshot().unwrap();
    let mut save = session.save_game("layer ownership").unwrap();
    save.checkpoint
        .scene
        .entities
        .get_mut(&layer_entity_id(LAYER, FLOOR))
        .unwrap()
        .components
        .remove(SCENE_ORIGIN);
    resign(&mut save);
    assert!(session.load_game(save.clone()).is_err());
    assert_eq!(session.snapshot().unwrap(), before);
    assert!(WorldSession::from_builder_save(source, save, builder().unwrap()).is_err());
}
