use engine_core::{EngineBuilder, InputState};
use engine_features::*;
use engine_model::Scene;
use serde_json::json;

const WIDGET: &str = "b9000000-0000-4000-8000-000000000001";
const LOCALE: &str = "b9000000-0000-4000-8000-000000000002";
fn scene(control: serde_json::Value) -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"b9000000-0000-4000-8000-000000000099","label":"UI test","entities":{
        WIDGET:{"label":"Widget","parent":null,"components":{UI:{"text":"Label"},UI_WIDGET:{"control":control},UI_LOCALIZED:{"catalog":LOCALE,"key":"greeting","arguments":{"name":"Pilot"}}}},
        LOCALE:{"label":"Locales","parent":null,"components":{UI_LOCALE:{"initial":"en","fallbacks":["en"],"dictionaries":{"en":{"greeting":"Hello {name}"},"fr":{"greeting":"Bonjour {name}"},"de":{}}}}}
    }})).unwrap()
}
fn build(scene: Scene) -> Result<engine_core::Engine, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    builder.build(scene, 17)
}
fn edit(revision: u64, value: UiValue) -> InputState {
    InputState {
        messages: vec![
            ui_edit_message(
                WIDGET,
                UiEdit {
                    expected_revision: revision,
                    value,
                },
            )
            .unwrap(),
        ],
        ..Default::default()
    }
}
fn state(engine: &engine_core::Engine) -> &UiWidgetState {
    engine.world().get::<UiWidgetState>(WIDGET).unwrap()
}
#[test]
fn ordered_typed_edits_and_pulse_advance_restore_exactly() {
    let scene = scene(json!({"kind":"text_entry","initial":"","max_bytes":32}));
    let mut engine = build(scene.clone()).unwrap();
    engine
        .advance(3, edit(0, UiValue::Text("café".into())))
        .unwrap();
    assert_eq!(state(&engine).revision, 1);
    assert!(state(&engine).last_edit.as_ref().unwrap().accepted);
    let checkpoint = engine.checkpoint().unwrap();
    let mut restored = build(scene).unwrap();
    restored.restore(checkpoint.clone()).unwrap();
    let mut input = edit(1, UiValue::Text("final".into()));
    input.messages.push(
        ui_edit_message(
            WIDGET,
            UiEdit {
                expected_revision: 2,
                value: UiValue::Text("ordered".into()),
            },
        )
        .unwrap(),
    );
    engine.step(input.clone()).unwrap();
    restored.step(input).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert_eq!(state(&engine).value, UiValue::Text("ordered".into()));
    engine.step(edit(1, UiValue::Text("stale".into()))).unwrap();
    assert_eq!(state(&engine).revision, 3);
    assert!(!state(&engine).last_edit.as_ref().unwrap().accepted);
}
#[test]
fn unicode_byte_constraints_control_characters_and_type_mismatch_reject_without_value_changes() {
    let mut engine = build(scene(
        json!({"kind":"text_entry","initial":"ok","max_bytes":4}),
    ))
    .unwrap();
    for value in [
        UiValue::Text("😀a".into()),
        UiValue::Text("a\nb".into()),
        UiValue::Number(1.),
    ] {
        engine.step(edit(0, value)).unwrap();
        assert_eq!(state(&engine).value, UiValue::Text("ok".into()));
    }
    engine.step(edit(0, UiValue::Text("😀".into()))).unwrap();
    assert_eq!(state(&engine).revision, 1);
}
#[test]
fn hidden_disabled_readonly_and_forged_edits_reject() {
    for field in ["disabled", "read_only", "hidden"] {
        let mut source = scene(json!({"kind":"toggle","initial":false}));
        if field == "hidden" {
            source
                .entities
                .get_mut(WIDGET)
                .unwrap()
                .components
                .get_mut(UI)
                .unwrap()["visible"] = json!(false)
        } else {
            source
                .entities
                .get_mut(WIDGET)
                .unwrap()
                .components
                .get_mut(UI_WIDGET)
                .unwrap()[field] = json!(true)
        }
        let mut engine = build(source).unwrap();
        engine.step(edit(0, UiValue::Toggle(true))).unwrap();
        assert_eq!(state(&engine).revision, 0);
        assert!(!state(&engine).last_edit.as_ref().unwrap().accepted);
    }
}
#[test]
fn slider_rejects_off_grid_and_out_of_range() {
    let mut engine = build(scene(
        json!({"kind":"slider","initial":0.5,"min":0.,"max":1.,"step":0.1}),
    ))
    .unwrap();
    for value in [-0.1, 1.1, 0.55] {
        engine.step(edit(0, UiValue::Number(value))).unwrap();
        assert_eq!(state(&engine).revision, 0);
    }
    engine.step(edit(0, UiValue::Number(0.7))).unwrap();
    assert_eq!(state(&engine).value, UiValue::Number(0.7));
}
#[test]
fn bounded_unique_selection_and_disabled_options() {
    let options = json!([{"id":"a","label":"First"},{"id":"b","label":"Second"},{"id":"c","label":"Unavailable","disabled":true}]);
    let mut engine = build(scene(
        json!({"kind":"list","initial":["a"],"max_selected":2,"options":options}),
    ))
    .unwrap();
    for ids in [
        vec!["a", "a"],
        vec!["a", "b", "c"],
        vec!["c"],
        vec!["missing"],
    ] {
        engine
            .step(edit(
                0,
                UiValue::Selections(ids.into_iter().map(String::from).collect()),
            ))
            .unwrap();
        assert_eq!(state(&engine).revision, 0);
    }
    engine
        .step(edit(0, UiValue::Selections(vec!["b".into()])))
        .unwrap();
    assert_eq!(state(&engine).revision, 1);
    let mut select = build(scene(
        json!({"kind":"select","initial":"a","options":options}),
    ))
    .unwrap();
    select
        .step(edit(0, UiValue::Selection("b".into())))
        .unwrap();
    assert_eq!(state(&select).revision, 1);
}
#[test]
fn locale_fallback_is_observable_updates_measured_text_and_restores() {
    let mut source = scene(json!({"kind":"toggle","initial":false}));
    source
        .entities
        .get_mut(WIDGET)
        .unwrap()
        .components
        .insert(UI_TEXT.into(), json!({}));
    let mut engine = build(source.clone()).unwrap();
    let before = engine.checkpoint().unwrap();
    let request = UiLayoutRequest {
        device: None,
        viewport: [320., 568.],
        scroll: Default::default(),
    };
    let initial = resolve_world_ui_layout(engine.world(), &request).unwrap();
    assert_eq!(
        initial,
        resolve_ui_layout(&ui_scene(engine.world()).unwrap(), &request).unwrap()
    );
    assert_eq!(engine.checkpoint().unwrap(), before);
    engine
        .step(InputState {
            messages: vec![
                ui_locale_message(
                    LOCALE,
                    UiLocaleEdit {
                        expected_revision: 0,
                        selected: "fr".into(),
                    },
                )
                .unwrap(),
            ],
            ..Default::default()
        })
        .unwrap();
    let report = resolve_world_ui_layout(engine.world(), &request).unwrap();
    assert_eq!(
        report.elements[WIDGET].localization.as_ref().unwrap().text,
        "Bonjour Pilot"
    );
    assert_ne!(initial.elements[WIDGET].text, report.elements[WIDGET].text);
    engine
        .step(InputState {
            messages: vec![
                ui_locale_message(
                    LOCALE,
                    UiLocaleEdit {
                        expected_revision: 1,
                        selected: "de".into(),
                    },
                )
                .unwrap(),
            ],
            ..Default::default()
        })
        .unwrap();
    assert!(
        world_localization(engine.world(), WIDGET)
            .unwrap()
            .unwrap()
            .used_fallback
    );
    let checkpoint = engine.checkpoint().unwrap();
    let mut restored = build(source.clone()).unwrap();
    restored.restore(checkpoint.clone()).unwrap();
    assert_eq!(restored.checkpoint().unwrap(), checkpoint);
    assert_eq!(source.entities[WIDGET].components[UI]["text"], "Label");
}
#[test]
fn locale_failed_edits_and_missing_translations_do_not_silently_fallback_to_key() {
    let mut source = scene(json!({"kind":"toggle","initial":false}));
    let mut engine = build(source.clone()).unwrap();
    for (revision, selected) in [(1, "fr"), (0, "missing")] {
        engine
            .step(InputState {
                messages: vec![
                    ui_locale_message(
                        LOCALE,
                        UiLocaleEdit {
                            expected_revision: revision,
                            selected: selected.into(),
                        },
                    )
                    .unwrap(),
                ],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            engine
                .world()
                .get::<UiLocaleState>(LOCALE)
                .unwrap()
                .revision,
            0
        );
    }
    source
        .entities
        .get_mut(WIDGET)
        .unwrap()
        .components
        .get_mut(UI_LOCALIZED)
        .unwrap()["key"] = json!("missing");
    assert!(build(source).is_err());
}
#[test]
fn malformed_ownership_and_corrupted_restore_are_rejected() {
    let mut source = scene(json!({"kind":"toggle","initial":false}));
    source
        .entities
        .get_mut(WIDGET)
        .unwrap()
        .components
        .insert(UI_CONTROL.into(), json!({"kind":"hold","action":"fire"}));
    assert!(build(source).is_err());
    let mut engine = build(scene(json!({"kind":"toggle","initial":false}))).unwrap();
    let before = engine.checkpoint().unwrap();
    let mut damaged = before.clone();
    damaged
        .scene
        .entities
        .get_mut(WIDGET)
        .unwrap()
        .components
        .get_mut(UI_WIDGET_STATE)
        .unwrap()["value"] = json!({"kind":"text","value":"invalid"});
    damaged.checksum = engine_core::canonical_hash(&(
        damaged.format,
        &damaged.engine,
        &damaged.catalog_hash,
        &damaged.scene_revision,
        damaged.tick,
        damaged.seed,
        &damaged.scene,
        &damaged.resources,
        &damaged.events,
    ))
    .unwrap();
    assert!(engine.restore(damaged).is_err());
    assert_eq!(engine.checkpoint().unwrap(), before);
}
#[test]
fn input_message_transport_enforces_counts_numeric_bounds_and_identity() {
    let valid = ui_edit_message(
        WIDGET,
        UiEdit {
            expected_revision: 0,
            value: UiValue::Toggle(true),
        },
    )
    .unwrap();
    assert!(
        InputState {
            messages: vec![valid.clone(); 33],
            ..Default::default()
        }
        .validate()
        .is_err()
    );
    let mut message = valid.clone();
    message.entity = "not-an-id".into();
    assert!(
        InputState {
            messages: vec![message],
            ..Default::default()
        }
        .validate()
        .is_err()
    );
    let mut message = valid.clone();
    message.payload = json!({"unsafe":9007199254740992u64});
    assert!(
        InputState {
            messages: vec![message],
            ..Default::default()
        }
        .validate()
        .is_err()
    );
    let mut message = valid;
    message.payload = json!("a".repeat(65537));
    assert!(
        InputState {
            messages: vec![message],
            ..Default::default()
        }
        .validate()
        .is_err()
    );
    assert_eq!(
        serde_json::to_value(InputState::default()).unwrap(),
        json!({"actions":{}})
    );
}
#[test]
fn localization_does_not_reinterpret_arguments_or_allow_recursive_templates() {
    let locale: UiLocale =
        serde_json::from_value(json!({"initial":"en","dictionaries":{"en":{"value":"Hi {name}"}}}))
            .unwrap();
    let localized = UiLocalized {
        catalog: LOCALE.into(),
        key: "value".into(),
        arguments: std::collections::BTreeMap::from([(
            "name".into(),
            "{name}<b>literal</b>".into(),
        )]),
    };
    assert_eq!(
        resolve_localized_text(&locale, "en", &localized)
            .unwrap()
            .text,
        "Hi {name}<b>literal</b>"
    );
}

#[test]
fn receipts_cannot_claim_an_uncommitted_revision_or_omit_committed_history() {
    let mut state = UiWidgetState {
        value: UiValue::Toggle(false),
        revision: 0,
        last_edit: Some(UiEditReceipt {
            tick: 0,
            accepted: true,
            reason: None,
        }),
    };
    assert!(validate_ui_widget_state(&state).is_err());
    state.revision = 1;
    state.last_edit = None;
    assert!(validate_ui_widget_state(&state).is_err());
    state.last_edit = Some(UiEditReceipt {
        tick: 0,
        accepted: false,
        reason: Some("rejected".into()),
    });
    assert!(validate_ui_widget_state(&state).is_ok());
}

#[test]
fn readonly_text_remains_selectable_while_disabled_native_controls_leave_focus_order() {
    for (control, expected) in [
        (
            json!({"kind":"text_entry","initial":"Copy me","max_bytes":32}),
            true,
        ),
        (json!({"kind":"toggle","initial":false}), false),
    ] {
        let mut source = scene(control);
        source
            .entities
            .get_mut(WIDGET)
            .unwrap()
            .components
            .get_mut(UI_WIDGET)
            .unwrap()["read_only"] = json!(true);
        let engine = build(source).unwrap();
        let layout = resolve_world_ui_layout(
            engine.world(),
            &UiLayoutRequest {
                device: None,
                viewport: [320., 568.],
                scroll: Default::default(),
            },
        )
        .unwrap();
        assert_eq!(layout.focus_order.contains(&WIDGET.to_string()), expected);
        assert_eq!(layout.elements[WIDGET].interactive, expected);
    }
}

#[test]
fn whole_input_envelope_includes_message_routing_and_actions_in_transport_bound() {
    let mut input = InputState {
        messages: vec![engine_core::InputMessage {
            channel: UI_EDIT_CHANNEL.into(),
            entity: WIDGET.into(),
            payload: json!("x".repeat(65_500)),
        }],
        ..Default::default()
    };
    assert!(
        serde_json::to_vec(&input.messages[0].payload)
            .unwrap()
            .len()
            < 64 * 1024
    );
    assert!(serde_json::to_vec(&input).unwrap().len() > 64 * 1024);
    assert_eq!(
        input.validate().unwrap_err(),
        "Input envelope exceeds 64 KiB"
    );
    input.messages[0].payload = json!("x".repeat(64_000));
    assert!(input.validate().is_ok());
}

#[test]
fn modal_rechecks_queued_widget_edits_and_scope_state_restores() {
    let queued = edit(0, UiValue::Toggle(true));
    let mut source = scene(json!({"kind":"toggle","initial":false}));
    let modal = "b9000000-0000-4000-8000-000000000003";
    source.entities.insert(
        modal.into(),
        serde_json::from_value(json!({
            "label":"Modal", "parent":null,"components":{UI:{},UI_FOCUS_SCOPE:{"active":true}}
        }))
        .unwrap(),
    );
    let mut engine = build(source.clone()).unwrap();
    engine.step(queued.clone()).unwrap();
    assert_eq!(state(&engine).value, UiValue::Toggle(false));
    assert_eq!(state(&engine).revision, 0);
    assert!(!state(&engine).last_edit.as_ref().unwrap().accepted);
    let checkpoint = engine.checkpoint().unwrap();
    let mut restored = build(source).unwrap();
    restored.restore(checkpoint).unwrap();
    assert!(restored.world().get::<UiFocusScope>(modal).unwrap().active);
    restored.step(queued).unwrap();
    assert_eq!(state(&restored).value, UiValue::Toggle(false));
    assert_eq!(restored.checkpoint().unwrap(), {
        engine.step(edit(0, UiValue::Toggle(true))).unwrap();
        engine.checkpoint().unwrap()
    });
}

#[test]
fn opening_scope_before_widget_commit_blocks_queued_background_edit_same_tick() {
    const MODAL: &str = "b9000000-0000-4000-8000-000000000003";
    let mut source = scene(json!({"kind":"toggle","initial":false}));
    source.entities.insert(MODAL.into(),serde_json::from_value(json!({"label":"Modal","parent":null,"components":{UI:{"visible":false},UI_FOCUS_SCOPE:{"active":false}}})).unwrap());
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .add_system(
            engine_core::SystemDescriptor::new("test.open_scope").before("features.ui_widgets"),
            |world, _| {
                world.get_mut::<UiElement>(MODAL).unwrap().visible = true;
                world.get_mut::<UiFocusScope>(MODAL).unwrap().active = true;
                // Deliberately leave UiState hidden: features.ui has not run yet.
                assert!(!world.get::<UiState>(MODAL).unwrap().visible);
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(source, 17).unwrap();
    engine.step(edit(0, UiValue::Toggle(true))).unwrap();
    assert_eq!(state(&engine).value, UiValue::Toggle(false));
    assert!(!state(&engine).last_edit.as_ref().unwrap().accepted);
}
