//! Exact diagnostics are a public contract, including order on multiply-invalid input.
use engine_model::{Diagnostic, EntityDef, Scene, default_registry};
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn numeric_diagnostics_retain_order_paths_and_messages() {
    let registry = default_registry();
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
            "engine.transform3d@1",
            &json!({
                "translation":[-100001,0,100001], "scale":[0,1001,1], "rotation":[0,0,0,0]
            })
        ),
        vec![
            number("/translation/0", "-100000", "100000"),
            number("/translation/2", "-100000", "100000"),
            number("/scale/0", "0.001", "1000"),
            number("/scale/1", "0.001", "1000"),
            Diagnostic::new(
                "invalid_rotation",
                "/rotation",
                "Rotation must be a finite, normalized XYZW quaternion (squared norm within 0.001 of 1)."
            ),
        ]
    );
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

#[test]
fn scene_numeric_paths_keep_escaped_entity_prefixes() {
    let scene = Scene {
        schema_version: 1,
        id: "a1000000-0000-4000-8000-000000000000".into(),
        label: "Diagnostic paths".into(),
        entities: BTreeMap::from([(
            "bad~/id".into(),
            EntityDef {
                label: "Invalid transform".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    json!({
                        "translation":[100001,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]
                    }),
                )]),
            },
        )]),
    };
    assert_eq!(
        scene.validate_with_registry(&default_registry()),
        vec![
            Diagnostic::new(
                "invalid_id",
                "/entities/bad~0~1id",
                "IDs must be lowercase, hyphenated UUID strings."
            ),
            Diagnostic::new(
                "number_out_of_range",
                "/entities/bad~0~1id/components/engine.transform3d@1/translation/0",
                "Expected a finite number in [-100000, 100000]."
            ),
        ]
    );
}

#[test]
fn reused_paths_preserve_raw_callback_inputs_and_owned_errors() {
    use engine_model::ComponentRegistry;
    use std::sync::{Arc, Mutex};
    let received = Arc::new(Mutex::new(Vec::new()));
    let mut registry = ComponentRegistry::new();
    // Registration/storage order must not determine callback or error order.
    for name in ["z@1", "a.long~/component@1"] {
        let received = received.clone();
        registry
            .register_raw(name, json!({}), move |_, path| {
                received.lock().unwrap().push(path.to_owned());
                vec![Diagnostic::new(
                    "raw_error",
                    path,
                    "Retained callback diagnostic",
                )]
            })
            .unwrap();
    }
    let first = "a1000000-0000-4000-8000-000000000001";
    let second = "a1000000-0000-4000-8000-000000000002";
    let scene = Scene {
        schema_version: 1,
        id: "a1000000-0000-4000-8000-000000000000".into(),
        label: "Diagnostic buffer reuse".into(),
        entities: BTreeMap::from([
            (
                first.into(),
                EntityDef {
                    label: "First".into(),
                    parent: None,
                    components: BTreeMap::from([
                        ("a.long~/component@1".into(), json!({})),
                        ("z@1".into(), json!({})),
                        ("zz/unknown@1".into(), json!({})),
                    ]),
                },
            ),
            (
                second.into(),
                EntityDef {
                    label: "Second".into(),
                    parent: None,
                    components: BTreeMap::from([("z@1".into(), json!({}))]),
                },
            ),
        ]),
    };
    let paths = [
        format!("/entities/{first}/components/a.long~0~1component@1"),
        format!("/entities/{first}/components/z@1"),
        format!("/entities/{second}/components/z@1"),
    ];
    let errors = scene.validate_with_registry(&registry);
    assert_eq!(*received.lock().unwrap(), paths);
    assert_eq!(
        errors,
        vec![
            Diagnostic::new("raw_error", &paths[0], "Retained callback diagnostic"),
            Diagnostic::new("raw_error", &paths[1], "Retained callback diagnostic"),
            Diagnostic::new(
                "unknown_component",
                format!("/entities/{first}/components/zz~1unknown@1"),
                "Component zz/unknown@1 is not registered."
            ),
            Diagnostic::new("raw_error", &paths[2], "Retained callback diagnostic"),
        ]
    );
}
