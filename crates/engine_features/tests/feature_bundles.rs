use engine_core::{EngineBuilder, InputState};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const OWNER: &str = "b9000000-0000-4000-8000-000000000001";
fn scene(components: Value) -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"b9000000-0000-4000-8000-000000000999","label":"Bundle boundary","entities":{
        OWNER:{"label":"Owner","parent":null,"components":components}
    }})).unwrap()
}
fn input() -> Value {
    json!({"bindings":[{"kind":"keyboard","code":"Enter","action":"confirm","value":1}]})
}
fn action(builder: &mut EngineBuilder) {
    builder
        .register_action("confirm", "Fixture action", 0., 1.)
        .unwrap();
}

#[test]
fn ui_and_input_are_independent_and_do_not_install_other_domains() {
    for reversed in [false, true] {
        let mut builder = EngineBuilder::new();
        if reversed {
            builder.add_plugin(InputPlugin).unwrap();
        }
        builder.add_plugin(UiPlugin).unwrap();
        if !reversed {
            builder.add_plugin(InputPlugin).unwrap();
        }
        // Games may register their actions after the domain plugins.
        action(&mut builder);
        let catalog = builder.catalog();
        for missing in [
            ANIMATION,
            AUDIO_SOURCE,
            RIG,
            NAVIGATION_MESH,
            PARTICLE_EMITTER,
            BEHAVIOR,
        ] {
            assert!(catalog["components"].get(missing).is_none(), "{missing}");
        }
        assert_eq!(catalog["systems"].as_array().unwrap().len(), 4);
        let engine = builder
            .build(
                scene(json!({UI:{"kind":"button","action":"confirm"},INPUT_MAP:input()})),
                7,
            )
            .unwrap();
        assert!(engine.world().get::<UiState>(OWNER).is_some());
    }
    let mut input_only = EngineBuilder::new();
    input_only.add_plugin(InputPlugin).unwrap();
    action(&mut input_only);
    assert!(
        input_only.catalog()["systems"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    input_only
        .build(scene(json!({INPUT_MAP:input()})), 7)
        .unwrap();
    let mut ui_only = EngineBuilder::new();
    ui_only.add_plugin(UiPlugin).unwrap();
    assert!(!ui_only.model_registry().contains(INPUT_MAP));
    ui_only
        .build(scene(json!({UI:{"text":"UI only"}})), 7)
        .unwrap();
}

#[test]
fn type_only_plugins_do_not_install_lifecycle_or_tick_callbacks() {
    let mut builder = EngineBuilder::new();
    builder
        .add_plugin(UiTypesPlugin)
        .unwrap()
        .add_plugin(InputTypesPlugin)
        .unwrap();
    assert!(builder.catalog()["systems"].as_array().unwrap().is_empty());
    let engine = builder
        .build(scene(json!({UI:{"text":"Authored"},INPUT_MAP:input()})), 7)
        .unwrap();
    assert!(engine.world().get::<UiState>(OWNER).is_none());
}

#[test]
fn missing_plugins_actions_and_resources_report_the_wiring_error() {
    let mut input_only = EngineBuilder::new();
    input_only.add_plugin(InputPlugin).unwrap();
    assert!(
        input_only
            .clone()
            .build(scene(json!({INPUT_MAP:input()})), 7)
            .err()
            .unwrap()
            .contains("unregistered action confirm")
    );
    assert!(
        input_only
            .build(scene(json!({UI:{}})), 7)
            .err()
            .unwrap()
            .contains(UI)
    );
    let mut ui_only = EngineBuilder::new();
    ui_only.add_plugin(UiPlugin).unwrap();
    assert!(
        ui_only
            .clone()
            .build(scene(json!({UI:{"kind":"button","action":"confirm"}})), 7)
            .err()
            .unwrap()
            .contains("unregistered action confirm")
    );
    assert!(
        ui_only
            .clone()
            .build(
                scene(json!({UI:{},UI_CONTROL:{"kind":"hold","action":"confirm"}})),
                7
            )
            .err()
            .unwrap()
            .contains("unregistered action confirm")
    );
    assert!(
        ui_only
            .clone()
            .build(scene(json!({INPUT_MAP:input()})), 7)
            .err()
            .unwrap()
            .contains(INPUT_MAP)
    );
    assert!(ui_only.build(scene(json!({UI:{"binding":{"resource":"missing.resource@1","pointer":"/value","format":"{value}"}}})),7).err().unwrap().contains("missing.resource@1"));
}

#[test]
fn mixing_or_reinstalling_bundles_is_explicit_and_transactional() {
    type Install = fn(&mut EngineBuilder) -> Result<(), String>;
    let ui: Install = |b| b.add_plugin(UiPlugin).map(|_| ());
    let input: Install = |b| b.add_plugin(InputPlugin).map(|_| ());
    let full: Install = |b| b.add_plugin(FeaturesPlugin).map(|_| ());
    for (first, second) in [
        (ui, full),
        (input, full),
        (full, ui),
        (full, input),
        (ui, ui),
        (input, input),
    ] {
        let mut builder = EngineBuilder::new();
        first(&mut builder).unwrap();
        let before = builder.catalog();
        let error = second(&mut builder).unwrap_err();
        assert!(
            error.contains("full") && error.contains("focused"),
            "{error}"
        );
        assert_eq!(builder.catalog(), before);
    }
}

#[test]
fn focused_capacity_limits_match_the_full_bundle() {
    for (component, limit, focused_code) in [
        (UI, MAX_UI_ELEMENTS, "ui_capacity"),
        (INPUT_MAP, 256, "input_capacity"),
    ] {
        let mut source = scene(json!({}));
        source.entities.clear();
        // The scene UUID ends in 999, inside the UI range. Keep entity IDs disjoint.
        for index in 0..=limit {
            source.entities.insert(
                format!("b9000001-0000-4000-8000-{index:012}"),
                EntityDef {
                    label: "Capacity owner".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        component.into(),
                        if component == UI {
                            json!({})
                        } else {
                            json!({"bindings":[]})
                        },
                    )]),
                },
            );
        }
        for full in [false, true] {
            let mut builder = EngineBuilder::new();
            if full {
                builder.add_plugin(FeaturesTypesPlugin).unwrap();
            } else if component == UI {
                builder.add_plugin(UiTypesPlugin).unwrap();
            } else {
                builder.add_plugin(InputTypesPlugin).unwrap();
            }
            let expected = if full {
                "feature_capacity"
            } else {
                focused_code
            };
            assert!(
                source
                    .validate_with_registry(builder.model_registry())
                    .iter()
                    .any(|d| d.code == expected),
                "expected {expected} above {limit} owners of {component}"
            );
            let mut at_limit = source.clone();
            at_limit.entities.pop_last();
            let errors = at_limit.validate_with_registry(builder.model_registry());
            assert!(
                errors.is_empty(),
                "{component} at {limit} owners: {errors:?}"
            );
        }
    }
}

#[test]
fn reconciliation_initializes_new_ui_and_validates_new_input_atomically() {
    let mut builder = EngineBuilder::new();
    builder
        .add_plugin(UiPlugin)
        .unwrap()
        .add_plugin(InputPlugin)
        .unwrap();
    let original = builder
        .build(scene(json!({UI:{"text":"Original"}})), 7)
        .unwrap();
    let checkpoint = original.checkpoint().unwrap();
    let extra = "b9000000-0000-4000-8000-000000000002";
    let bad = EntityDef {
        label: "Unbound input".into(),
        parent: None,
        components: BTreeMap::from([(INPUT_MAP.into(), input())]),
    };
    assert!(
        original
            .edited_candidate(|world| world.spawn(extra, bad))
            .err()
            .unwrap()
            .contains("unregistered action confirm")
    );
    assert_eq!(original.checkpoint().unwrap(), checkpoint);
    let good = EntityDef {
        label: "New widget".into(),
        parent: None,
        components: BTreeMap::from([
            (UI.into(), json!({"text":"New"})),
            (
                UI_WIDGET.into(),
                json!({"control":{"kind":"toggle","initial":true}}),
            ),
        ]),
    };
    let mut edited = original
        .edited_candidate(|world| world.spawn(extra, good))
        .unwrap();
    assert_eq!(edited.world().get::<UiState>(extra).unwrap().text, "New");
    assert_eq!(
        edited.world().get::<UiWidgetState>(extra).unwrap().value,
        UiValue::Toggle(true)
    );
    let mut restored = edited
        .restored_candidate(edited.checkpoint().unwrap())
        .unwrap();
    edited.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(edited.checkpoint().unwrap(), restored.checkpoint().unwrap());
}

#[test]
fn changing_composition_rejects_old_checkpoints_without_repinning() {
    let source = scene(json!({UI:{"text":"Same authored UI"}}));
    let mut full = EngineBuilder::new();
    full.add_plugin(FeaturesPlugin).unwrap();
    let full = full.build(source.clone(), 7).unwrap();
    let mut focused = EngineBuilder::new();
    focused.add_plugin(UiPlugin).unwrap();
    let mut focused = focused.build(source, 7).unwrap();
    let before = focused.checkpoint().unwrap();
    assert!(focused.restore(full.checkpoint().unwrap()).is_err());
    assert_eq!(focused.checkpoint().unwrap(), before);
}
