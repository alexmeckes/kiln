use engine_core::{EngineBuilder, InputState};
use engine_features::*;
use serde_json::json;

const OWNER: &str = "c1000000-0000-4000-8000-000000000001";
fn collection(columns: usize) -> UiCollection {
    UiCollection {
        presentation: None,
        items: (0..1000)
            .map(|i| UiOption {
                id: format!("item-{i}"),
                label: format!("Item {i}"),
                disabled: i == 12,
            })
            .collect(),
        columns,
        row_height: 32.,
        max_selected: 2,
    }
}
fn engine() -> engine_core::Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.build(serde_json::from_value(json!({"schema_version":1,"id":"c1000000-0000-4000-8000-000000000000","label":"Collection fixture","entities":{
        OWNER:{"label":"Collection","parent":null,"components":{UI:{"rect":[0,0,320,200]},UI_WIDGET:{"control":{"kind":"collection","collection":collection(4)}}}}
    }})).unwrap(), 1).unwrap()
}
fn state(engine: &engine_core::Engine) -> UiWidgetState {
    engine.world().get::<UiWidgetState>(OWNER).unwrap().clone()
}
fn edit(revision: u64, value: UiCollectionValue) -> InputState {
    InputState {
        messages: vec![
            ui_edit_message(
                OWNER,
                UiEdit {
                    expected_revision: revision,
                    value: UiValue::Collection(value),
                },
            )
            .unwrap(),
        ],
        ..Default::default()
    }
}
#[test]
fn thousand_items_have_bounded_cells_and_exact_partial_row_geometry() {
    for columns in [1, 4, 8] {
        let c = collection(columns);
        let v = c.initial_value();
        let top = c.view(&v, [320., 200.]).unwrap();
        assert_eq!(top.cells.len(), 7 * columns);
        let next = c
            .command(&v, [320., 200.], UiCollectionCommand::Scroll { delta: 33. })
            .unwrap();
        let view = c.view(&next, [320., 200.]).unwrap();
        assert_eq!(view.cells[0].index, columns);
        assert_eq!(view.cells[0].rect[1], -1.);
        assert!(view.cells.len() <= MAX_COLLECTION_CELLS);
        let end = c
            .command(
                &v,
                [320., 200.],
                UiCollectionCommand::Key { code: "End".into() },
            )
            .unwrap();
        assert_eq!(end.focused.as_deref(), Some("item-999"));
        assert_eq!(
            c.view(&end, [320., 200.]).unwrap().cells.last().unwrap().id,
            "item-999"
        );
        assert_eq!(c.view(&end, [0., 0.]).unwrap().cells.len(), 0);
    }
}
#[test]
fn navigation_selection_disabled_and_budget_rejections() {
    let c = collection(4);
    let v = c.initial_value();
    let down = c
        .command(
            &v,
            [320., 200.],
            UiCollectionCommand::Key {
                code: "ArrowDown".into(),
            },
        )
        .unwrap();
    assert_eq!(down.focused.as_deref(), Some("item-4"));
    assert!(
        c.command(
            &v,
            [320., 200.],
            UiCollectionCommand::Select {
                id: "item-12".into()
            }
        )
        .is_err()
    );
    assert!(
        c.command(
            &v,
            [320., 200.],
            UiCollectionCommand::Scroll { delta: f32::NAN }
        )
        .is_err()
    );
    assert!(c.view(&v, [320., 32768.]).is_err());
    let mut invalid = c.clone();
    invalid.items[1].id = invalid.items[0].id.clone();
    assert!(invalid.validate().is_err());
    let mut forged = v.clone();
    forged.source = "stale".into();
    assert!(c.view(&forged, [320., 200.]).is_err());
    let mut empty = c;
    empty.items.clear();
    let value = empty.initial_value();
    for code in ["Home", "End", "ArrowDown", "Enter"] {
        assert!(
            empty
                .command(
                    &value,
                    [320., 200.],
                    UiCollectionCommand::Key { code: code.into() }
                )
                .is_ok()
        );
    }
}
#[test]
fn edits_source_replacement_stale_messages_and_save_continuation() {
    let mut engine = engine();
    let c = collection(4);
    let UiValue::Collection(mut value) = state(&engine).value else {
        panic!()
    };
    value = c
        .command(
            &value,
            [320., 200.],
            UiCollectionCommand::ScrollTo {
                id: "item-500".into(),
            },
        )
        .unwrap();
    value = c
        .command(
            &value,
            [320., 200.],
            UiCollectionCommand::Select {
                id: "item-500".into(),
            },
        )
        .unwrap();
    engine.step(edit(0, value.clone())).unwrap();
    let save = engine.checkpoint().unwrap();
    let mut restored = self::engine();
    restored.restore(save.clone()).unwrap();
    let next = c
        .command(
            &value,
            [320., 200.],
            UiCollectionCommand::Key {
                code: "ArrowDown".into(),
            },
        )
        .unwrap();
    engine.step(edit(1, next.clone())).unwrap();
    restored.step(edit(1, next)).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    let prior = state(&engine);
    let UiValue::Collection(prior_value) = prior.value.clone() else {
        panic!()
    };
    let mut items = c.items.clone();
    items.reverse();
    engine = engine
        .edited_candidate(|world| {
            let (widget, state) = replace_ui_collection_items(
                world.get::<UiWidget>(OWNER).unwrap(),
                world.get::<UiWidgetState>(OWNER).unwrap(),
                items,
                world.tick(),
            )?;
            world.insert(OWNER, widget)?;
            world.insert(OWNER, state)
        })
        .unwrap();
    let UiValue::Collection(current) = state(&engine).value else {
        panic!()
    };
    assert_eq!(current.selected, prior_value.selected);
    assert_eq!(current.anchor, prior_value.anchor);
    engine
        .step(edit(prior.revision, prior_value.clone()))
        .unwrap();
    assert!(!state(&engine).last_edit.unwrap().accepted);
    let revision = state(&engine).revision;
    engine.step(edit(revision, prior_value)).unwrap(); // even a refreshed revision cannot repair an old source
    assert!(!state(&engine).last_edit.unwrap().accepted);
    let saved = engine.checkpoint().unwrap();
    let mut restored = self::engine();
    restored.restore(saved.clone()).unwrap();
    assert_eq!(restored.checkpoint().unwrap(), saved);
}
#[test]
fn replacement_removes_missing_ids_and_old_incarnation_cannot_edit_recreated_owner() {
    let mut engine = engine();
    let original: engine_model::EntityDef=serde_json::from_value(json!({"label":"Collection","parent":null,"components":{UI:{"rect":[0,0,320,200]},UI_WIDGET:engine.world().get::<UiWidget>(OWNER).unwrap()}})).unwrap();
    let UiValue::Collection(value) = state(&engine).value else {
        panic!()
    };
    engine = engine
        .edited_candidate(|world| {
            world.apply_entity_batch(engine_core::EntityBatch {
                despawn: [OWNER.into()].into(),
                ..Default::default()
            })?;
            let mut definition = original.clone();
            definition.components.remove(UI_WIDGET_STATE);
            definition.components.remove(UI_STATE);
            world.apply_entity_batch(engine_core::EntityBatch {
                spawn: [(OWNER.into(), definition)].into(),
                ..Default::default()
            })?;
            Ok(())
        })
        .unwrap();
    engine.step(edit(0, value)).unwrap();
    assert!(!state(&engine).last_edit.unwrap().accepted);
    let c = collection(4);
    let mut widget = engine.world().get::<UiWidget>(OWNER).unwrap().clone();
    let mut current = state(&engine);
    let UiValue::Collection(v) = &mut current.value else {
        panic!()
    };
    v.selected = vec!["item-20".into()];
    v.focused = Some("item-20".into());
    v.anchor = Some("item-20".into());
    let (replacement, state) = replace_ui_collection_items(
        &widget,
        &current,
        c.items.into_iter().filter(|i| i.id != "item-20").collect(),
        engine.world().tick(),
    )
    .unwrap();
    widget = replacement;
    let UiValue::Collection(v) = state.value else {
        panic!()
    };
    assert!(v.selected.is_empty());
    assert_eq!(v.anchor.as_deref(), Some("item-0"));
    validate_ui_widget(&widget).unwrap();
}

#[test]
fn viewport_capacity_is_admitted_before_scrolling_and_zero_size_stays_valid() {
    let collection = collection(8);
    let value = collection.initial_value();
    assert!(collection.view(&value, [320., 512.]).is_err());
    let next = collection
        .command(&value, [0., 0.], UiCollectionCommand::Scroll { delta: 1e7 })
        .unwrap();
    collection.validate_value(&next).unwrap();
    assert!(collection.view(&next, [0., 0.]).unwrap().cells.is_empty());
}
