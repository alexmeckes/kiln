//! Test-only reference pinned before UUID/path/root-allocation optimization.
//! Keep the old allocation paths here: this is a behavioral oracle, not a helper
//! used by production validation. Registry validators/asset resolution are shared
//! because this optimization does not change them.
use super::*;
use std::cell::RefCell;

fn reference_validate(scene: &Scene, registry: &ComponentRegistry) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    if scene.schema_version != 1 {
        diagnostics.push(Diagnostic::new(
            "unsupported_schema",
            "/schema_version",
            "Only scene schema version 1 is supported.",
        ));
    }
    reference_id(&scene.id, "/id", &mut diagnostics);
    validate_label(&scene.label, "/label", &mut diagnostics);
    if scene.entities.len() > MAX_ENTITIES {
        diagnostics.push(Diagnostic::new(
            "entity_limit",
            "/entities",
            format!("A scene may contain at most {MAX_ENTITIES} entities."),
        ));
        return diagnostics;
    }
    let context = ValidationContext::new(scene, registry);
    // Callbacks borrow the path only for this invocation; diagnostics own
    // their strings. Reuse capacity without retaining any validation result.
    let mut component_path = String::new();
    for (id, entity) in &scene.entities {
        let path = format!("/entities/{}", reference_pointer(id));
        reference_id(id, &path, &mut diagnostics);
        if id == &scene.id {
            diagnostics.push(Diagnostic::new(
                "duplicate_id",
                &path,
                "The scene and an entity cannot share an ID.",
            ));
        }
        validate_label(&entity.label, &format!("{path}/label"), &mut diagnostics);
        if let Some(parent) = &entity.parent {
            reference_id(parent, &format!("{path}/parent"), &mut diagnostics);
            if !scene.entities.contains_key(parent) {
                diagnostics.push(Diagnostic::new(
                    "missing_parent",
                    format!("{path}/parent"),
                    format!("Parent entity {parent} does not exist."),
                ));
            }
        }
        if entity.components.len() > MAX_COMPONENTS_PER_ENTITY {
            diagnostics.push(Diagnostic::new(
                "component_limit",
                format!("{path}/components"),
                format!("At most {MAX_COMPONENTS_PER_ENTITY} components are allowed."),
            ));
            continue;
        }
        for (kind, value) in &entity.components {
            component_path.clear();
            component_path.push_str(&path);
            component_path.push_str("/components/");
            component_path.push_str(&reference_pointer(kind));
            match registry.components.get(kind) {
                Some(spec) => {
                    if spec.cache_decode {
                        let typed = spec
                            .typed
                            .as_ref()
                            .expect("Only typed components can opt in");
                        diagnostics.extend((typed.validate)(
                            &context,
                            kind,
                            value,
                            &component_path,
                        ));
                    } else {
                        diagnostics.extend((spec.validate)(value, &component_path));
                    }
                    if let Some(requires) =
                        spec.descriptor.get("requires").and_then(Value::as_array)
                    {
                        for required in requires.iter().filter_map(Value::as_str) {
                            require_component(entity, required, &path, &mut diagnostics);
                        }
                    }
                }
                None => diagnostics.push(Diagnostic::new(
                    "unknown_component",
                    &component_path,
                    format!("Component {kind} is not registered."),
                )),
            }
        }
        // One shared budget covers all component selectors on this entity.
        // Unknown components already have precise diagnostics above.
        if entity.components.keys().all(|name| registry.contains(name))
            && let Err(errors) = registry.validate_entity_asset_references(entity)
        {
            diagnostics.extend(errors.into_iter().map(|mut error| {
                error.path = format!("{path}{}", error.path);
                error
            }));
        }
    }
    reference_hierarchy(scene, &mut diagnostics);
    for validator in registry.scene_validators.values() {
        diagnostics.extend(match &validator.callback {
            SceneValidatorCallback::Raw(validate) => validate(scene),
            SceneValidatorCallback::Context(validate) => validate(&context),
        });
    }
    diagnostics
}

fn reference_hierarchy(scene: &Scene, diagnostics: &mut Vec<Diagnostic>) {
    // Iterative traversal avoids stack overflow even for a malformed deep scene.
    let mut finished = BTreeSet::<&str>::new();
    for start in scene.entities.keys() {
        let mut chain = BTreeSet::<&str>::new();
        let mut current = Some(start.as_str());
        while let Some(id) = current {
            if finished.contains(id) {
                break;
            }
            if !chain.insert(id) {
                diagnostics.push(Diagnostic::new(
                    "hierarchy_cycle",
                    format!("/entities/{}/parent", reference_pointer(id)),
                    "Entity parenting forms a cycle.",
                ));
                break;
            }
            current = scene
                .entities
                .get(id)
                .and_then(|entity| entity.parent.as_deref());
        }
        finished.extend(chain);
    }
}

fn reference_pointer(segment: &str) -> std::borrow::Cow<'_, str> {
    if segment.contains(['~', '/']) {
        std::borrow::Cow::Owned(segment.replace('~', "~0").replace('/', "~1"))
    } else {
        std::borrow::Cow::Borrowed(segment)
    }
}

fn reference_id(id: &str, path: &str, diagnostics: &mut Vec<Diagnostic>) {
    let valid = uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.hyphenated().to_string() == id);
    if !valid {
        diagnostics.push(Diagnostic::new(
            "invalid_id",
            path,
            "IDs must be lowercase, hyphenated UUID strings.",
        ));
    }
}

thread_local! {
    static CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}
fn log(entry: impl Into<String>) {
    CALLS.with(|calls| calls.borrow_mut().push(entry.into()));
}
fn take_calls() -> Vec<String> {
    CALLS.with(|calls| std::mem::take(&mut *calls.borrow_mut()))
}
const SCENE: &str = "af000000-0000-4000-8000-000000000000";
const A: &str = "af000000-0000-4000-8000-000000000001";
const B: &str = "af000000-0000-4000-8000-000000000002";
const RAW: &str = "fixture.raw/escaped~@1";
const TYPED: &str = "fixture.typed@1";
const REQUIRED: &str = "fixture.required@1";
const ASSET: &str = "fixture.asset@1";
#[derive(Debug)]
struct Probe {
    amount: i32,
}
impl<'de> Deserialize<'de> for Probe {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            amount: i32,
        }
        let value = Value::deserialize(deserializer)?;
        log(format!("decode:{value}"));
        let decoded = Wire::deserialize(&value).map_err(serde::de::Error::custom)?;
        Ok(Self {
            amount: decoded.amount,
        })
    }
}
fn validate_probe(value: &Probe) -> Result<(), String> {
    log(format!("typed:{}", value.amount));
    if (0..=9).contains(&value.amount) {
        Ok(())
    } else {
        Err("Probe amount outside zero through nine".into())
    }
}
fn registry(cached: bool) -> ComponentRegistry {
    let mut registry = ComponentRegistry::new();
    registry
        .register_raw(RAW, json!({"requires":[REQUIRED]}), |value, path| {
            log(format!("raw:{path}"));
            if value.get("error") == Some(&Value::Bool(true)) {
                vec![Diagnostic::new(
                    "fixture_raw",
                    path,
                    "Raw callback owns its path",
                )]
            } else {
                vec![]
            }
        })
        .unwrap();
    registry
        .register_raw(REQUIRED, json!({}), |_, path| {
            log(format!("required:{path}"));
            vec![]
        })
        .unwrap();
    registry
        .register::<Probe>(TYPED, json!({}), validate_probe)
        .unwrap();
    if cached {
        registry.cache_component_decode::<Probe>(TYPED).unwrap();
    }
    registry
        .register_raw(ASSET, json!({}), |_, path| {
            log(format!("asset:{path}"));
            vec![]
        })
        .unwrap();
    registry
        .register_component_asset_references(
            ASSET,
            vec![AssetReferenceDeclaration::new(
                AssetKind::Texture,
                [AssetPathSegment::field("asset/~")],
            )],
        )
        .unwrap();
    // Deliberately register callbacks in a different order from their names.
    registry
        .register_scene_validator("z.raw", |scene| {
            log("scene:z.raw");
            if scene.label.contains("report") {
                vec![Diagnostic::new(
                    "fixture_z",
                    "/scene/z",
                    "Last raw callback",
                )]
            } else {
                vec![]
            }
        })
        .unwrap();
    registry
        .register_context_scene_validator("a.context", |context| {
            log("scene:a.context");
            let mut diagnostics = vec![];
            for id in context.scene().entities.keys() {
                match context.decode::<Probe>(id, TYPED) {
                    Ok(Some(probe)) if probe.amount == 7 => diagnostics.push(Diagnostic::new(
                        "fixture_context",
                        format!("/context/{}", reference_pointer(id)),
                        "Context callback owns its path",
                    )),
                    Err(error) => diagnostics.push(Diagnostic::new(
                        "fixture_context_decode",
                        format!("/context/{}", reference_pointer(id)),
                        error,
                    )),
                    _ => {}
                }
            }
            diagnostics
        })
        .unwrap();
    registry
        .register_scene_validator("m.raw", |scene| {
            log("scene:m.raw");
            if scene.label.contains("report") {
                vec![Diagnostic::new(
                    "fixture_m",
                    "/scene/m",
                    "Middle raw callback",
                )]
            } else {
                vec![]
            }
        })
        .unwrap();
    registry
}
fn entity(parent: Option<&str>) -> EntityDef {
    EntityDef {
        label: "Valid entity".into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([
            (RAW.into(), json!({"error":false})),
            (REQUIRED.into(), json!({})),
            (TYPED.into(), json!({"amount":3})),
            (ASSET.into(), json!({"asset/~":"a".repeat(64)})),
        ]),
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: SCENE.into(),
        label: "Validation equivalence".into(),
        entities: BTreeMap::from([(A.into(), entity(None)), (B.into(), entity(Some(A)))]),
    }
}
fn compare(scene: &Scene, registry: &ComponentRegistry) -> (Vec<Diagnostic>, Vec<String>) {
    let before = serde_json::to_value(scene).unwrap();
    let _ = take_calls();
    let expected = reference_validate(scene, registry);
    let expected_calls = take_calls();
    let observed = scene.validate_with_registry(registry);
    let observed_calls = take_calls();
    assert_eq!(
        observed, expected,
        "Diagnostic content/order differs for {}",
        scene.label
    );
    assert_eq!(
        observed_calls, expected_calls,
        "Validator/decode order differs for {}",
        scene.label
    );
    assert_eq!(
        serde_json::to_value(scene).unwrap(),
        before,
        "Validation rewrote its source"
    );
    (observed, observed_calls)
}
#[test]
fn uuid_spelling_and_escaped_entity_paths_match_preoptimization_validation() {
    let examples = [
        ("00000000-0000-0000-0000-000000000000", true),
        ("af000000-0000-4000-8000-000000000001", true),
        ("ffffffff-ffff-ffff-ffff-ffffffffffff", true),
        ("AF000000-0000-4000-8000-000000000001", false),
        ("af000000000040008000000000000001", false),
        ("{af000000-0000-4000-8000-000000000001}", false),
        ("urn:uuid:af000000-0000-4000-8000-000000000001", false),
        ("af000000-0000-4000-8000-00000000000g", false),
        ("af000000-0000-4000-8000-000000000001 ", false),
        ("", false),
        ("é雪/~", false),
        ("ａｆ000000-0000-4000-8000-000000000001", false),
    ];
    let registry = ComponentRegistry::new();
    for (id, valid) in examples {
        let mut expected = vec![];
        reference_id(id, "/retained/~0path", &mut expected);
        let mut observed = vec![];
        validate_id(id, "/retained/~0path", &mut observed);
        assert_eq!(observed, expected, "UUID spelling {id:?}");
        assert_eq!(observed.is_empty(), valid, "UUID spelling {id:?}");
        let source = Scene {
            schema_version: 1,
            id: id.into(),
            label: format!("UUID case {id:?}"),
            entities: BTreeMap::from([(
                id.into(),
                EntityDef {
                    label: "ID owner".into(),
                    parent: Some(format!("missing/~{id}")),
                    components: BTreeMap::new(),
                },
            )]),
        };
        compare(&source, &registry);
    }
}
#[test]
fn retained_paths_and_ordered_raw_context_and_codec_callbacks_match() {
    for cached in [false, true] {
        let registry = registry(cached);
        let (diagnostics, calls) = compare(&scene(), &registry);
        assert!(diagnostics.is_empty());
        assert_eq!(
            calls
                .iter()
                .filter(|call| call.starts_with("scene:"))
                .cloned()
                .collect::<Vec<_>>(),
            ["scene:a.context", "scene:m.raw", "scene:z.raw"]
        );
        let mut invalid = scene();
        invalid.label = "report callbacks".into();
        invalid
            .entities
            .get_mut(A)
            .unwrap()
            .components
            .remove(REQUIRED);
        invalid
            .entities
            .get_mut(A)
            .unwrap()
            .components
            .insert(RAW.into(), json!({"error":true}));
        invalid
            .entities
            .get_mut(A)
            .unwrap()
            .components
            .insert(TYPED.into(), json!({"amount":"bad"}));
        invalid
            .entities
            .get_mut(A)
            .unwrap()
            .components
            .insert(ASSET.into(), json!({}));
        invalid
            .entities
            .get_mut(B)
            .unwrap()
            .components
            .insert(TYPED.into(), json!({"amount":7}));
        invalid
            .entities
            .get_mut(B)
            .unwrap()
            .components
            .insert(ASSET.into(), json!({"asset/~":"missing"}));
        let (diagnostics, _) = compare(&invalid, &registry);
        assert!(diagnostics.iter().any(|error| error.code == "fixture_raw"
            && error.path == format!("/entities/{A}/components/fixture.raw~1escaped~0@1")));
        assert!(
            diagnostics
                .iter()
                .any(|error| error.code == "missing_component")
        );
        assert!(
            diagnostics
                .iter()
                .any(|error| error.code == "asset_reference_missing")
        );
        assert!(diagnostics.iter().any(|error|error.code=="invalid_asset_id" && error.path.ends_with("/asset~1~0")));
        assert!(
            diagnostics
                .iter()
                .any(|error| error.code == "invalid_component")
        );
        assert_eq!(diagnostics.last().unwrap().code, "fixture_z");
        // An unknown component suppresses asset expansion for that entity only.
        invalid
            .entities
            .get_mut(A)
            .unwrap()
            .components
            .insert("unknown/~@1".into(), Value::Null);
        compare(&invalid, &registry);
        for value in [
            json!({"amount":-1}),
            json!({"amount":1,"extra":true}),
            json!({}),
        ] {
            invalid
                .entities
                .get_mut(B)
                .unwrap()
                .components
                .insert(TYPED.into(), value);
            compare(&invalid, &registry);
        }
    }
}
#[test]
fn root_chains_branches_missing_parents_and_cycle_diagnostics_match() {
    let registry = ComponentRegistry::new();
    let definitions = |parent: Option<String>| EntityDef {
        label: "Hierarchy entity".into(),
        parent,
        components: BTreeMap::new(),
    };
    let ids: Vec<_> = (1..=96)
        .map(|index| format!("af100000-0000-4000-8000-{index:012x}"))
        .collect();
    let mut source = Scene {
        schema_version: 1,
        id: SCENE.into(),
        label: "All roots".into(),
        entities: ids
            .iter()
            .map(|id| (id.clone(), definitions(None)))
            .collect(),
    };
    assert!(compare(&source, &registry).0.is_empty());
    source.label = "Reverse lexical chain".into();
    for pair in ids.windows(2) {
        source.entities.get_mut(&pair[0]).unwrap().parent = Some(pair[1].clone());
    }
    assert!(compare(&source, &registry).0.is_empty());
    source.label = "Shared branch tails".into();
    for (index, id) in ids.iter().enumerate() {
        source.entities.get_mut(id).unwrap().parent = if index > 0 {
            Some(ids[(index - 1) / 2].clone())
        } else {
            None
        };
    }
    assert!(compare(&source, &registry).0.is_empty());
    source.label = "Disjoint cycles, tails and missing parent".into();
    source.entities.get_mut(&ids[0]).unwrap().parent = Some(ids[2].clone());
    source.entities.get_mut(&ids[1]).unwrap().parent = Some(ids[0].clone());
    source.entities.get_mut(&ids[2]).unwrap().parent = Some(ids[1].clone());
    source.entities.get_mut(&ids[60]).unwrap().parent = Some(ids[60].clone());
    source.entities.get_mut(&ids[95]).unwrap().parent = Some("missing/~雪".into());
    let (diagnostics, _) = compare(&source, &registry);
    assert_eq!(
        diagnostics
            .iter()
            .filter(|error| error.code == "hierarchy_cycle")
            .count(),
        2
    );
    assert!(
        diagnostics
            .iter()
            .any(|error| error.code == "missing_parent")
    );
}
#[test]
fn every_four_entity_parent_graph_preserves_ordered_cycle_diagnostics() {
    let ids = ["a", "b/2", "c~3", "d"];
    let parents = [
        None,
        Some("missing"),
        Some("a"),
        Some("b/2"),
        Some("c~3"),
        Some("d"),
    ];
    let mut source = scene();
    source.entities = ids.iter().map(|&id| (id.into(), entity(None))).collect();

    for graph in 0..parents.len().pow(ids.len() as u32) {
        let mut edges = graph;
        for id in ids {
            source.entities.get_mut(id).unwrap().parent =
                parents[edges % parents.len()].map(str::to_owned);
            edges /= parents.len();
        }
        let mut expected = Vec::new();
        let mut actual = Vec::new();
        reference_hierarchy(&source, &mut expected);
        source.validate_hierarchy(&mut actual);
        assert_eq!(actual, expected, "parent graph {graph}");
    }
}

#[test]
fn label_capacity_and_early_limit_control_flow_match() {
    let registry = registry(true);
    let mut source = scene();
    source.schema_version = 2;
    source.label = " \n".into();
    let mut escaped = entity(Some("bad/~parent"));
    escaped.label = "Too\u{0001}bad".into();
    escaped.components.insert(RAW.into(), json!({"error":true}));
    source.entities.insert("bad/~雪".into(), escaped);
    let (diagnostics, _) = compare(&source, &registry);
    assert!(
        diagnostics
            .iter()
            .any(|error| error.path == "/entities/bad~1~0雪/label")
    );
    let large = source.entities.get_mut(A).unwrap();
    large.components = (0..=MAX_COMPONENTS_PER_ENTITY)
        .map(|index| (format!("unregistered{index}@1"), Value::Null))
        .collect();
    let (diagnostics, calls) = compare(&source, &registry);
    assert!(
        diagnostics
            .iter()
            .any(|error| error.code == "component_limit")
    );
    assert!(
        !calls
            .iter()
            .any(|call| call.contains(&format!("/entities/{A}/components/")))
    );
    source.entities = (0..=MAX_ENTITIES)
        .map(|index| {
            (
                format!("af200000-0000-4000-8000-{index:012x}"),
                EntityDef {
                    label: "Limit root".into(),
                    parent: None,
                    components: BTreeMap::new(),
                },
            )
        })
        .collect();
    let (diagnostics, calls) = compare(&source, &registry);
    assert_eq!(diagnostics.last().unwrap().code, "entity_limit");
    assert!(
        calls.is_empty(),
        "Entity-limit early return must precede all callbacks"
    );
}

#[test]
fn builtin_capsule_shape_contract_is_identical_in_legacy_and_optimized_loops() {
    let registry = default_registry();
    let mut source: Scene =
        serde_json::from_str(include_str!("../../../examples/arena.scene.json")).unwrap();
    for entity in source.entities.values_mut() {
        entity
            .components
            .retain(|name, _| !name.starts_with("game."));
    }
    fn player_shape(source: &mut Scene) -> &mut Value {
        source
            .entities
            .values_mut()
            .find(|entity| entity.components.contains_key(SHAPE))
            .unwrap()
            .components
            .get_mut(SHAPE)
            .unwrap()
    }
    // Reproduce the pre-existing failing test's two mutations exactly.
    player_shape(&mut source)["color"] = json!([1.00000001, 0.0, 0.0]);
    player_shape(&mut source)["kind"] = json!("capsule");
    let (diagnostics, _) = compare(&source, &registry);
    assert!(
        diagnostics
            .iter()
            .any(|error| error.code == "number_out_of_range" && error.path.ends_with("/color/0"))
    );
    assert!(
        !diagnostics
            .iter()
            .any(|error| error.code == "invalid_component"),
        "Capsule is an explicitly registered ShapeKind"
    );
    player_shape(&mut source)["color"] = json!([1.0, 0.0, 0.0]);
    assert!(
        compare(&source, &registry).0.is_empty(),
        "Capsule with valid color must be accepted"
    );
    player_shape(&mut source)["kind"] = json!("unsupported_shape_kind");
    assert!(
        compare(&source, &registry)
            .0
            .iter()
            .any(|error| error.code == "invalid_component")
    );
}
