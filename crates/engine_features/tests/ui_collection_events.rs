use engine_core::{Engine, EngineBuilder, InputState};
use engine_features::*;
use serde_json::json;
const OWNER: &str = "c1000000-0000-4000-8000-000000000001";
fn admitted() -> Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let scene = serde_json::from_value(json!({"schema_version":1,"id":"c1000000-0000-4000-8000-000000000000","label":"Activation frame validation","entities":{
        OWNER:{"label":"Collection","parent":null,"components":{UI:{"rect":[0,0,160,64]},UI_WIDGET:{"control":{"kind":"collection","collection":{
            "items":[{"id":"first","label":"First"}],"columns":1,"row_height":32,"max_selected":0,
            "presentation":{"buttons":[{"id":"buy","width":40,"inset":[0,0,0,0]}],"items":{"first":{"buttons":{"buy":{"label":"Buy"}}}}}
        }}}}}
    }})).unwrap();
    let mut engine = builder.build(scene, 1).unwrap();
    let widget = engine.world().get::<UiWidget>(OWNER).unwrap();
    let UiWidgetKind::Collection { collection } = &widget.control else {
        unreachable!()
    };
    let activation = UiCollectionActivation {
        owner_generation: engine.world().entity_lifetime(OWNER).unwrap().generation,
        source: collection.source(),
        item: "first".into(),
        button: "buy".into(),
    };
    engine
        .step(InputState {
            messages: vec![ui_collection_activation_message(OWNER, activation).unwrap()],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        engine
            .world()
            .resource::<UiCollectionEvents>()
            .unwrap()
            .events
            .len(),
        1
    );
    engine
}
#[test]
fn forged_activation_frames_fail_restore_without_publishing_candidate_state() {
    let mut engine = admitted();
    let saved = engine.checkpoint().unwrap();
    for case in [
        "future",
        "count",
        "owner",
        "owner_short",
        "owner_upper",
        "generation",
        "source",
        "item",
        "button",
    ] {
        let mut raw = serde_json::to_value(&saved).unwrap();
        let frame = &mut raw["resources"][UI_COLLECTION_EVENTS];
        match case {
            "future" => frame["tick"] = json!(engine.world().tick() + 1),
            "count" => frame["events"] = json!(vec![frame["events"][0].clone(); 33]),
            "owner" => frame["events"][0]["owner"] = json!("invalid-owner"),
            "owner_short" => frame["events"][0]["owner"] = json!(OWNER.replace('-', "")),
            "owner_upper" => frame["events"][0]["owner"] = json!(OWNER.to_ascii_uppercase()),
            "generation" => {
                frame["events"][0]["owner_generation"] = json!(engine_core::MAX_TICK + 1)
            }
            "source" => frame["events"][0]["source"] = json!("A".repeat(64)),
            "item" => frame["events"][0]["item"] = json!("bad\nitem"),
            "button" => frame["events"][0]["button"] = json!("BadButton"),
            _ => unreachable!(),
        }
        let mut forged: engine_core::Checkpoint = serde_json::from_value(raw).unwrap();
        forged.checksum = engine_core::canonical_hash(&(
            forged.format,
            &forged.engine,
            &forged.catalog_hash,
            &forged.scene_revision,
            forged.tick,
            forged.seed,
            &forged.scene,
            &forged.resources,
            &forged.events,
        ))
        .unwrap();
        let error = engine.restore(forged).unwrap_err();
        assert!(
            !error.to_ascii_lowercase().contains("checksum"),
            "{case}: {error}"
        );
        assert_eq!(engine.checkpoint().unwrap(), saved, "{case}");
    }
}
#[test]
fn admitted_frame_restores_after_its_owner_is_removed_without_resampling() {
    let engine = admitted();
    let engine = engine
        .edited_candidate(|world| {
            world.despawn(OWNER)?;
            Ok(())
        })
        .unwrap();
    let saved = engine.checkpoint().unwrap();
    let mut restored = admitted();
    restored.restore(saved.clone()).unwrap();
    assert_eq!(restored.checkpoint().unwrap(), saved);
    assert_eq!(
        restored
            .world()
            .resource::<UiCollectionEvents>()
            .unwrap()
            .events[0]
            .item,
        "first"
    );
}

#[test]
fn presentation_membership_preserves_other_button_rectangles_and_structural_source() {
    let mut collection: UiCollection = serde_json::from_value(json!({
        "items":[{"id":"first","label":"First"}],"columns":1,"row_height":32,"max_selected":0,
        "presentation":{"buttons":[{"id":"buy","width":40,"inset":[0,0,0,0]},{"id":"info","width":30,"inset":[1,2,1,2]}],"items":{"first":{"buttons":{"buy":{"label":"Buy"},"info":{"label":"Info"}}}}}
    })).unwrap();
    let value = collection.initial_value();
    let before = collection.view(&value, [160., 64.]).unwrap();
    collection
        .presentation
        .as_mut()
        .unwrap()
        .items
        .get_mut("first")
        .unwrap()
        .buttons
        .remove("buy");
    assert_eq!(collection.source(), value.source);
    let after = collection.view(&value, [160., 64.]).unwrap();
    assert_eq!(after.cells[0].buttons.len(), 1);
    assert_eq!(after.cells[0].buttons[0].id, "info");
    assert_eq!(
        after.cells[0].buttons[0].rect,
        before.cells[0].buttons[1].rect
    );
}
