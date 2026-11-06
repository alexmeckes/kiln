#![cfg(feature = "arena-schema")]
use engine_legacy::{ENEMY, PICKUP, PLAYER, sample_scene, schema_catalog};
use engine_model::*;
use serde::Deserialize;
use serde_json::json;
fn has_code(scene: &Scene, code: &str) -> bool {
    scene
        .validate_with_registry(&engine_legacy::default_registry())
        .iter()
        .any(|diagnostic| diagnostic.code == code)
}

fn player_mut(scene: &mut Scene) -> &mut EntityDef {
    scene
        .entities
        .values_mut()
        .find(|entity| entity.components.contains_key(PLAYER))
        .unwrap()
}

#[test]
fn bundled_arena_is_valid_and_survives_canonical_roundtrip() {
    let scene = sample_scene();
    assert!(
        scene
            .validate_with_registry(&engine_legacy::default_registry())
            .is_empty()
    );
    let decoded = engine_legacy::parse_scene(&scene.to_pretty_json().unwrap()).unwrap();
    assert_eq!(
        scene.to_pretty_json().unwrap(),
        decoded.to_pretty_json().unwrap()
    );
    assert_eq!(scene.revision(), decoded.revision());
    assert_eq!(scene.revision().len(), 64);
    assert_eq!(
        scene
            .entities
            .values()
            .filter(|entity| entity.components.contains_key(PICKUP))
            .count(),
        5
    );
    assert_eq!(
        scene
            .entities
            .values()
            .filter(|entity| entity.components.contains_key(ENEMY))
            .count(),
        4
    );
}

#[test]
fn hierarchy_rejects_missing_parent_self_cycle_and_longer_cycle() {
    let mut scene = sample_scene();
    let ids: Vec<_> = scene.entities.keys().take(2).cloned().collect();
    scene.entities.get_mut(&ids[0]).unwrap().parent =
        Some("00000000-0000-4000-8000-000000000999".into());
    assert!(has_code(&scene, "missing_parent"));
    scene.entities.get_mut(&ids[0]).unwrap().parent = Some(ids[0].clone());
    assert!(has_code(&scene, "hierarchy_cycle"));
    scene.entities.get_mut(&ids[0]).unwrap().parent = Some(ids[1].clone());
    scene.entities.get_mut(&ids[1]).unwrap().parent = Some(ids[0].clone());
    assert!(has_code(&scene, "hierarchy_cycle"));
}

#[test]
fn dual_simulation_authority_is_rejected_by_the_arena_physics_authoring_schema() {
    // The `engine.body@1` + `engine.rigid_body@1` conflict moved here from the bare
    // `engine_model` default registry in 1bd7b58 (EI-463); engine_physics covers the
    // PhysicsPlugin builder route.
    let mut scene = sample_scene();
    let player = player_mut(&mut scene);
    player.components.insert(
        "engine.rigid_body@1".into(),
        json!({"kind":"dynamic","mass":1,"restitution":0,"friction":0.5,"gravity_scale":1,"velocity":[0,0,0]}),
    );
    assert!(player.components.contains_key("engine.body@1"));
    assert!(has_code(&scene, "physics_authority_conflict"));
}

#[test]
fn rejects_unknown_components_fields_and_fractional_tick_counts() {
    let original = sample_scene();
    let mut scene = original.clone();
    player_mut(&mut scene)
        .components
        .insert("game.imaginary@1".into(), json!({}));
    assert!(has_code(&scene, "unknown_component"));
    let mut scene = original.clone();
    player_mut(&mut scene).components.get_mut(PLAYER).unwrap()["dash_tick"] = json!(8);
    assert!(has_code(&scene, "invalid_component"));
    let mut scene = original;
    player_mut(&mut scene).components.get_mut(PLAYER).unwrap()["dash_ticks"] = json!(1.5);
    assert!(has_code(&scene, "invalid_component"));
}

#[test]
fn rejects_invalid_transforms_including_float_overflow() {
    let mut scene = sample_scene();
    player_mut(&mut scene)
        .components
        .get_mut(TRANSFORM)
        .unwrap()["translation"][0] = json!(1e100);
    assert!(has_code(&scene, "number_out_of_range"));
    player_mut(&mut scene)
        .components
        .get_mut(TRANSFORM)
        .unwrap()["scale"][0] = json!(0);
    assert!(has_code(&scene, "number_out_of_range"));
    player_mut(&mut scene)
        .components
        .get_mut(TRANSFORM)
        .unwrap()["rotation"] = json!([0, 0, 0, 0]);
    assert!(has_code(&scene, "invalid_rotation"));
}

#[test]
fn nonfinite_json_number_tokens_fail_during_parsing() {
    for number in ["NaN", "Infinity", "-Infinity", "1e999"] {
        let source = format!("{{\"schema_version\":{number}}}");
        let errors = engine_legacy::parse_scene(&source).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|diagnostic| diagnostic.code == "invalid_json")
        );
    }
}

#[test]
fn rejects_invalid_gameplay_dependencies_and_parameter_relationships() {
    let mut scene = sample_scene();
    let player = player_mut(&mut scene);
    player.components.get_mut(BODY).unwrap()["kind"] = json!("static");
    player.components.get_mut(PLAYER).unwrap()["cooldown_ticks"] = json!(1);
    player.components.get_mut(PLAYER).unwrap()["dash_speed"] = json!(0.5);
    assert!(has_code(&scene, "dynamic_body_required"));
    assert!(has_code(&scene, "invalid_cooldown"));
    assert!(has_code(&scene, "invalid_dash_speed"));
    player_mut(&mut scene).components.remove(SHAPE);
    assert!(has_code(&scene, "missing_component"));
}

#[test]
fn rejects_duplicate_json_keys_and_unknown_scene_fields() {
    let original = sample_scene().to_pretty_json().unwrap();
    let duplicate = original.replacen(
        "\"schema_version\": 1",
        "\"schema_version\": 1, \"schema_version\": 1",
        1,
    );
    let errors = engine_legacy::parse_scene(&duplicate).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|diagnostic| diagnostic.message.contains("duplicate object key"))
    );
    let unknown = original.replacen(
        "\"schema_version\": 1",
        "\"schema_version\": 1, \"surprise\": true",
        1,
    );
    assert!(
        engine_legacy::parse_scene(&unknown)
            .unwrap_err()
            .iter()
            .any(|diagnostic| diagnostic.code == "invalid_scene")
    );
}

#[test]
fn checks_scene_schema_ids_labels_and_player_limit() {
    let mut scene = sample_scene();
    scene.schema_version = 2;
    scene.id = "not-an-id".into();
    scene.label = " ".into();
    let player = player_mut(&mut scene).clone();
    scene
        .entities
        .insert("00000000-0000-4000-8000-000000000888".into(), player);
    for code in [
        "unsupported_schema",
        "invalid_id",
        "invalid_label",
        "multiple_players",
    ] {
        assert!(has_code(&scene, code), "missing {code}");
    }
}

#[test]
fn scene_entity_capacity_has_an_explicit_boundary() {
    let mut scene = sample_scene();
    let visual = scene
        .entities
        .values()
        .find(|entity| !entity.components.contains_key(BODY))
        .unwrap()
        .clone();
    scene.entities.clear();
    for index in 0..MAX_ENTITIES {
        scene.entities.insert(
            format!("b0000000-0000-4000-8000-{index:012x}"),
            visual.clone(),
        );
    }
    assert!(
        scene
            .validate_with_registry(&engine_legacy::default_registry())
            .is_empty()
    );
    scene
        .entities
        .insert("b0000000-0000-4000-8000-ffffffffffff".into(), visual);
    assert!(has_code(&scene, "entity_limit"));
}

#[test]
fn shape_color_and_kind_have_exact_constraints() {
    let mut scene = sample_scene();
    player_mut(&mut scene).components.get_mut(SHAPE).unwrap()["color"] =
        json!([1.00000001, 0.0, 0.0]);
    let errors = scene.validate_with_registry(&engine_legacy::default_registry());
    assert!(
        errors
            .iter()
            .any(|diagnostic| diagnostic.code == "number_out_of_range"
                && diagnostic.path.ends_with("/color/0"))
    );
    player_mut(&mut scene).components.get_mut(SHAPE).unwrap()["color"] = json!([1.0, 0.0, 0.0]);
    player_mut(&mut scene).components.get_mut(SHAPE).unwrap()["kind"] = json!("capsule");
    assert!(
        scene
            .validate_with_registry(&engine_legacy::default_registry())
            .is_empty()
    );
    player_mut(&mut scene).components.get_mut(SHAPE).unwrap()["kind"] =
        json!("unsupported_shape_kind");
    assert!(has_code(&scene, "invalid_component"));
}

#[test]
fn resource_limits_reject_work_before_expensive_component_validation() {
    let oversized = " ".repeat(MAX_JSON_BYTES + 1);
    assert_eq!(
        engine_legacy::parse_scene(&oversized).unwrap_err()[0].code,
        "input_too_large"
    );
    let mut scene = sample_scene();
    let entity = player_mut(&mut scene);
    for index in 0..MAX_COMPONENTS_PER_ENTITY {
        entity
            .components
            .insert(format!("unknown.{index}@1"), json!({}));
    }
    let diagnostics = scene.validate_with_registry(&engine_legacy::default_registry());
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "component_limit")
    );
    assert!(
        !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "unknown_component")
    );
}

#[test]
fn revision_ignores_json_key_order_but_tracks_content() {
    let scene = sample_scene();
    let mut changed = scene.clone();
    changed.label.push('!');
    assert_ne!(scene.revision(), changed.revision());
    let compact = serde_json::to_string(&scene).unwrap();
    assert_eq!(
        engine_legacy::parse_scene(&compact).unwrap().revision(),
        scene.revision()
    );
    assert_eq!(
        schema_catalog()["components"][PLAYER]["fields"]["cooldown_ticks"]["maximum"],
        36000
    );
    assert!(schema_catalog().get("$schema").is_none());
}
#[test]
fn revision_and_canonical_text_survive_javascript_number_normalization() {
    let mut source = sample_scene();
    let transform = source
        .entities
        .values_mut()
        .next()
        .unwrap()
        .components
        .get_mut(TRANSFORM)
        .unwrap();
    transform["translation"] = json!([1.0, -0.0, 0.125]);
    transform["scale"] = json!([1.0, 2.0, 1.0]);
    let mut browser = source.clone();
    let transform = browser
        .entities
        .values_mut()
        .next()
        .unwrap()
        .components
        .get_mut(TRANSFORM)
        .unwrap();
    transform["translation"] = json!([1, 0, 0.125]);
    transform["scale"] = json!([1, 2, 1]);
    assert!(
        source
            .validate_with_registry(&engine_legacy::default_registry())
            .is_empty()
    );
    assert!(
        browser
            .validate_with_registry(&engine_legacy::default_registry())
            .is_empty()
    );
    assert_eq!(source.revision(), browser.revision());
    assert_eq!(
        source.to_pretty_json().unwrap(),
        browser.to_pretty_json().unwrap()
    );
    let adjacent = f64::from_bits(0.125_f64.to_bits() + 1);
    browser
        .entities
        .values_mut()
        .next()
        .unwrap()
        .components
        .get_mut(TRANSFORM)
        .unwrap()["translation"][2] = json!(adjacent);
    assert_ne!(
        source.revision(),
        browser.revision(),
        "Adjacent f64 values must not be rounded together"
    );
}

#[test]
fn borrowed_component_decoding_preserves_complete_nested_validation() {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Nested {
        label: String,
        keys: Vec<Vec<f32>>,
    }
    fn validate(value: &Nested) -> Result<(), String> {
        if value.label.is_empty()
            || value
                .keys
                .iter()
                .flatten()
                .any(|n| !n.is_finite() || n.abs() > 10.)
        {
            Err("Invalid nested component".into())
        } else {
            Ok(())
        }
    }
    let mut registry = ComponentRegistry::new();
    registry
        .register::<Nested>("test.nested@1", json!({}), validate)
        .unwrap();
    for value in [
        json!({"label":"Valid", "keys":[[0.1, 1], [2.5]]}),
        json!({"label":"", "keys":[[1]]}),
        json!({"label":"Invalid deep value", "keys":[[1], [11]]}),
        json!({"label":"Wrong type", "keys":[["text"]]}),
        json!({"label":"Unknown field", "keys":[[1]], "unexpected":true}),
        json!({"label":"Missing keys"}),
    ] {
        let owned = serde_json::from_value::<Nested>(value.clone())
            .map_err(|error| error.to_string())
            .and_then(|component| validate(&component));
        let before = value.clone();
        let observed = registry.validate_component("test.nested@1", &value);
        match owned {
            Ok(()) => assert!(observed.is_empty()),
            Err(message) => assert_eq!(
                observed,
                vec![Diagnostic::new("invalid_component", "", message)]
            ),
        }
        assert_eq!(
            value, before,
            "Borrowed decoding must not consume or rewrite input"
        );
    }
}

#[test]
fn legacy_numeric_diagnostics_retain_order_paths_and_messages() {
    let registry = engine_legacy::default_registry();
    let number = |path, min, max| {
        Diagnostic::new(
            "number_out_of_range",
            path,
            format!("Expected a finite number in [{min}, {max}]."),
        )
    };
    let integer = |path, min, max| {
        Diagnostic::new(
            "integer_out_of_range",
            path,
            format!("Expected an integer in [{min}, {max}]."),
        )
    };
    assert_eq!(
        registry.validate_component(
            "game.player@1",
            &json!({
                "speed":101,"dash_speed":0,"dash_ticks":601,"cooldown_ticks":0,"health":10001
            })
        ),
        vec![
            number("/speed", "0.001", "100"),
            number("/dash_speed", "0.001", "100"),
            Diagnostic::new(
                "invalid_dash_speed",
                "/dash_speed",
                "Dash speed must be at least movement speed."
            ),
            integer("/dash_ticks", 1, 600),
            integer("/cooldown_ticks", 1, 36000),
            integer("/health", 1, 10000),
            Diagnostic::new(
                "invalid_cooldown",
                "/cooldown_ticks",
                "Cooldown must be at least the dash duration."
            ),
        ]
    );
    assert_eq!(registry.validate_component("engine.rigid_body@1", &json!({
        "kind":"wrong","mass":0,"restitution":2,"friction":11,"gravity_scale":-11,"velocity":[-1001,0,1001]
    })), vec![
        Diagnostic::new("invalid_component", "/kind", "Expected dynamic, fixed, or kinematic."),
        number("/mass", "0.001", "100000"), number("/restitution", "0", "1"),
        number("/friction", "0", "10"), number("/gravity_scale", "-10", "10"),
        number("/velocity/0", "-1000", "1000"), number("/velocity/2", "-1000", "1000"),
    ]);
}
