use engine_model::{
    AssetKind, AssetPathSegment as Path, AssetReferenceDeclaration as Declaration,
    ComponentRegistry, EntityDef, Scene,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const COMPONENT: &str = "demo.assets@1";
const ENTITY: &str = "10000000-0000-4000-8000-000000000002";

fn hash() -> String {
    "a".repeat(64)
}

fn register(registry: &mut ComponentRegistry, name: &str) {
    registry
        .register_raw(name, json!({"fields":{}}), |_, _| vec![])
        .unwrap();
}

fn registry(declarations: Vec<Declaration>) -> ComponentRegistry {
    let mut registry = ComponentRegistry::new();
    register(&mut registry, COMPONENT);
    registry
        .register_component_asset_references(COMPONENT, declarations)
        .unwrap();
    registry
}

fn declaration(kind: AssetKind, path: Vec<Path>) -> Declaration {
    Declaration::new(kind, path)
}

fn entity(value: Value) -> EntityDef {
    EntityDef {
        label: "Assets".into(),
        parent: None,
        components: BTreeMap::from([(COMPONENT.into(), value)]),
    }
}

#[test]
fn nested_dormant_references_use_literal_keys_and_escaped_concrete_pointers() {
    let registry = registry(vec![
        declaration(
            AssetKind::Audio,
            vec![
                Path::field("cues"),
                Path::object_values(4),
                Path::field("variants"),
                Path::array_items(4),
                Path::field("asset"),
            ],
        ),
        declaration(AssetKind::Texture, vec![Path::field("*")]),
    ]);
    let refs = registry
        .component_asset_references(
            COMPONENT,
            &json!({
                "cues":{"idle/~":{"variants":[{"asset":hash()},{"asset":"b".repeat(64)}]}},
                "*":hash(), "unrelated_hash":hash(), "active":false,
            }),
        )
        .unwrap();
    assert_eq!(
        refs.iter().map(|r| r.field.as_str()).collect::<Vec<_>>(),
        [
            "/*",
            "/cues/idle~1~0/variants/0/asset",
            "/cues/idle~1~0/variants/1/asset"
        ]
    );
    assert_eq!(refs[0].kind, AssetKind::Texture);
    assert_eq!(refs[1].kind, AssetKind::Audio);
    assert!(refs.iter().all(|r| r.component == COMPONENT));
}

#[test]
fn optional_missing_and_null_skip_but_present_invalid_shapes_fail_precisely() {
    let registry = registry(vec![declaration(
        AssetKind::Texture,
        vec![Path::optional_field("atlas"), Path::field("asset")],
    )]);
    for value in [json!({}), json!({"atlas":null})] {
        assert!(
            registry
                .component_asset_references(COMPONENT, &value)
                .unwrap()
                .is_empty()
        );
    }
    for (value, code, path) in [
        (json!({"atlas":[]}), "asset_reference_shape", "/atlas"),
        (
            json!({"atlas":{}}),
            "asset_reference_missing",
            "/atlas/asset",
        ),
        (
            json!({"atlas":{"asset":null}}),
            "invalid_asset_id",
            "/atlas/asset",
        ),
        (
            json!({"atlas":{"asset":"A".repeat(64)}}),
            "invalid_asset_id",
            "/atlas/asset",
        ),
        (
            json!({"atlas":{"asset":42}}),
            "invalid_asset_id",
            "/atlas/asset",
        ),
    ] {
        let errors = registry
            .component_asset_references(COMPONENT, &value)
            .unwrap_err();
        assert_eq!((&*errors[0].code, &*errors[0].path), (code, path));
    }
}

#[test]
fn collection_shapes_and_bounds_fail_without_partial_dependency_lists() {
    let registry = registry(vec![declaration(
        AssetKind::Mesh,
        vec![Path::field("assets"), Path::array_items(2)],
    )]);
    for (value, code, path) in [
        (json!({"assets":{}}), "asset_reference_shape", "/assets"),
        (
            json!({"assets":[hash(),hash(),hash()]}),
            "asset_reference_limit",
            "/assets",
        ),
        (
            json!({"assets":[hash(),"broken"]}),
            "invalid_asset_id",
            "/assets/1",
        ),
    ] {
        let errors = registry
            .component_asset_references(COMPONENT, &value)
            .unwrap_err();
        assert_eq!((&*errors[0].code, &*errors[0].path), (code, path));
    }
    let map_registry = registry_for_map();
    assert_eq!(
        map_registry
            .component_asset_references(COMPONENT, &json!([]))
            .unwrap_err()[0]
            .code,
        "asset_reference_shape"
    );
}

fn registry_for_map() -> ComponentRegistry {
    registry(vec![declaration(
        AssetKind::Texture,
        vec![Path::object_values(2)],
    )])
}

#[test]
fn registration_rejects_forged_metadata_overlaps_and_impossible_contracts() {
    let mut registry = ComponentRegistry::new();
    assert!(
        registry
            .register_raw(COMPONENT, json!({"asset_references":[]}), |_, _| vec![])
            .is_err()
    );
    assert!(
        registry
            .register_component_asset_references(COMPONENT, vec![])
            .is_err()
    );
    register(&mut registry, COMPONENT);
    for paths in [
        vec![vec![]],
        vec![vec![Path::array_items(0)]],
        vec![vec![Path::object_values(4097)]],
        vec![vec![Path::field("a"); 17]],
        vec![vec![Path::field("x")], vec![Path::optional_field("x")]],
        vec![
            vec![Path::field("x")],
            vec![Path::field("x"), Path::field("y")],
        ],
        vec![vec![Path::object_values(4)], vec![Path::field("x")]],
        vec![
            vec![Path::array_items(4), Path::field("x")],
            vec![Path::object_values(4), Path::field("y")],
        ],
    ] {
        let declarations = paths
            .into_iter()
            .enumerate()
            .map(|(i, path)| {
                declaration(
                    if i == 0 {
                        AssetKind::Texture
                    } else {
                        AssetKind::Audio
                    },
                    path,
                )
            })
            .collect();
        assert!(
            registry
                .register_component_asset_references(COMPONENT, declarations)
                .is_err()
        );
    }
    registry
        .register_component_asset_references(
            COMPONENT,
            vec![
                declaration(
                    AssetKind::Texture,
                    vec![Path::object_values(4), Path::field("color")],
                ),
                declaration(
                    AssetKind::Audio,
                    vec![Path::field("x"), Path::field("sound")],
                ),
            ],
        )
        .unwrap();
    assert!(
        registry
            .register_component_asset_references(
                COMPONENT,
                vec![declaration(AssetKind::Mesh, vec![Path::field("other")])]
            )
            .is_err()
    );
}

#[test]
fn catalog_is_authoritative_order_independent_and_removed_with_component() {
    let declarations = vec![
        declaration(AssetKind::Texture, vec![Path::optional_field("color")]),
        declaration(AssetKind::Audio, vec![Path::field("sound")]),
    ];
    let mut original = registry(declarations.clone());
    let reversed = registry(declarations.into_iter().rev().collect());
    assert_eq!(original.catalog(), reversed.catalog());
    let cloned = original.clone();
    original.remove(COMPONENT);
    register(&mut original, COMPONENT);
    assert_eq!(
        original.catalog()["components"][COMPONENT]["asset_references"],
        json!([])
    );
    assert_eq!(
        cloned.catalog()["components"][COMPONENT]["asset_references"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        cloned.catalog()["asset_reference_limits"]["semantic_version"],
        1
    );
    assert!(
        original
            .component_asset_references(COMPONENT, &json!({"sound":"not a hash"}))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn entity_resolution_shares_budget_across_components() {
    let declaration = declaration(
        AssetKind::Texture,
        vec![Path::field("assets"), Path::array_items(4096)],
    );
    let mut registry = registry(vec![declaration.clone()]);
    register(&mut registry, "demo.more@1");
    registry
        .register_component_asset_references("demo.more@1", vec![declaration])
        .unwrap();
    let mut entity = entity(json!({"assets":vec![hash();2048]}));
    entity
        .components
        .insert("demo.more@1".into(), json!({"assets":vec![hash();2049]}));
    let errors = registry.entity_asset_references(&entity).unwrap_err();
    assert_eq!(errors[0].code, "asset_reference_limit");
    assert_eq!(errors[0].path, "/components/demo.more@1/assets/2048");
}

#[test]
fn empty_traversal_and_dynamic_pointer_lengths_are_bounded() {
    let registry = registry(vec![declaration(
        AssetKind::Texture,
        vec![
            Path::field("rows"),
            Path::array_items(4096),
            Path::array_items(32),
            Path::optional_field("asset"),
        ],
    )]);
    let value = json!({"rows":vec![vec![json!({});32];2048]});
    let errors = registry
        .component_asset_references(COMPONENT, &value)
        .unwrap_err();
    assert_eq!(errors[0].code, "asset_reference_limit");
    assert!(errors[0].message.contains("visited"));
    let map_registry = registry_for_map();
    for key in ["x".repeat(1024), "~".repeat(512)] {
        let value = Value::Object(serde_json::Map::from_iter([(key, json!(hash()))]));
        let error = &map_registry
            .component_asset_references(COMPONENT, &value)
            .unwrap_err()[0];
        assert_eq!(error.code, "asset_reference_limit");
        assert_eq!(error.path, "");
    }
}

#[test]
fn scene_and_standalone_validation_enforce_declared_hashes_without_asset_io() {
    let registry = registry(vec![declaration(
        AssetKind::Texture,
        vec![Path::field("texture")],
    )]);
    assert_eq!(
        registry.validate_component(COMPONENT, &json!({"texture":"bad"}))[0].path,
        "/texture"
    );
    let mut scene = Scene {
        schema_version: 1,
        id: "10000000-0000-4000-8000-000000000001".into(),
        label: "References".into(),
        entities: BTreeMap::from([(ENTITY.into(), entity(json!({"texture":"bad"})))]),
    };
    let errors = scene.validate_with_registry(&registry);
    assert_eq!(
        errors[0].path,
        format!("/entities/{ENTITY}/components/{COMPONENT}/texture")
    );
    assert!(
        Scene::from_json_with_registry(&serde_json::to_string(&scene).unwrap(), &registry).is_err()
    );
    scene
        .entities
        .get_mut(ENTITY)
        .unwrap()
        .components
        .get_mut(COMPONENT)
        .unwrap()["texture"] = json!(hash());
    assert!(scene.validate_with_registry(&registry).is_empty());
}

#[test]
fn builtin_dependencies_are_registered_including_optional_material_maps() {
    let registry = engine_model::builtin_registry();
    for (component, field, kind) in [
        ("engine.mesh@1", "asset", AssetKind::Mesh),
        ("engine.sprite@1", "texture", AssetKind::Texture),
        ("engine.tilemap@1", "texture", AssetKind::Texture),
        ("engine.material@1", "normal_texture", AssetKind::Texture),
    ] {
        let value = Value::Object(serde_json::Map::from_iter([(field.into(), json!(hash()))]));
        let refs = registry
            .component_asset_references(component, &value)
            .unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].kind, kind);
        assert_eq!(refs[0].field, format!("/{field}"));
    }
}

#[test]
fn entity_errors_preserve_escaped_component_prefixes() {
    let name = "demo~/assets@1";
    let mut registry = ComponentRegistry::new();
    let source = EntityDef {
        label: "Errors".into(),
        parent: None,
        components: BTreeMap::from([(name.into(), json!({"image":false}))]),
    };
    assert_eq!(
        registry.entity_asset_references(&source).unwrap_err(),
        vec![engine_model::Diagnostic::new(
            "unknown_component",
            "/components/demo~0~1assets@1",
            "Component demo~/assets@1 is not registered.",
        )]
    );
    register(&mut registry, name);
    registry
        .register_component_asset_references(
            name,
            vec![declaration(AssetKind::Texture, vec![Path::field("image")])],
        )
        .unwrap();
    let mut expected = registry
        .component_asset_references(name, &source.components[name])
        .unwrap_err();
    for diagnostic in &mut expected {
        diagnostic.path = format!("/components/demo~0~1assets@1{}", diagnostic.path);
    }
    assert_eq!(
        registry.entity_asset_references(&source).unwrap_err(),
        expected
    );
}

#[test]
fn validation_only_walk_matches_collected_errors_and_shared_entity_limits() {
    let declarations = vec![declaration(
        AssetKind::Texture,
        vec![Path::field("items"), Path::array_items(4096)],
    )];
    let mut registry = registry(declarations.clone());
    register(&mut registry, "demo.more_assets@1");
    registry
        .register_component_asset_references("demo.more_assets@1", declarations)
        .unwrap();
    for value in [
        json!({"items":[]}),
        json!({"items":[hash(), hash()]}),
        json!({"items":[hash(), "invalid"]}),
        json!({"items":null}),
        json!({}),
        json!({"items":vec![hash();4097]}),
    ] {
        assert_eq!(
            registry.validate_component(COMPONENT, &value),
            registry
                .component_asset_references(COMPONENT, &value)
                .err()
                .unwrap_or_default()
        );
    }
    for count in [2048, 2049] {
        let mut source = entity(json!({"items":vec![hash();count]}));
        source.components.insert(
            "demo.more_assets@1".into(),
            json!({"items":vec![hash();count]}),
        );
        let expected = registry
            .entity_asset_references(&source)
            .err()
            .unwrap_or_default()
            .into_iter()
            .map(|mut diagnostic| {
                diagnostic.path = format!("/entities/{ENTITY}{}", diagnostic.path);
                diagnostic
            })
            .collect::<Vec<_>>();
        let scene = Scene {
            schema_version: 1,
            id: "10000000-0000-4000-8000-000000000001".into(),
            label: "Reference budgets".into(),
            entities: BTreeMap::from([(ENTITY.into(), source)]),
        };
        assert_eq!(scene.validate_with_registry(&registry), expected);
        assert_eq!(expected.is_empty(), count == 2048);
    }
}

#[test]
fn absent_optional_fields_still_obey_concrete_pointer_limits() {
    let registry = registry(vec![declaration(
        AssetKind::Texture,
        vec![Path::object_values(1), Path::optional_field("~/")],
    )]);
    for leaf in [json!({}), json!({"~/":null})] {
        for (parent_len, message) in [
            (1019, None),
            (
                1020,
                Some("Escaped asset reference pointer exceeds 1024 bytes."),
            ),
            (
                1022,
                Some("Concrete asset reference pointer exceeds 1024 bytes."),
            ),
        ] {
            let key = "x".repeat(parent_len - 1);
            let value = Value::Object(serde_json::Map::from_iter([(key.clone(), leaf.clone())]));
            let result = registry.component_asset_references(COMPONENT, &value);
            if let Some(message) = message {
                let errors = result.unwrap_err();
                assert_eq!(errors.len(), 1);
                assert_eq!(errors[0].code, "asset_reference_limit");
                assert_eq!(errors[0].path, format!("/{key}"));
                assert_eq!(errors[0].message, message);
            } else {
                assert!(result.unwrap().is_empty());
            }
        }
    }
}
