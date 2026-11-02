use engine_core::EngineBuilder;
use engine_features::*;
use serde_json::json;
const ID: &str = "c1000000-0000-4000-8000-000000000001";
fn scene() -> engine_model::Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"c1000000-0000-4000-8000-000000000000","label":"Cells","entities":{
        ID:{"label":"Cells","parent":null,"components":{UI:{"rect":[0,0,160,64]},UI_WIDGET:{"control":{"kind":"collection","collection":{
            "items":[{"id":"first","label":"First"},{"id":"second","label":"Second"},{"id":"last","label":"Last"}],"columns":1,"row_height":32,"max_selected":1,
            "presentation":{"items":{"first":{"secondary":"Detail","badge":"×2"},"last":{"image":{"texture":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":[2,2],"source":[0,0,2,2]}}},"style":{"pressed":{"background":[1,0,0,1]},"focused":{"border_width":2}}}
        }}}}}
    }})).unwrap()
}
fn build(scene: engine_model::Scene) -> Result<engine_core::Engine, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin)?;
    b.build(scene, 1)
}
#[test]
fn dormant_images_are_declared_and_rich_projection_is_bounded_and_read_only() {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    let refs = b
        .model_registry()
        .entity_asset_references(&scene().entities[ID])
        .unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].asset_id, "a".repeat(64));
    let e = build(scene()).unwrap();
    let saved = e.checkpoint().unwrap();
    let r = resolve_world_ui_layout(
        e.world(),
        &UiLayoutRequest {
            device: None,
            viewport: [160., 64.],
            scroll: Default::default(),
        },
    )
    .unwrap();
    let view = r.elements[ID].collection.as_ref().unwrap();
    assert_eq!(view.cells.len(), 2);
    assert_eq!(view.images.len(), 1);
    assert_eq!(view.cells[0].presentation.as_ref().unwrap().texts.len(), 3);
    assert_eq!(view.cells[1].presentation.as_ref().unwrap().texts.len(), 1);
    assert_eq!(e.checkpoint().unwrap(), saved);
    assert_eq!(ui_texture_ids(e.world()), ["a".repeat(64)]);
}
#[test]
fn malformed_metadata_and_conflicting_dormant_images_reject() {
    for patch in [
        json!({"absent":{"badge":"x"}}),
        json!({"first":{"badge":"x".repeat(33)}}),
        json!({"first":{"image":{"texture":"a".repeat(64),"size":[2,2],"source":[0,0,3,2]}}}),
        json!({"first":{"image":{"texture":"a".repeat(64),"size":[3,2],"source":[0,0,2,2]}},"last":{"image":{"texture":"a".repeat(64),"size":[2,2],"source":[0,0,2,2]}}}),
    ] {
        let mut s = scene();
        s.entities
            .get_mut(ID)
            .unwrap()
            .components
            .get_mut(UI_WIDGET)
            .unwrap()["control"]["collection"]["presentation"]["items"] = patch;
        assert!(build(s).is_err());
    }
}
#[test]
fn source_replacement_prunes_removed_visuals_and_preserves_saved_identity() {
    let e = build(scene()).unwrap();
    let widget = e.world().get::<UiWidget>(ID).unwrap();
    let state = e.world().get::<UiWidgetState>(ID).unwrap();
    let UiWidgetKind::Collection { collection } = &widget.control else {
        panic!()
    };
    let mut items = collection.items.clone();
    items.pop();
    let (next, value) = replace_ui_collection_items(widget, state, items, 0).unwrap();
    let UiWidgetKind::Collection { collection: next } = &next.control else {
        panic!()
    };
    assert!(next.image_declarations().unwrap().is_empty());
    assert_eq!(next.presentation.as_ref().unwrap().items.len(), 1);
    assert_ne!(state.value, value.value);
    let mut changed = collection.clone();
    changed
        .presentation
        .as_mut()
        .unwrap()
        .items
        .get_mut("first")
        .unwrap()
        .badge = "×3".into();
    let (_, changed_state) = replace_ui_collection(widget, state, changed, 0).unwrap();
    assert_eq!(changed_state.revision, state.revision + 1);
}

#[test]
fn collection_images_share_the_full_ui_dimension_and_byte_budget() {
    for (texture, size) in [("a".repeat(64), [3, 2]), ("b".repeat(64), [2048, 2048])] {
        let mut s = scene();
        s.entities.insert("c1000000-0000-4000-8000-000000000002".into(),serde_json::from_value(json!({"label":"Other image","parent":null,"components":{UI:{"rect":[0,0,10,10]},UI_IMAGE:{"texture":texture,"size":size,"source":[0,0,1,1]}}})).unwrap());
        if texture.starts_with('b') {
            let items = &mut s
                .entities
                .get_mut(ID)
                .unwrap()
                .components
                .get_mut(UI_WIDGET)
                .unwrap()["control"]["collection"]["presentation"]["items"];
            items["last"]["image"]["size"] = json!([2048, 2048]);
            items["first"]["image"] =
                json!({"texture":"c".repeat(64),"size":[1,1],"source":[0,0,1,1]});
        }
        let result = resolve_ui_layout(
            &s,
            &UiLayoutRequest {
                device: None,
                viewport: [320., 180.],
                scroll: Default::default(),
            },
        );
        assert!(result.is_err());
    }
}

#[test]
fn dormant_button_images_are_export_references_and_device_admission_inputs() {
    let mut s = scene();
    let p = &mut s
        .entities
        .get_mut(ID)
        .unwrap()
        .components
        .get_mut(UI_WIDGET)
        .unwrap()["control"]["collection"]["presentation"];
    p["buttons"] = json!([{"id":"buy","width":40,"inset":[1,1,1,1]}]);
    p["items"]["last"]["buttons"] = json!({"buy":{"label":"Buy","image":{"texture":"b".repeat(64),"size":[2,2],"source":[0,0,2,2]}}});
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let refs = builder
        .model_registry()
        .entity_asset_references(&s.entities[ID])
        .unwrap();
    assert!(refs.iter().any(|r| r.asset_id == "b".repeat(64)));
    let e = build(s).unwrap();
    assert!(ui_texture_ids(e.world()).contains(&"b".repeat(64)));
    let report = resolve_world_ui_layout(
        e.world(),
        &UiLayoutRequest {
            device: None,
            viewport: [160., 64.],
            scroll: Default::default(),
        },
    )
    .unwrap();
    assert!(
        report.elements[ID]
            .collection
            .as_ref()
            .unwrap()
            .images
            .contains_key(&"b".repeat(64))
    );
    assert!(
        report.elements[ID]
            .collection
            .as_ref()
            .unwrap()
            .cells
            .iter()
            .all(|c| c.buttons.is_empty())
    );
}
