use super::*;

#[test]
fn canonical_json_sorts_nested_keys_and_normalizes_only_safe_integral_numbers() {
    let mut value: Value = serde_json::from_str(
        r#"{"z":[{"second":-0.0,"first":1.0}],"a":[-1.0,0.125,9007199254740991.0,9007199254740992.0]}"#,
    )
    .unwrap();
    canonicalize_value(&mut value);
    assert_eq!(
        serde_json::to_string(&value).unwrap(),
        r#"{"a":[-1,0.125,9007199254740991,9007199254740992.0],"z":[{"first":1,"second":0}]}"#
    );
}

#[test]
fn default_model_registry_has_no_game_contracts() {
    assert!(
        default_registry().catalog()["components"]
            .as_object()
            .unwrap()
            .keys()
            .all(|key| !key.starts_with("game."))
    );
    let source = json!({"schema_version":1,"id":"d0000000-0000-4000-8000-000000000001","label":"Unregistered game","entities":{"d0000000-0000-4000-8000-000000000002":{"label":"Actor","parent":null,"components":{"game.player@1":{}}}}});
    assert!(
        Scene::from_json(&source.to_string())
            .unwrap_err()
            .iter()
            .any(|error| error.code == "unknown_component")
    );
}

#[test]
fn checked_live_component_is_specific_to_one_successful_pass_and_registration() {
    const ID: &str = "d0000000-0000-4000-8000-000000000002";
    const KEY: &str = "test.counter@1";
    let mut registry = ComponentRegistry::new();
    let install = |registry: &mut ComponentRegistry| {
        registry
            .register::<u64>(KEY, json!({}), |value| {
                if *value == 0 {
                    Err("zero counter".into())
                } else {
                    Ok(())
                }
            })
            .unwrap();
        registry
            .enable_runtime_component_validation::<u64>(KEY)
            .unwrap();
    };
    install(&mut registry);
    let original = registry
        .capture_runtime_component_registration(KEY)
        .unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let observations = seen.clone();
    registry
        .register_context_scene_validator("test.checked", move |ctx| {
            let checked = ctx.validated_runtime_component::<u64>(ID, KEY, &original);
            observations.lock().unwrap().push(checked.copied());
            vec![]
        })
        .unwrap();
    registry
        .declare_builtin_scene_validator_reads("test.checked", &[], &[], None)
        .unwrap();
    let mut scene = Scene {
        schema_version: 1,
        id: "d0000000-0000-4000-8000-000000000001".into(),
        label: "Scene".into(),
        entities: BTreeMap::from([(
            ID.into(),
            EntityDef {
                label: "Counter".into(),
                parent: None,
                components: BTreeMap::from([(KEY.into(), Value::Null)]),
            },
        )]),
    };
    let check = |registry: &ComponentRegistry, value: u64| {
        let mut live = RuntimeValidationValues::default();
        live.insert(ID, KEY, &value);
        scene.validate_runtime_projection(registry, &live)
    };
    assert!(check(&registry, 1).is_empty());
    assert!(!check(&registry, 0).is_empty());
    assert!(check(&registry, 2).is_empty());
    registry.remove(KEY);
    install(&mut registry);
    assert!(check(&registry, 3).is_empty());
    scene
        .entities
        .get_mut(ID)
        .unwrap()
        .components
        .insert(KEY.into(), json!(4));
    assert!(scene.validate_with_registry(&registry).is_empty());
    assert_eq!(*seen.lock().unwrap(), [Some(1), None, Some(2), None, None]);
}

#[test]
fn typed_scene_borrows_follow_late_and_replaced_registrations() {
    const READER: &str = "test.reader";
    const VALUE: &str = "test.value@1";
    const OTHER: &str = "test.other@1";
    const RAW: &str = "test.needs_json@1";
    let mut registry = ComponentRegistry::new();
    registry
        .register_context_scene_validator(READER, |_| Vec::new())
        .unwrap();
    assert!(
        registry
            .declare_builtin_scene_validator_borrow::<u64>(READER, VALUE)
            .is_err()
    );
    registry
        .declare_builtin_scene_validator_reads(READER, &[], &[(&[RAW], &[VALUE])], None)
        .unwrap();
    registry
        .declare_builtin_scene_validator_borrow::<u64>(READER, VALUE)
        .unwrap();
    for name in [VALUE, OTHER] {
        registry
            .register::<u64>(name, json!({}), |_| Ok(()))
            .unwrap();
        registry
            .enable_runtime_component_validation::<u64>(name)
            .unwrap();
    }
    let present = BTreeSet::from([VALUE, OTHER]);
    let both = BTreeSet::from([VALUE.to_owned(), OTHER.to_owned()]);
    let only_other = BTreeSet::from([OTHER.to_owned()]);
    assert_eq!(registry.runtime_validation_components(&present), both);
    assert_eq!(
        registry.runtime_validation_components(&BTreeSet::from([VALUE, OTHER, RAW])),
        only_other
    );
    let mut changed = registry.clone();
    changed.remove(VALUE);
    changed
        .register::<u32>(VALUE, json!({}), |_| Ok(()))
        .unwrap();
    changed
        .enable_runtime_component_validation::<u32>(VALUE)
        .unwrap();
    assert_eq!(changed.runtime_validation_components(&present), only_other);
    assert_eq!(registry.runtime_validation_components(&present), both);
}

#[test]
fn runtime_projection_queries_only_eligible_payloads_and_live_blockers() {
    const ALLOWED: &str = "test.allowed@1";
    const READ: &str = "test.read@1";
    const BLOCKER: &str = "test.blocker@1";
    const OTHER: &str = "test.other@1";
    let mut registry = ComponentRegistry::new();
    for name in [ALLOWED, READ, BLOCKER, OTHER] {
        registry
            .register::<u64>(name, json!({}), |_| Ok(()))
            .unwrap();
    }
    for name in [ALLOWED, READ] {
        registry
            .enable_runtime_component_validation::<u64>(name)
            .unwrap();
    }
    let before = registry.capture_scene_validator_registrations();
    registry
        .register_scene_validator("test.reads", |_| Vec::new())
        .unwrap();
    registry
        .declare_runtime_scene_reads_since(
            &before,
            &[READ.to_owned()].into(),
            &[BLOCKER.to_owned()].into(),
        )
        .unwrap();
    for mask in 0..16 {
        let present: BTreeSet<_> = [ALLOWED, READ, BLOCKER, OTHER]
            .into_iter()
            .enumerate()
            .filter_map(|(bit, name)| ((mask & (1 << bit)) != 0).then_some(name))
            .collect();
        let actual = registry.runtime_validation_components_matching(|name| {
            assert!(
                name == ALLOWED || name == BLOCKER,
                "Unnecessary membership query: {name}"
            );
            present.contains(name)
        });
        let expected = if present.contains(ALLOWED) && !present.contains(BLOCKER) {
            BTreeSet::from([ALLOWED.to_owned()])
        } else {
            BTreeSet::new()
        };
        assert_eq!(actual, expected);
    }
    registry
        .register_scene_validator("test.opaque", |_| Vec::new())
        .unwrap();
    assert!(
        registry
            .runtime_validation_components_matching(|_| panic!(
                "An opaque callback requires all payloads"
            ))
            .is_empty()
    );
}

#[test]
fn runtime_projection_builtin_reads_include_later_core_presentation_payload() {
    let mut registry = builtin_registry();
    registry
        .register::<Value>("engine.presentation@1", json!({}), |_| Ok(()))
        .unwrap();
    registry
        .enable_runtime_component_validation::<Value>("engine.presentation@1")
        .unwrap();
    let present = BTreeSet::from(["engine.presentation@1"]);
    assert!(registry.runtime_validation_components(&present).is_empty());
}

#[test]
fn runtime_projection_borrowed_override_cannot_reenable_original_typed_callback() {
    let mut registry = ComponentRegistry::new();
    registry
        .register::<u64>("test.number@1", json!({}), |_| Ok(()))
        .unwrap();
    registry
        .enable_runtime_component_validation::<u64>("test.number@1")
        .unwrap();
    registry.set_borrowed_validator("test.number@1", |_, path| {
        vec![Diagnostic::new("override", path, "Original JSON override")]
    });
    assert!(
        registry
            .enable_runtime_component_validation::<u64>("test.number@1")
            .is_err()
    );
    assert_eq!(
        registry.validate_component("test.number@1", &json!(1)),
        vec![Diagnostic::new("override", "", "Original JSON override")]
    );
    assert!(
        registry
            .runtime_validation_components(&BTreeSet::from(["test.number@1"]))
            .is_empty()
    );
}

#[test]
fn hex_lut_helpers_and_streaming_scene_revision_match_oracles() {
    let valid_sha = "0123456789abcdef".repeat(4);
    assert!(is_lowercase_sha256(&valid_sha));
    assert!(!is_lowercase_sha256(&valid_sha.to_uppercase()));
    assert!(!is_lowercase_sha256(&valid_sha[..63]));
    assert!(!is_lowercase_sha256(&format!("{}g", &valid_sha[..63])));
    assert!(is_canonical_uuid("a0000000-0000-4000-8000-000000000001"));
    assert!(!is_canonical_uuid("A0000000-0000-4000-8000-000000000001"));
    assert!(!is_canonical_uuid("a0000000_0000-4000-8000-000000000001"));

    let mut entities = BTreeMap::new();
    for i in 1..=64u32 {
        entities.insert(
            format!("a0000000-0000-4000-8000-{i:012x}"),
            EntityDef {
                label: format!("Entity {i}"),
                parent: None,
                components: BTreeMap::from([(
                    TRANSFORM.into(),
                    json!({"translation": [i as f64, -0.0, 1.5], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]}),
                )]),
            },
        );
    }
    let scene = Scene {
        schema_version: 1,
        id: "a0000000-0000-4000-8000-000000000000".into(),
        label: "Revision parity".into(),
        entities,
    };
    let mut canonical = serde_json::to_value(&scene).unwrap();
    canonicalize_value(&mut canonical);
    let oracle = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&canonical).unwrap())
    );
    assert_eq!(scene.revision(), oracle);
}

#[test]
fn parallel_scene_validation_matches_sequential_exact_diagnostics_and_order() {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct CachedTag {
        rank: u32,
    }

    let mut registry = builtin_registry();
    registry
        .register::<CachedTag>("test.cached_tag@1", json!({}), |tag| {
            if tag.rank > 500 {
                Err("rank exceeds 500".into())
            } else {
                Ok(())
            }
        })
        .unwrap();
    registry
        .cache_component_decode::<CachedTag>("test.cached_tag@1")
        .unwrap();
    registry
        .register_context_scene_validator("test.cached_tag_scene@1", |ctx| {
            let mut diags = Vec::new();
            for (id, entity) in &ctx.scene().entities {
                if entity.components.contains_key("test.cached_tag@1")
                    && let Ok(Some(tag)) = ctx.decode::<CachedTag>(id, "test.cached_tag@1")
                    && tag.rank == 499
                {
                    diags.push(Diagnostic::new(
                        "scene_rank_499",
                        format!("/entities/{id}/components/test.cached_tag@1"),
                        "rank 499 flagged by scene validator",
                    ));
                }
            }
            diags
        })
        .unwrap();

    let scene_id = "b0000000-0000-4000-8000-000000000000".to_string();
    let mut entities = BTreeMap::new();
    for i in 0..700usize {
        let id = if i == 17 {
            "NOT-A-UUID".into()
        } else if i == 350 {
            scene_id.clone()
        } else {
            format!("b1000000-0000-4000-8000-{i:012}")
        };
        let mut components = BTreeMap::new();
        let scale = if i == 99 || i == 611 { 0.0 } else { 1.0 };
        components.insert(
            TRANSFORM.into(),
            json!({
                "translation": [i as f64, 0.0, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [scale, 1.0, 1.0]
            }),
        );
        if i == 250 {
            components.insert("unknown.comp@1".into(), json!({}));
        }
        if i % 25 == 0 {
            components.insert(
                "test.cached_tag@1".into(),
                json!({"rank": if i == 500 { 499 } else { i as u32 }}),
            );
        }
        let parent = if i == 400 {
            Some("b1000000-0000-4000-8000-999999999999".into())
        } else if i == 520 {
            Some("b1000000-0000-4000-8000-000000000521".into())
        } else if i == 521 {
            Some("b1000000-0000-4000-8000-000000000520".into())
        } else {
            None
        };
        entities.insert(
            id,
            EntityDef {
                label: if i == 640 {
                    "   ".into()
                } else {
                    format!("Entity {i}")
                },
                parent,
                components,
            },
        );
    }
    let scene = Scene {
        schema_version: 1,
        id: scene_id,
        label: "Parallel validation parity".into(),
        entities,
    };

    let parallel_diags = scene.validate_with_registry(&registry);
    let sequential_diags = scene.validate_registry_values_sequential(&registry, None);
    assert!(!sequential_diags.is_empty());
    assert_eq!(parallel_diags, sequential_diags);

    // Also verify parallel live-projection validation with `insert_sync`.
    let mut live_registry = ComponentRegistry::new();
    live_registry
        .register::<u64>("test.live_counter@1", json!({}), |v| {
            if *v % 137 == 0 && *v > 0 {
                Err("counter divisible by 137".into())
            } else {
                Ok(())
            }
        })
        .unwrap();
    live_registry
        .enable_runtime_component_validation::<u64>("test.live_counter@1")
        .unwrap();
    let values: Vec<u64> = (0..640u64).collect();
    let mut live_entities = BTreeMap::new();
    let mut live = RuntimeValidationValues::with_capacity(values.len());
    let ids: Vec<String> = (0..values.len())
        .map(|i| format!("b2000000-0000-4000-8000-{i:012}"))
        .collect();
    for (id, value) in ids.iter().zip(values.iter()) {
        live_entities.insert(
            id.clone(),
            EntityDef {
                label: format!("Live {value}"),
                parent: None,
                components: BTreeMap::from([("test.live_counter@1".into(), Value::Null)]),
            },
        );
        live.insert_sync(id.as_str(), "test.live_counter@1", value);
    }
    let live_scene = Scene {
        schema_version: 1,
        id: "b2000000-0000-4000-8000-ffffffffffff".into(),
        label: "Parallel live parity".into(),
        entities: live_entities,
    };
    let parallel_live = live_scene.validate_runtime_projection(&live_registry, &live);
    let sequential_live =
        live_scene.validate_registry_values_sequential(&live_registry, Some(&live));
    assert_eq!(sequential_live.len(), 4);
    assert_eq!(parallel_live, sequential_live);
}

#[test]
fn scene_revision_is_invariant_to_hydrated_external_rig_clips() {
    let rig_id = "c0000000-0000-4000-8000-000000000001";
    let asset_id = "7fbd68057aa738ba9e3e65997a387a4bedb8a9b0654e14f98626a2e52230ef6c";
    let unhydrated = Scene {
        schema_version: 1,
        id: "c0000000-0000-4000-8000-000000000000".into(),
        label: "Rig revision parity".into(),
        entities: BTreeMap::from([(
            rig_id.into(),
            EntityDef {
                label: "Rig".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.rig@1".into(),
                    json!({"autoplay": "idle", "clips_asset": asset_id}),
                )]),
            },
        )]),
    };
    let mut hydrated = unhydrated.clone();
    hydrated
        .entities
        .get_mut(rig_id)
        .unwrap()
        .components
        .get_mut("engine.rig@1")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert(
            "clips".into(),
            json!({"idle": {"duration_ticks": 10, "looped": true, "tracks": []}}),
        );
    assert_eq!(unhydrated.revision(), hydrated.revision());
    assert!(unhydrated.dehydrated_for_revision().is_none());
    assert!(hydrated.dehydrated_for_revision().is_some());

    // Inline rigs (without clips_asset) still include clips in their revision.
    let inline = Scene {
        schema_version: 1,
        id: unhydrated.id.clone(),
        label: unhydrated.label.clone(),
        entities: BTreeMap::from([(
            rig_id.into(),
            EntityDef {
                label: "Rig".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.rig@1".into(),
                    json!({"autoplay": "idle", "clips": {"idle": {"duration_ticks": 10, "looped": true, "tracks": []}}}),
                )]),
            },
        )]),
    };
    assert!(inline.dehydrated_for_revision().is_none());
    assert_ne!(inline.revision(), unhydrated.revision());
}
