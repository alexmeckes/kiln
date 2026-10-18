#[allow(dead_code)]
#[path = "../examples/support/controllable_character.rs"]
mod fixture;
use engine_runtime::recipes::*;
use serde_json::json;

#[test]
fn complete_recipe_controls_pause_respawn_and_exact_save_continuation() {
    fixture::run().unwrap();
}

#[test]
fn broken_wiring_has_actionable_paths_and_is_rejected_before_startup() {
    for (kind, code) in [
        ("capacity", "character_capacity"),
        ("binding", "character_binding"),
        ("alias", "character_binding_alias"),
        ("parent", "character_parent"),
        ("clip", "character_clip"),
        ("hud", "character_hud"),
        ("input", "character_input"),
        ("inert_input", "character_input"),
        ("navigation", "character_authority_conflict"),
        ("body", "character_motor_body"),
    ] {
        let mut scene = fixture::scene();
        match kind {
            "capacity" => {
                let actor = scene.entities[fixture::ACTOR].clone();
                scene
                    .entities
                    .insert("ca200000-0000-4000-8000-000000000006".into(), actor);
            }
            "binding" => {
                scene.entities.remove(fixture::CAMERA);
            }
            "alias" => {
                scene
                    .entities
                    .get_mut(fixture::ACTOR)
                    .unwrap()
                    .components
                    .get_mut(CHARACTER)
                    .unwrap()["visual"] = json!(fixture::CAMERA)
            }
            "parent" => {
                scene.entities.get_mut(fixture::ACTOR).unwrap().parent = Some(fixture::HUD.into())
            }
            "clip" => {
                scene
                    .entities
                    .get_mut(fixture::VISUAL)
                    .unwrap()
                    .components
                    .get_mut("engine.sprite_animation@1")
                    .unwrap()["clips"]
                    .as_object_mut()
                    .unwrap()
                    .remove("move");
            }
            "hud" => {
                scene
                    .entities
                    .get_mut(fixture::HUD)
                    .unwrap()
                    .components
                    .get_mut("engine.ui@1")
                    .unwrap()["binding"]["pointer"] = json!("/missing")
            }
            "input" => {
                scene
                    .entities
                    .get_mut(fixture::ACTOR)
                    .unwrap()
                    .components
                    .get_mut("engine.input_map@1")
                    .unwrap()["bindings"] = json!([])
            }
            "inert_input" => {
                scene
                    .entities
                    .get_mut(fixture::ACTOR)
                    .unwrap()
                    .components
                    .get_mut("engine.input_map@1")
                    .unwrap()["bindings"][0]["value"] = json!(0.);
            }
            "navigation" => {
                scene
                    .entities
                    .get_mut(fixture::ACTOR)
                    .unwrap()
                    .components
                    .insert("engine.navigation_agent2d@1".into(), json!({}));
            }
            "body" => {
                scene
                    .entities
                    .get_mut(fixture::ACTOR)
                    .unwrap()
                    .components
                    .get_mut("engine.rigid_body2d@1")
                    .unwrap()["kind"] = json!("dynamic")
            }
            _ => unreachable!(),
        }
        let diagnostics = validate_character_wiring(&scene, "pause");
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == code && d.path.starts_with("/entities")),
            "{kind}: {diagnostics:?}"
        );
        assert!(
            fixture::builder().unwrap().build(scene, 71).is_err(),
            "{kind}"
        );
    }
}
#[test]
fn missing_plugins_pause_and_duplicate_installations_fail_explicitly() {
    let mut builder = engine_core::EngineBuilder::new();
    assert!(
        builder
            .add_plugin(ControllableCharacterPlugin)
            .err()
            .unwrap()
            .contains("Physics2dPlugin")
    );
    let mut builder = engine_core::EngineBuilder::new();
    builder
        .add_plugin(engine_physics2d::Physics2dPlugin)
        .unwrap();
    builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
    assert!(
        builder
            .add_plugin(ControllableCharacterPlugin)
            .err()
            .unwrap()
            .contains("player controls")
    );
    let mut builder = fixture::builder().unwrap();
    assert!(builder.add_plugin(ControllableCharacterPlugin).is_err());
}
