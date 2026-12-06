#[path = "../test_support/campaign.rs"]
mod support;
use engine_runtime::session::WorldSession;
use game::campaign::{CampaignRole, CampaignState, Mission, Progression};
use serde_json::json;

#[test]
fn standalone_mission_cannot_capture_an_unreachable_dispatch_save() {
    let builder = game::build().unwrap();
    let scene = support::scene::load(&builder, "main");
    let engine = builder.build(scene, 17).unwrap();
    let error = engine.capture_progress("Standalone mission").unwrap_err();
    assert_eq!(error.code, "progress_capture");
    assert!(error.message.contains("open its hub scene"));
}

#[test]
fn upgraded_progress_enters_current_dispatch_before_ui_startup() {
    let source = support::bundle();
    let builder = game::build().unwrap();
    let active = WorldSession::from_builder(source.clone(), 17, builder.clone()).unwrap();
    let original = active.snapshot().unwrap();
    let mut legacy = active.capture_progress("Older release").unwrap();
    legacy.schema_version = 1;
    legacy.data = json!({"completed":["district"]});
    legacy.checksum = legacy.digest().unwrap();
    let prepared = builder.prepare_progress(&legacy).unwrap();
    let resumed = WorldSession::from_builder_progress(
        source.clone(),
        legacy.clone(),
        builder.clone(),
        &prepared.preparation_hash,
    )
    .unwrap();
    assert_eq!(resumed.snapshot().unwrap().session_tick, 0);
    let world = resumed.active().engine().world();
    assert_eq!(
        game::campaign::settings(world).unwrap().role,
        CampaignRole::Hub
    );
    assert!(
        world
            .resource::<Progression>()
            .unwrap()
            .completed(Mission::District)
    );
    assert!(
        world
            .resource::<CampaignState>()
            .unwrap()
            .progress
            .contains("ONLINE")
    );
    assert_eq!(active.snapshot().unwrap(), original);

    // A valid authored world can change its entry, but a dispatch save must not
    // silently become a mission spawn just because the engine can build it.
    let mut changed = source;
    let mission = changed
        .scenes
        .values()
        .find(|scene| {
            scene.entities.values().any(|entity| {
                entity
                    .components
                    .get(game::campaign::SETTINGS)
                    .is_some_and(|value| value["mission"] == "district")
            })
        })
        .unwrap()
        .id
        .clone();
    for entity in changed
        .scenes
        .get_mut(&changed.root_scene)
        .unwrap()
        .entities
        .values_mut()
    {
        if let Some(definition) = entity.components.get_mut(engine_features::WORLD) {
            definition["entry_scene"] = json!(mission);
        }
    }
    let error =
        WorldSession::from_builder_progress(changed, legacy, builder, &prepared.preparation_hash)
            .err()
            .unwrap();
    assert!(error.to_string().contains("dispatch checkpoint"));
    assert_eq!(active.snapshot().unwrap(), original);
}
