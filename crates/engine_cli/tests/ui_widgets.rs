//! Agents use ordinary guarded scene operations to author controls and locale
//! catalogs; the layout observation exposes their admitted values without startup.
use engine_cli::project::Project;
use serde_json::{Value, json};
use std::fs;

const SCENE: &str = "controls.scene.json";
const CATALOG: &str = "bf100000-0000-4000-8000-000000000001";
const CONTROL: &str = "bf100000-0000-4000-8000-000000000002";

fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene(SCENE, "empty").unwrap();
    (directory, project)
}

fn create_request(observed: &Value) -> Value {
    let catalog = json!({"engine.ui_locale@1":{
        "initial":"fr", "fallbacks":["en"], "dictionaries":{
            "en":{"settings.sound":"Sound for {player}"}, "fr":{},
        }
    }});
    let control = json!({
        "engine.ui@1":{"kind":"panel","text":"Sound","rect":[12,12,240,48]},
        "engine.ui_widget@1":{"control":{"kind":"toggle","initial":true}},
        "engine.ui_localized@1":{"catalog":CATALOG,"key":"settings.sound","arguments":{"player":"Alex"}},
    });
    let operations = [(CATALOG, catalog), (CONTROL, control)].map(|(id, components)| {
        json!({
            "op":"entity.create","document_id":observed["document_id"],"entity_id":id,
            "entity":{"label":"Control fixture","parent":null,"components":components},
        })
    });
    json!({"protocol_version":"1.0","request_id":"create-controls","method":"project.apply",
        "params":{"documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},
        "validation_catalog":observed["validation_catalog"],"operations":operations}})
}

#[test]
fn agents_observe_typed_control_values_and_locale_fallback_without_mutation() {
    let (directory, project) = fixture();
    let observed = project.inspect(SCENE).unwrap();
    let request = create_request(&observed);
    let receipt = project
        .apply(SCENE, serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(
        project
            .apply(SCENE, serde_json::from_value(request).unwrap())
            .unwrap(),
        receipt
    );
    let before = fs::read(directory.path().join(SCENE)).unwrap();
    let layout = project
        .ui_layout(serde_json::from_value(json!({"scene":SCENE,"viewport":[320,240]})).unwrap())
        .unwrap();
    let control = &layout["layout"]["elements"][CONTROL];
    assert_eq!(
        control["widget"]["value"],
        json!({"kind":"toggle","value":true})
    );
    assert_eq!(control["widget"]["revision"], 0);
    assert_eq!(control["localization"]["selected"], "fr");
    assert_eq!(control["localization"]["resolved"], "en");
    assert_eq!(control["localization"]["used_fallback"], true);
    assert_eq!(control["localization"]["text"], "Sound for Alex");
    assert!(
        layout["layout"]["focus_order"]
            .as_array()
            .unwrap()
            .contains(&json!(CONTROL))
    );
    assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), before);
    project
        .undo(
            SCENE,
            receipt["transaction_id"].as_str().unwrap(),
            "undo-controls".into(),
        )
        .unwrap();
    assert!(
        !project
            .inspect(SCENE)
            .unwrap()
            .to_string()
            .contains("settings.sound")
    );
}

#[test]
fn incomplete_localization_and_conflicting_input_ownership_reject_atomically() {
    for mutation in [
        "missing_key",
        "missing_argument",
        "input_owner",
        "bad_value",
    ] {
        let (directory, project) = fixture();
        let before = fs::read(directory.path().join(SCENE)).unwrap();
        let observed = project.inspect(SCENE).unwrap();
        let mut request = create_request(&observed);
        let components = &mut request["params"]["operations"][1]["entity"]["components"];
        match mutation {
            "missing_key" => components["engine.ui_localized@1"]["key"] = json!("absent"),
            "missing_argument" => components["engine.ui_localized@1"]["arguments"] = json!({}),
            "input_owner" => components["engine.ui@1"]["action"] = json!("move_x"),
            "bad_value" => {
                components["engine.ui_widget@1"]["control"] =
                    json!({"kind":"slider","min":0,"max":1,"step":0.1,"initial":2})
            }
            _ => unreachable!(),
        }
        assert!(
            project
                .apply(SCENE, serde_json::from_value(request).unwrap())
                .is_err(),
            "{mutation}"
        );
        assert_eq!(
            fs::read(directory.path().join(SCENE)).unwrap(),
            before,
            "{mutation}"
        );
    }
}

#[test]
fn public_scenarios_replay_widget_messages_as_tick_inputs() {
    let (directory, project) = fixture();
    let observed = project.inspect(SCENE).unwrap();
    project
        .apply(
            SCENE,
            serde_json::from_value(create_request(&observed)).unwrap(),
        )
        .unwrap();
    let before = fs::read(directory.path().join(SCENE)).unwrap();
    let request = json!({
        "path":SCENE,"ticks":4,"actions":[
            {"actions":{},"messages":[{"channel":"engine.ui.edit@1","entity":CONTROL,
                "payload":{"expected_revision":0,"value":{"kind":"toggle","value":false}}}]},
        ],
        "assertions":[
            {"path":format!("/scene/entities/{CONTROL}/components/engine.ui_widget_state@1/value/value"),"op":"eq","value":false},
            {"path":format!("/scene/entities/{CONTROL}/components/engine.ui_widget_state@1/revision"),"op":"eq","value":1},
            {"path":format!("/scene/entities/{CONTROL}/components/engine.ui_widget_state@1/last_edit/accepted"),"op":"eq","value":true},
        ]
    });
    let first =
        engine_cli::scenario::run(&project, serde_json::from_value(request.clone()).unwrap())
            .unwrap();
    let replay =
        engine_cli::scenario::run(&project, serde_json::from_value(request).unwrap()).unwrap();
    assert_eq!(first["passed"], true, "{first}");
    assert_eq!(first["snapshot"], replay["snapshot"]);
    assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), before);
    let schema = engine_cli::scenario::request_schema();
    assert_eq!(
        schema["properties"]["actions"]["items"]["properties"]["messages"]["maxItems"],
        32
    );
}
