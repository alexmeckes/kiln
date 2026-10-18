use engine_model::{ComponentRegistry, Diagnostic, EntityDef, Scene, ValidationContext};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

const FIRST: &str = "a1000000-0000-4000-8000-000000000001";
const SECOND: &str = "a1000000-0000-4000-8000-000000000002";
const COMPONENT: &str = "fixture.counted@1";
const ALIAS: &str = "fixture.alias@1";
thread_local! {
    static DECODES: Cell<usize> = const { Cell::new(0) };
    static VALIDATIONS: Cell<usize> = const { Cell::new(0) };
}
#[derive(Debug)]
struct Counted {
    value: i32,
}
impl<'de> Deserialize<'de> for Counted {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        DECODES.with(|count| count.set(count.get() + 1));
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            value: i32,
        }
        Fields::deserialize(input).map(|fields| Self {
            value: fields.value,
        })
    }
}
#[derive(Deserialize)]
struct Other {
    value: i32,
}
fn validate(value: &Counted) -> Result<(), String> {
    VALIDATIONS.with(|count| count.set(count.get() + 1));
    if value.value < 0 {
        Err("Value must be nonnegative".into())
    } else {
        Ok(())
    }
}
fn reset_counts() {
    DECODES.with(|count| count.set(0));
    VALIDATIONS.with(|count| count.set(0));
}
fn counts() -> (usize, usize) {
    (DECODES.with(Cell::get), VALIDATIONS.with(Cell::get))
}
fn scene(value: Value) -> Scene {
    Scene {
        schema_version: 1,
        id: "a1000000-0000-4000-8000-000000000000".into(),
        label: "Validation fixture".into(),
        entities: BTreeMap::from([(
            FIRST.into(),
            EntityDef {
                label: "First".into(),
                parent: None,
                components: BTreeMap::from([(COMPONENT.into(), value)]),
            },
        )]),
    }
}
fn registry() -> ComponentRegistry {
    let mut registry = ComponentRegistry::new();
    registry
        .register::<Counted>(COMPONENT, json!({}), validate)
        .unwrap();
    registry
}
fn cross_check(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    let first = context
        .decode::<Counted>(FIRST, COMPONENT)
        .unwrap()
        .unwrap();
    let again = context
        .decode::<Counted>(FIRST, COMPONENT)
        .unwrap()
        .unwrap();
    assert!(Rc::ptr_eq(&first, &again));
    if first.value < 0 {
        vec![Diagnostic::new(
            "cross_rule",
            "/entities",
            "Negative value also violates cross rule",
        )]
    } else {
        Vec::new()
    }
}

#[test]
fn reuse_keeps_semantic_failures_diagnostic_order_catalog_and_standalone_validation() {
    let mut ordinary = registry();
    ordinary
        .register_scene_validator("a.raw@1", |_| {
            vec![Diagnostic::new(
                "raw_rule",
                "/entities",
                "Raw validator ran",
            )]
        })
        .unwrap();
    ordinary
        .register_context_scene_validator("b.context@1", cross_check)
        .unwrap();
    let mut cached = ordinary.clone();
    cached.cache_component_decode::<Counted>(COMPONENT).unwrap();
    assert_eq!(ordinary.catalog(), cached.catalog());
    let scene = scene(json!({"value":-1}));
    reset_counts();
    let expected = scene.validate_with_registry(&ordinary);
    assert_eq!(counts(), (2, 1));
    reset_counts();
    let actual = scene.validate_with_registry(&cached);
    assert_eq!(actual, expected);
    assert_eq!(
        counts(),
        (1, 1),
        "Decode reused, semantic validator still executes"
    );
    assert_eq!(
        actual
            .iter()
            .map(|item| item.code.as_str())
            .collect::<Vec<_>>(),
        ["invalid_component", "raw_rule", "cross_rule"]
    );
    reset_counts();
    assert_eq!(
        cached.validate_component(COMPONENT, &json!({"value":-1})),
        vec![Diagnostic::new(
            "invalid_component",
            "",
            "Value must be nonnegative"
        )]
    );
    assert_eq!(counts(), (1, 1));
}

#[test]
fn every_invocation_redecodes_changed_source_and_reruns_semantics() {
    let mut registry = registry();
    registry
        .cache_component_decode::<Counted>(COMPONENT)
        .unwrap();
    registry
        .register_context_scene_validator("cross@1", cross_check)
        .unwrap();
    let mut scene = scene(json!({"value":1}));
    reset_counts();
    assert!(scene.validate_with_registry(&registry).is_empty());
    scene
        .entities
        .get_mut(FIRST)
        .unwrap()
        .components
        .insert(COMPONENT.into(), json!({"value":-2}));
    let diagnostics = scene.validate_with_registry(&registry);
    assert_eq!(diagnostics.len(), 2);
    assert_eq!(
        counts(),
        (2, 2),
        "No validation or typed value persists between calls"
    );
}

#[test]
fn failed_decodes_are_reused_but_keep_original_serde_diagnostics() {
    let mut registry = registry();
    registry
        .register_context_scene_validator("cross@1", |context| {
            let first = context.decode::<Counted>(FIRST, COMPONENT).unwrap_err();
            let again = context.decode::<Counted>(FIRST, COMPONENT).unwrap_err();
            assert_eq!(first, again);
            Vec::new()
        })
        .unwrap();
    let scene = scene(json!({"value":"wrong type"}));
    let expected = scene.validate_with_registry(&registry);
    registry
        .cache_component_decode::<Counted>(COMPONENT)
        .unwrap();
    reset_counts();
    assert_eq!(scene.validate_with_registry(&registry), expected);
    assert_eq!(counts(), (1, 0));
}

#[test]
fn keys_include_entity_component_and_requested_type_and_raw_contract_is_unchanged() {
    let mut registry = registry();
    registry
        .register::<Counted>(ALIAS, json!({}), validate)
        .unwrap();
    registry
        .register_raw("fixture.raw@1", json!({}), |_, path| {
            vec![Diagnostic::new("raw", path, "Raw remains raw")]
        })
        .unwrap();
    assert!(registry.cache_component_decode::<Other>(COMPONENT).is_err());
    assert!(
        registry
            .cache_component_decode::<Counted>("fixture.raw@1")
            .is_err()
    );
    assert!(
        registry
            .cache_component_decode::<Counted>("missing@1")
            .is_err()
    );
    registry
        .cache_component_decode::<Counted>(COMPONENT)
        .unwrap();
    registry.cache_component_decode::<Counted>(ALIAS).unwrap();
    registry
        .register_context_scene_validator("keys@1", |context| {
            assert_eq!(
                context
                    .decode::<Counted>(FIRST, COMPONENT)
                    .unwrap()
                    .unwrap()
                    .value,
                1
            );
            assert_eq!(
                context
                    .decode::<Counted>(FIRST, ALIAS)
                    .unwrap()
                    .unwrap()
                    .value,
                2
            );
            assert_eq!(
                context
                    .decode::<Counted>(SECOND, COMPONENT)
                    .unwrap()
                    .unwrap()
                    .value,
                3
            );
            assert_eq!(
                context
                    .decode::<Other>(FIRST, COMPONENT)
                    .unwrap()
                    .unwrap()
                    .value,
                1
            );
            assert!(context.decode::<Other>(SECOND, ALIAS).unwrap().is_none());
            Vec::new()
        })
        .unwrap();
    let mut scene = scene(json!({"value":1}));
    scene
        .entities
        .get_mut(FIRST)
        .unwrap()
        .components
        .insert(ALIAS.into(), json!({"value":2}));
    scene
        .entities
        .get_mut(FIRST)
        .unwrap()
        .components
        .insert("fixture.raw@1".into(), json!({}));
    scene.entities.insert(
        SECOND.into(),
        EntityDef {
            label: "Second".into(),
            parent: None,
            components: BTreeMap::from([(COMPONENT.into(), json!({"value":3}))]),
        },
    );
    reset_counts();
    let diagnostics = scene.validate_with_registry(&registry);
    assert_eq!(counts(), (3, 3));
    assert_eq!(
        diagnostics,
        vec![Diagnostic::new(
            "raw",
            format!("/entities/{FIRST}/components/fixture.raw@1"),
            "Raw remains raw"
        )]
    );
}

#[test]
fn absent_types_still_run_validators_and_new_unregistered_sources_are_observed() {
    let mut registry = ComponentRegistry::new();
    registry
        .register_context_scene_validator("fixture.observe@1", |context| {
            VALIDATIONS.with(|count| count.set(count.get() + 1));
            assert!(
                context
                    .decode::<Counted>("missing", COMPONENT)
                    .unwrap()
                    .is_none()
            );
            match context.decode::<Counted>(FIRST, COMPONENT) {
                Ok(Some(value)) => vec![Diagnostic::new("observed", "/", value.value.to_string())],
                Ok(None) => vec![Diagnostic::new("absent", "/", "No source")],
                Err(error) => vec![Diagnostic::new("decode_error", "/", error)],
            }
        })
        .unwrap();
    let mut source = scene(json!({"value":7}));
    source.entities.get_mut(FIRST).unwrap().components.clear();
    reset_counts();
    assert_eq!(source.validate_with_registry(&registry)[0].code, "absent");
    source
        .entities
        .get_mut(FIRST)
        .unwrap()
        .components
        .insert(COMPONENT.into(), json!({"value":7}));
    let diagnostics = source.validate_with_registry(&registry);
    // Context lookup observes authored values even without a registry entry.
    assert_eq!(diagnostics[0].code, "unknown_component");
    assert_eq!(diagnostics[1], Diagnostic::new("observed", "/", "7"));
    source
        .entities
        .get_mut(FIRST)
        .unwrap()
        .components
        .insert(COMPONENT.into(), json!({"value":"bad"}));
    assert_eq!(
        source.validate_with_registry(&registry)[1].code,
        "decode_error"
    );
    source.entities.get_mut(FIRST).unwrap().components.clear();
    assert_eq!(source.validate_with_registry(&registry)[0].code, "absent");
    assert_eq!(counts(), (2, 4));
}

#[test]
fn equal_values_in_distinct_slots_do_not_share_without_explicit_opt_in() {
    let mut registry = registry();
    registry
        .register::<Counted>(ALIAS, json!({}), validate)
        .unwrap();
    registry
        .cache_component_decode::<Counted>(COMPONENT)
        .unwrap();
    registry.cache_component_decode::<Counted>(ALIAS).unwrap();
    registry
        .register_context_scene_validator("slots@1", |context| {
            let first = context
                .decode::<Counted>(FIRST, COMPONENT)
                .unwrap()
                .unwrap();
            let alias = context.decode::<Counted>(FIRST, ALIAS).unwrap().unwrap();
            let second = context
                .decode::<Counted>(SECOND, COMPONENT)
                .unwrap()
                .unwrap();
            assert!(!Rc::ptr_eq(&first, &alias));
            assert!(!Rc::ptr_eq(&first, &second));
            assert!(Rc::ptr_eq(
                &first,
                &context
                    .decode::<Counted>(FIRST, COMPONENT)
                    .unwrap()
                    .unwrap()
            ));
            Vec::new()
        })
        .unwrap();
    let mut scene = scene(json!({"value":1}));
    scene
        .entities
        .get_mut(FIRST)
        .unwrap()
        .components
        .insert(ALIAS.into(), json!({"value":1}));
    scene
        .entities
        .insert(SECOND.into(), scene.entities[FIRST].clone());
    reset_counts();
    assert!(scene.validate_with_registry(&registry).is_empty());
    assert_eq!(counts(), (4, 4));
}

#[test]
fn identical_decode_sharing_preserves_per_entity_diagnostics_and_fresh_observations() {
    let mut ordinary = registry();
    ordinary
        .cache_component_decode::<Counted>(COMPONENT)
        .unwrap();
    let mut shared = ordinary.clone();
    shared
        .share_identical_component_decode::<Counted>(COMPONENT)
        .unwrap();
    assert_eq!(ordinary.catalog(), shared.catalog());
    for value in [
        json!({"value": 7}),
        json!({"value": -1}),
        json!({"value": "bad"}),
    ] {
        let mut scene = scene(value);
        scene
            .entities
            .insert(SECOND.into(), scene.entities[FIRST].clone());
        reset_counts();
        let expected = scene.validate_with_registry(&ordinary);
        let validations = counts().1;
        assert_eq!(
            counts().0,
            2,
            "Per-entity cache alone does not share decodes"
        );
        reset_counts();
        assert_eq!(scene.validate_with_registry(&shared), expected);
        assert_eq!(counts(), (1, validations));
        assert_eq!(scene.validate_with_registry(&shared), expected);
        assert_eq!(
            counts(),
            (2, validations * 2),
            "No reuse across validation calls"
        );
        scene
            .entities
            .get_mut(SECOND)
            .unwrap()
            .components
            .insert(COMPONENT.into(), json!({"value": 8}));
        reset_counts();
        let actual = scene.validate_with_registry(&shared);
        assert_eq!(counts().0, 2, "A changed entity decodes independently");
        assert_eq!(actual, scene.validate_with_registry(&ordinary));
    }
}

#[test]
fn identical_decode_sharing_is_explicit_and_scoped_to_registered_type_and_name() {
    let mut registry = registry();
    registry
        .register::<Counted>(ALIAS, json!({}), validate)
        .unwrap();
    registry
        .register_raw("fixture.raw@1", json!({}), |_, _| vec![])
        .unwrap();
    assert!(
        registry
            .share_identical_component_decode::<Other>(COMPONENT)
            .is_err()
    );
    assert!(
        registry
            .share_identical_component_decode::<Counted>("fixture.raw@1")
            .is_err()
    );
    assert!(
        registry
            .share_identical_component_decode::<Counted>("missing@1")
            .is_err()
    );
    registry
        .share_identical_component_decode::<Counted>(COMPONENT)
        .unwrap();
    registry.cache_component_decode::<Counted>(ALIAS).unwrap();
    registry
        .register_context_scene_validator("compare@1", |context| {
            let a = context
                .decode::<Counted>(FIRST, COMPONENT)
                .unwrap()
                .unwrap();
            let b = context
                .decode::<Counted>(SECOND, COMPONENT)
                .unwrap()
                .unwrap();
            assert!(Rc::ptr_eq(&a, &b));
            let a = context.decode::<Counted>(FIRST, ALIAS).unwrap().unwrap();
            let b = context.decode::<Counted>(SECOND, ALIAS).unwrap().unwrap();
            assert!(!Rc::ptr_eq(&a, &b));
            let a = context.decode::<Other>(FIRST, COMPONENT).unwrap().unwrap();
            let b = context.decode::<Other>(SECOND, COMPONENT).unwrap().unwrap();
            assert!(!Rc::ptr_eq(&a, &b));
            vec![]
        })
        .unwrap();
    let mut scene = scene(json!({"value": 7}));
    scene
        .entities
        .get_mut(FIRST)
        .unwrap()
        .components
        .insert(ALIAS.into(), json!({"value": 7}));
    scene
        .entities
        .insert(SECOND.into(), scene.entities[FIRST].clone());
    reset_counts();
    assert!(scene.validate_with_registry(&registry).is_empty());
    assert_eq!(counts(), (3, 4));
}

#[test]
fn identical_decode_sharing_preserves_nested_numeric_representation_and_signed_zero() {
    #[derive(Deserialize)]
    struct Numeric {
        values: Vec<Value>,
    }
    let mut registry = ComponentRegistry::new();
    registry
        .register::<Numeric>(COMPONENT, json!({}), |_| Ok(()))
        .unwrap();
    registry
        .share_identical_component_decode::<Numeric>(COMPONENT)
        .unwrap();
    registry
        .register_context_scene_validator("numeric@1", |context| {
            let a = context
                .decode::<Numeric>(FIRST, COMPONENT)
                .unwrap()
                .unwrap();
            let b = context
                .decode::<Numeric>(SECOND, COMPONENT)
                .unwrap()
                .unwrap();
            assert!(
                !Rc::ptr_eq(&a, &b),
                "Different numeric representations must not alias"
            );
            for (id, decoded) in [(FIRST, a), (SECOND, b)] {
                let raw = &context.scene().entities[id].components[COMPONENT]["values"][0];
                assert_eq!(decoded.values[0].is_f64(), raw.is_f64());
                assert_eq!(
                    decoded.values[0].as_f64().unwrap().to_bits(),
                    raw.as_f64().unwrap().to_bits()
                );
            }
            vec![]
        })
        .unwrap();
    for (a, b) in [(json!(-0.0), json!(0.0)), (json!(1), json!(1.0))] {
        let mut scene = scene(json!({"values": [a]}));
        scene.entities.insert(
            SECOND.into(),
            EntityDef {
                label: "Second".into(),
                parent: None,
                components: BTreeMap::from([(COMPONENT.into(), json!({"values": [b]}))]),
            },
        );
        assert!(scene.validate_with_registry(&registry).is_empty());
    }
}
