use engine_core::EngineBuilder;
use engine_features::*;
use engine_model::Scene;
use serde_json::json;

const ROOT: &str = "80000000-0000-4000-8000-000000000001";
const STICK: &str = "80000000-0000-4000-8000-000000000002";
const HOLD: &str = "80000000-0000-4000-8000-000000000003";

fn scene() -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"80000000-0000-4000-8000-000000000000","label":"Controls","entities":{
        ROOT:{"label":"Panel","parent":null,"components":{UI:{"kind":"panel"}}},
        STICK:{"label":"Move","parent":null,"components":{UI:{"kind":"panel"},UI_LAYOUT:{"parent":ROOT},UI_CONTROL:{"kind":"stick","x_action":"move_x","y_action":"move_z","y_scale":-1,"deadzone":0.2}}},
        HOLD:{"label":"Jump","parent":null,"components":{UI:{"kind":"button"},UI_LAYOUT:{"parent":ROOT},UI_CONTROL:{"kind":"hold","action":"jump"}}}
    }})).unwrap()
}

fn sample(values: &[(&str, [f32; 2])]) -> UiInputSample {
    UiInputSample {
        controls: values
            .iter()
            .map(|(id, value)| UiControlSample {
                entity: (*id).into(),
                value: *value,
            })
            .collect(),
    }
}

#[test]
fn simultaneous_stick_and_hold_preserve_axis_inversion_and_deadzone() {
    let scene = scene();
    let input = map_ui_input(&scene, &sample(&[(STICK, [0.0, 1.0]), (HOLD, [1.0, 0.0])])).unwrap();
    assert_eq!(input.actions["move_z"], -1.0);
    assert_eq!(input.actions["jump"], 1.0);
    assert_eq!(
        map_ui_input(&scene, &sample(&[(STICK, [0.1, 0.1])]))
            .unwrap()
            .actions["move_x"],
        0.0
    );
    let diagonal = map_ui_input(&scene, &sample(&[(STICK, [1.0, 1.0])])).unwrap();
    assert!(
        (diagonal.actions["move_x"].powi(2) + diagonal.actions["move_z"].powi(2) - 1.0).abs()
            < 0.000001
    );
    assert_eq!(
        map_ui_input(&scene, &UiInputSample::default())
            .unwrap()
            .actions
            .len(),
        0
    );
}

#[test]
fn hidden_ancestor_disables_controls_and_live_visibility_is_respected() {
    let mut scene = scene();
    scene
        .entities
        .get_mut(ROOT)
        .unwrap()
        .components
        .insert(UI_STATE.into(), json!({"text":"Hidden","visible":false}));
    let input = map_ui_input(&scene, &sample(&[(HOLD, [1.0, 0.0]), (STICK, [1.0, 0.0])])).unwrap();
    assert!(input.actions.values().all(|value| *value == 0.0));
    scene
        .entities
        .get_mut(ROOT)
        .unwrap()
        .components
        .remove(UI_STATE);
    assert_eq!(
        map_ui_input(&scene, &sample(&[(HOLD, [0.5, 0.0])]))
            .unwrap()
            .actions["jump"],
        0.5
    );
}

#[test]
fn malformed_samples_and_dangling_or_cyclic_ancestry_fail_explicitly() {
    let mut scene = scene();
    for values in [
        vec![(HOLD, [f32::NAN, 0.0])],
        vec![(HOLD, [-1.0, 0.0])],
        vec![(HOLD, [1.0, 1.0])],
        vec![(ROOT, [1.0, 0.0])],
        vec![(HOLD, [1.0, 0.0]), (HOLD, [1.0, 0.0])],
    ] {
        assert!(map_ui_input(&scene, &sample(&values)).is_err());
    }
    scene
        .entities
        .get_mut(ROOT)
        .unwrap()
        .components
        .insert(UI_LAYOUT.into(), json!({"parent":STICK}));
    assert!(map_ui_input(&scene, &sample(&[(HOLD, [1.0, 0.0])])).is_err());
    scene.entities.remove(ROOT);
    assert!(map_ui_input(&scene, &sample(&[(HOLD, [1.0, 0.0])])).is_err());
}

#[test]
fn controls_checkpoint_and_projection_leave_complete_state_unchanged() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    for name in ["move_x", "move_z", "jump"] {
        builder
            .register_action(name, "Test action", -1.0, 1.0)
            .unwrap();
    }
    let engine = builder.build(scene(), 0).unwrap();
    let before = engine.checkpoint().unwrap();
    let projected = ui_scene(engine.world()).unwrap();
    map_ui_input(&projected, &sample(&[(HOLD, [1.0, 0.0])])).unwrap();
    assert_eq!(before, engine.checkpoint().unwrap());
    assert_eq!(projected.entities.len(), 3);
}

#[test]
fn controls_reject_unregistered_actions_and_conflicting_clicks() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    assert!(builder.build(scene(), 0).is_err());
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    for name in ["move_x", "move_z", "jump"] {
        builder
            .register_action(name, "Test action", -1.0, 1.0)
            .unwrap();
    }
    let mut scene = scene();
    scene
        .entities
        .get_mut(HOLD)
        .unwrap()
        .components
        .get_mut(UI)
        .unwrap()["action"] = json!("jump");
    assert!(builder.build(scene, 0).is_err());
}

#[test]
fn current_owner_and_ancestor_hides_override_previous_visible_sample() {
    for id in [ROOT, HOLD] {
        let mut scene = scene();
        let entity = scene.entities.get_mut(id).unwrap();
        entity.components.get_mut(UI).unwrap()["visible"] = json!(false);
        entity.components.insert(
            UI_STATE.into(),
            json!({"text":"Previous frame","visible":true}),
        );
        let input = map_ui_input(&scene, &sample(&[(HOLD, [1., 0.])])).unwrap();
        assert_eq!(input.actions["jump"], 0., "current hide on {id}");
    }
}
