use engine_core::{Component, EngineBuilder, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const BASE: &str = "a8000000-0000-4000-8000-000000000000";
const ROOT: &str = "a8000000-0000-4000-8000-000000000001";
const CHILD: &str = "a8000000-0000-4000-8000-000000000002";
const ASSEMBLY: &str = "a9000000-0000-4000-8000-000000000000";
const SLOT: &str = "a9000000-0000-4000-8000-000000000001";
const VARIANT: &str = "aa000000-0000-4000-8000-000000000000";
const INSTANCE: &str = "ab000000-0000-4000-8000-000000000001";
const SOURCE: &str = "prefabs/base.prefab.json";
const TUNING: &str = "demo.tuning@1";

#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tuning {
    speed: f32,
    damage: f32,
    target: String,
    note: String,
}

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    builder
        .register_component::<Tuning>(TUNING, json!({"entity_references":["/target"]}), |value| {
            if value.speed.is_finite()
                && value.damage.is_finite()
                && (0. ..=100.).contains(&value.speed)
                && (0. ..=100.).contains(&value.damage)
            {
                Ok(())
            } else {
                Err("Invalid tuning values".into())
            }
        })
        .unwrap();
    builder
}

fn entity(label: &str, parent: Option<&str>) -> EntityDef {
    EntityDef {
        label: label.into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))]),
    }
}

fn base() -> PrefabSource {
    let mut root = entity("Root", None);
    root.components.insert(
        TUNING.into(),
        json!({"speed":1,"damage":2,"target":CHILD,"note":CHILD}),
    );
    PrefabSource {
        schema_version: 1,
        id: BASE.into(),
        label: "Base".into(),
        entities: BTreeMap::from([
            (ROOT.into(), root),
            (CHILD.into(), entity("Child", Some(ROOT))),
        ]),
        composition: None,
    }
}

fn parameter(path: &str, default: Value) -> PrefabParameter {
    PrefabParameter {
        kind: PrefabParameterKind::Number,
        default,
        minimum: Some(0.),
        maximum: Some(10.),
        choices: Vec::new(),
        bindings: vec![PrefabParameterBinding {
            entity: ROOT.into(),
            component: TUNING.into(),
            path: path.into(),
        }],
    }
}

fn closure(sources: Vec<(&str, PrefabSource)>) -> BTreeMap<String, PinnedPrefabSource> {
    sources
        .into_iter()
        .map(|(path, source)| {
            (
                path.into(),
                PinnedPrefabSource {
                    revision: prefab_source_revision(&source).unwrap(),
                    source,
                },
            )
        })
        .collect()
}

fn reference(path: &str, source: &PrefabSource) -> PrefabSourceReference {
    PrefabSourceReference {
        path: path.into(),
        revision: prefab_source_revision(source).unwrap(),
    }
}

fn instance(template: &str, path: &str) -> PrefabInstance {
    PrefabInstance {
        id: INSTANCE.into(),
        template_id: template.into(),
        parent: None,
        transform: Transform::default(),
        source: Some(path.into()),
        overrides: Vec::new(),
    }
}

fn scene(expansion: ComposedPrefabExpansion) -> Scene {
    Scene {
        schema_version: 1,
        id: "ac000000-0000-4000-8000-000000000000".into(),
        label: "Destination".into(),
        entities: expansion.expansion.entities,
    }
}

fn resolve(
    path: &str,
    sources: Vec<(&str, PrefabSource)>,
    builder: &EngineBuilder,
) -> ResolvedPrefab {
    resolve_prefab(path, &closure(sources), builder.model_registry()).unwrap()
}

#[test]
fn flat_legacy_sources_preserve_revisions_expansion_ids_and_serialization() {
    let builder = builder();
    let source = base();
    let flat: PrefabTemplate = serde_json::from_value(json!(source)).unwrap();
    assert_eq!(
        prefab_source_revision(&source).unwrap(),
        prefab_revision(&flat)
    );
    let resolved = resolve(SOURCE, vec![(SOURCE, source)], &builder);
    assert_eq!(resolved.template, flat);
    let placement = instance(BASE, SOURCE);
    let legacy = expand_prefab(&flat, &placement, builder.model_registry()).unwrap();
    let composed = expand_resolved_prefab(
        &resolved,
        &placement,
        &BTreeMap::new(),
        builder.model_registry(),
    )
    .unwrap();
    assert_eq!(legacy.entity_map, composed.expansion.entity_map);
    for id in legacy.entity_map.values() {
        assert_eq!(legacy.entities[id], composed.expansion.entities[id]);
    }
}

#[test]
fn nested_slots_remap_only_declared_references_and_keep_one_ownership_group() {
    let builder = builder();
    let base = base();
    let parent = PrefabSource {
        schema_version: 1,
        id: ASSEMBLY.into(),
        label: "Assembly".into(),
        entities: BTreeMap::new(),
        composition: Some(PrefabComposition {
            nested: vec![PrefabNestedInstance {
                id: SLOT.into(),
                source: reference(SOURCE, &base),
                parent: None,
                transform: Transform {
                    translation: [4., 0., 0.],
                    ..Default::default()
                },
                parameters: BTreeMap::new(),
                overrides: vec![PrefabOverride::SetLabel {
                    entity: CHILD.into(),
                    label: "Nested child".into(),
                }],
            }],
            ..Default::default()
        }),
    };
    let resolved = resolve(
        "prefabs/assembly.prefab.json",
        vec![
            (SOURCE, base.clone()),
            ("prefabs/assembly.prefab.json", parent.clone()),
        ],
        &builder,
    );
    let nested_root = prefab_entity_id(BASE, SLOT, ROOT).unwrap();
    let nested_child = prefab_entity_id(BASE, SLOT, CHILD).unwrap();
    assert_eq!(
        resolved.template.entities[&nested_root].parent.as_deref(),
        Some(SLOT)
    );
    assert_eq!(
        resolved.template.entities[&nested_root].components[TUNING]["target"],
        nested_child
    );
    assert_eq!(
        resolved.template.entities[&nested_root].components[TUNING]["note"],
        CHILD
    );
    let expansion = expand_resolved_prefab(
        &resolved,
        &instance(ASSEMBLY, "prefabs/assembly.prefab.json"),
        &BTreeMap::new(),
        builder.model_registry(),
    )
    .unwrap();
    assert_eq!(
        expansion
            .expansion
            .entities
            .values()
            .filter(|entity| entity.components.contains_key(PREFAB_INSTANCE))
            .count(),
        1
    );
    assert_eq!(
        expansion
            .expansion
            .entities
            .values()
            .filter(|entity| entity.components.contains_key(PREFAB_COMPOSITION))
            .count(),
        1
    );
    let generated_root = &expansion.expansion.entity_map[&nested_root];
    let history =
        &expansion.provenance[&format!("/entities/{generated_root}/components/{TUNING}/speed")];
    assert_eq!(history[0].nested_path, vec![SLOT]);
    let mut renamed = parent;
    renamed.label = "Renamed assembly".into();
    let renamed = resolve(
        "prefabs/assembly.prefab.json",
        vec![(SOURCE, base), ("prefabs/assembly.prefab.json", renamed)],
        &builder,
    );
    assert_eq!(
        renamed.template.entities.keys().collect::<Vec<_>>(),
        resolved.template.entities.keys().collect::<Vec<_>>()
    );
}

#[test]
fn variant_parameter_and_instance_precedence_has_ordered_field_provenance() {
    let builder = builder();
    let base = base();
    let variant = PrefabSource {
        schema_version: 1,
        id: VARIANT.into(),
        label: "Variant".into(),
        entities: BTreeMap::new(),
        composition: Some(PrefabComposition {
            base: Some(reference(SOURCE, &base)),
            overrides: vec![PrefabOverride::SetProperty {
                entity: ROOT.into(),
                component: TUNING.into(),
                path: "/speed".into(),
                value: json!(2),
            }],
            parameters: BTreeMap::from([("speed".into(), parameter("/speed", json!(3)))]),
            ..Default::default()
        }),
    };
    let resolved = resolve(
        "prefabs/variant.prefab.json",
        vec![(SOURCE, base), ("prefabs/variant.prefab.json", variant)],
        &builder,
    );
    assert_eq!(resolved.template.id, VARIANT);
    assert_eq!(
        resolved.template.entities[ROOT].components[TUNING]["speed"],
        3
    );
    let mut placement = instance(VARIANT, "prefabs/variant.prefab.json");
    placement.overrides.push(PrefabOverride::SetProperty {
        entity: ROOT.into(),
        component: TUNING.into(),
        path: "/speed".into(),
        value: json!(8),
    });
    let expansion = expand_resolved_prefab(
        &resolved,
        &placement,
        &BTreeMap::from([("speed".into(), json!(6))]),
        builder.model_registry(),
    )
    .unwrap();
    let root = &expansion.expansion.entity_map[ROOT];
    assert_eq!(
        expansion.expansion.entities[root].components[TUNING]["speed"],
        8
    );
    assert_eq!(expansion.metadata.parameters["speed"], 6);
    let stages = expansion.provenance[&format!("/entities/{root}/components/{TUNING}/speed")]
        .iter()
        .map(|origin| origin.stage.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        stages,
        vec![
            PrefabValueStage::Source,
            PrefabValueStage::VariantOverride,
            PrefabValueStage::ParameterDefault,
            PrefabValueStage::ParameterArgument,
            PrefabValueStage::InstanceOverride
        ]
    );
}

#[test]
fn named_arguments_rebind_on_update_and_reset_to_current_defaults() {
    let builder = builder();
    let mut old = base();
    old.composition = Some(PrefabComposition {
        parameters: BTreeMap::from([("strength".into(), parameter("/speed", json!(3)))]),
        ..Default::default()
    });
    let old_resolved = resolve(SOURCE, vec![(SOURCE, old.clone())], &builder);
    let mut placement = instance(BASE, SOURCE);
    placement.overrides.push(PrefabOverride::SetLabel {
        entity: CHILD.into(),
        label: "Retained".into(),
    });
    let expansion = expand_resolved_prefab(
        &old_resolved,
        &placement,
        &BTreeMap::from([("strength".into(), json!(8))]),
        builder.model_registry(),
    )
    .unwrap();
    let root_id = expansion.expansion.entity_map[ROOT].clone();
    let child_id = expansion.expansion.entity_map[CHILD].clone();
    let mut scene = scene(expansion);
    scene.entities.get_mut(INSTANCE).unwrap().label = "Placed assembly".into();
    let mut new = old;
    new.composition
        .as_mut()
        .unwrap()
        .parameters
        .insert("strength".into(), parameter("/damage", json!(5)));
    let new_resolved = resolve(SOURCE, vec![(SOURCE, new)], &builder);
    let rebased = rebase_resolved_prefab(
        &old_resolved,
        &new_resolved,
        &scene,
        INSTANCE,
        builder.model_registry(),
    )
    .unwrap();
    assert_eq!(rebased.entities[&root_id].components[TUNING]["speed"], 1);
    assert_eq!(rebased.entities[&root_id].components[TUNING]["damage"], 8);
    assert_eq!(rebased.entities[&child_id].label, "Retained");
    assert_eq!(rebased.entities[INSTANCE].label, "Placed assembly");
    let reset = update_resolved_prefab_parameters(
        &new_resolved,
        &rebased,
        INSTANCE,
        &BTreeMap::new(),
        builder.model_registry(),
    )
    .unwrap();
    assert_eq!(reset.entities[&root_id].components[TUNING]["damage"], 5);
    assert!(
        update_resolved_prefab_parameters(
            &new_resolved,
            &scene,
            INSTANCE,
            &BTreeMap::new(),
            builder.model_registry()
        )
        .is_err()
    );
}

#[test]
fn stale_parameters_untracked_edits_and_forged_metadata_fail_without_mutating_source() {
    let builder = builder();
    let mut source = base();
    source.composition = Some(PrefabComposition {
        parameters: BTreeMap::from([("speed".into(), parameter("/speed", json!(3)))]),
        ..Default::default()
    });
    let old = resolve(SOURCE, vec![(SOURCE, source.clone())], &builder);
    let expansion = expand_resolved_prefab(
        &old,
        &instance(BASE, SOURCE),
        &BTreeMap::from([("speed".into(), json!(7))]),
        builder.model_registry(),
    )
    .unwrap();
    let root = expansion.expansion.entity_map[ROOT].clone();
    let scene = scene(expansion);
    let original = scene.clone();
    source.composition.as_mut().unwrap().parameters.clear();
    let next = resolve(SOURCE, vec![(SOURCE, source)], &builder);
    assert!(
        rebase_resolved_prefab(&old, &next, &scene, INSTANCE, builder.model_registry())
            .unwrap_err()
            .iter()
            .any(|error| error.code == "unknown_prefab_parameter")
    );
    assert_eq!(scene, original);
    let mut edited = scene.clone();
    edited.entities.get_mut(&root).unwrap().label = "Untracked".into();
    assert!(
        rebase_resolved_prefab(&old, &old, &edited, INSTANCE, builder.model_registry())
            .unwrap_err()
            .iter()
            .any(|error| error.code == "prefab_local_edit")
    );
    let mut forged = scene;
    forged
        .entities
        .get_mut(INSTANCE)
        .unwrap()
        .components
        .get_mut(PREFAB_COMPOSITION)
        .unwrap()["parameters"]["speed"] = json!(8);
    assert!(
        rebase_resolved_prefab(&old, &old, &forged, INSTANCE, builder.model_registry())
            .unwrap_err()
            .iter()
            .any(|error| error.code == "invalid_prefab_mapping")
    );
}

#[test]
fn legacy_instances_migrate_to_composed_sources_without_losing_overrides() {
    let builder = builder();
    let old = resolve(SOURCE, vec![(SOURCE, base())], &builder);
    let mut placement = instance(BASE, SOURCE);
    placement.overrides.push(PrefabOverride::SetLabel {
        entity: CHILD.into(),
        label: "Legacy override".into(),
    });
    let expansion = expand_prefab(&old.template, &placement, builder.model_registry()).unwrap();
    let child = expansion.entity_map[CHILD].clone();
    let legacy = Scene {
        schema_version: 1,
        id: "ac000000-0000-4000-8000-000000000000".into(),
        label: "Legacy".into(),
        entities: expansion.entities,
    };
    let mut source = base();
    source.composition = Some(PrefabComposition {
        parameters: BTreeMap::from([("speed".into(), parameter("/speed", json!(3)))]),
        ..Default::default()
    });
    let new = resolve(SOURCE, vec![(SOURCE, source)], &builder);
    let updated =
        rebase_resolved_prefab(&old, &new, &legacy, INSTANCE, builder.model_registry()).unwrap();
    assert_eq!(updated.entities[&child].label, "Legacy override");
    assert!(
        updated.entities[INSTANCE]
            .components
            .contains_key(PREFAB_COMPOSITION)
    );
}

#[test]
fn parameter_contracts_reject_wrong_types_ranges_aliases_and_unknown_names() {
    let builder = builder();
    let mut source = base();
    source.composition = Some(PrefabComposition {
        parameters: BTreeMap::from([("speed".into(), parameter("/speed", json!(3)))]),
        ..Default::default()
    });
    let resolved = resolve(SOURCE, vec![(SOURCE, source.clone())], &builder);
    for arguments in [
        BTreeMap::from([("speed".into(), json!("bad"))]),
        BTreeMap::from([("speed".into(), json!(11))]),
        BTreeMap::from([("unknown".into(), json!(1))]),
    ] {
        assert!(
            expand_resolved_prefab(
                &resolved,
                &instance(BASE, SOURCE),
                &arguments,
                builder.model_registry()
            )
            .is_err()
        );
    }
    source
        .composition
        .as_mut()
        .unwrap()
        .parameters
        .insert("alias".into(), parameter("/speed", json!(2)));
    assert!(
        resolve_prefab(
            SOURCE,
            &closure(vec![(SOURCE, source)]),
            builder.model_registry()
        )
        .unwrap_err()
        .iter()
        .any(|error| error.code == "overlapping_prefab_bindings")
    );
}

#[test]
fn dependencies_require_exact_pins_and_reject_missing_sources_and_duplicate_entities() {
    let builder = builder();
    let base = base();
    let mut variant = PrefabSource {
        schema_version: 1,
        id: VARIANT.into(),
        label: "Variant".into(),
        entities: BTreeMap::new(),
        composition: Some(PrefabComposition {
            base: Some(reference(SOURCE, &base)),
            ..Default::default()
        }),
    };
    let path = "prefabs/variant.prefab.json";
    assert!(
        resolve_prefab(
            path,
            &closure(vec![(path, variant.clone())]),
            builder.model_registry()
        )
        .unwrap_err()
        .iter()
        .any(|error| error.code == "missing_prefab_dependency")
    );
    let mut changed = base.clone();
    changed.label = "New source".into();
    assert!(
        resolve_prefab(
            path,
            &closure(vec![(path, variant.clone()), (SOURCE, changed)]),
            builder.model_registry()
        )
        .unwrap_err()
        .iter()
        .any(|error| error.code == "stale_prefab_dependency")
    );
    variant
        .entities
        .insert(ROOT.into(), entity("Collision", None));
    assert!(
        resolve_prefab(
            path,
            &closure(vec![(path, variant), (SOURCE, base)]),
            builder.model_registry()
        )
        .unwrap_err()
        .iter()
        .any(|error| error.code == "prefab_id_collision")
    );
}

#[test]
fn strict_source_parse_and_reserved_ownership_fail_closed() {
    assert!(parse_prefab_source(r#"{"schema_version":1,"schema_version":1}"#).is_err());
    let mut source = base();
    source
        .entities
        .get_mut(ROOT)
        .unwrap()
        .components
        .insert(PREFAB_COMPOSITION.into(), json!({}));
    assert!(validate_prefab_source_shape(&source).is_err());
    let mut source = base();
    source.composition = Some(PrefabComposition {
        base: Some(PrefabSourceReference {
            path: "../outside.prefab.json".into(),
            revision: "0".repeat(64),
        }),
        ..Default::default()
    });
    assert!(validate_prefab_source_shape(&source).is_err());
    let mut source = base();
    source.id = "not-a-uuid".into();
    assert!(validate_prefab_source_shape(&source).is_err());
}

#[test]
fn deep_composition_is_rejected_before_unbounded_resolution() {
    let builder = builder();
    let mut sources = closure(vec![(SOURCE, base())]);
    let mut previous = PrefabSourceReference {
        path: SOURCE.into(),
        revision: sources[SOURCE].revision.clone(),
    };
    for index in 0..16 {
        let path = format!("prefabs/variant{index}.prefab.json");
        let source = PrefabSource {
            schema_version: 1,
            id: format!("af000000-0000-4000-8000-{index:012}"),
            label: "Deep variant".into(),
            entities: BTreeMap::new(),
            composition: Some(PrefabComposition {
                base: Some(previous),
                ..Default::default()
            }),
        };
        previous = reference(&path, &source);
        sources.insert(
            path,
            PinnedPrefabSource {
                revision: previous.revision.clone(),
                source,
            },
        );
    }
    assert!(
        resolve_prefab(&previous.path, &sources, builder.model_registry())
            .unwrap_err()
            .iter()
            .any(|error| error.code == "prefab_dependency_capacity")
    );
}

#[test]
fn semantic_numeric_choices_and_integer_normalization_survive_json_transport() {
    let builder = builder();
    let mut source = base();
    let mut value = parameter("/speed", json!(3));
    value.kind = PrefabParameterKind::Integer;
    value.choices = vec![json!(3.0), json!(6)];
    source.composition = Some(PrefabComposition {
        parameters: BTreeMap::from([("speed".into(), value)]),
        ..Default::default()
    });
    let resolved = resolve(SOURCE, vec![(SOURCE, source)], &builder);
    let expanded = expand_resolved_prefab(
        &resolved,
        &instance(BASE, SOURCE),
        &BTreeMap::from([("speed".into(), json!(6.0))]),
        builder.model_registry(),
    )
    .unwrap();
    let value = &expanded.expansion.entities[&expanded.expansion.entity_map[ROOT]].components
        [TUNING]["speed"];
    assert_eq!(value.as_i64(), Some(6));
}

#[test]
fn malformed_public_resolution_provenance_returns_diagnostics() {
    let builder = builder();
    let mut resolved = resolve(SOURCE, vec![(SOURCE, base())], &builder);
    resolved
        .provenance
        .insert("not-an-entity-pointer".into(), Vec::new());
    assert!(
        expand_resolved_prefab(
            &resolved,
            &instance(BASE, SOURCE),
            &BTreeMap::new(),
            builder.model_registry()
        )
        .unwrap_err()
        .iter()
        .any(|error| error.code == "invalid_prefab_provenance")
    );
}

#[test]
fn resolution_rejects_declared_references_outside_the_closed_composition() {
    let builder = builder();
    let mut source = base();
    source
        .entities
        .get_mut(ROOT)
        .unwrap()
        .components
        .get_mut(TUNING)
        .unwrap()["target"] = json!(INSTANCE);
    assert!(
        resolve_prefab(
            SOURCE,
            &closure(vec![(SOURCE, source)]),
            builder.model_registry()
        )
        .unwrap_err()
        .iter()
        .any(|error| error.code == "invalid_prefab_reference")
    );
}

#[test]
fn prefab_types_share_full_schemas_and_do_not_schedule_systems() {
    let mut focused = EngineBuilder::new();
    focused.add_plugin(PrefabTypesPlugin).unwrap();
    let before = focused.catalog();
    assert!(before["systems"].as_array().unwrap().is_empty());
    assert!(!focused.model_registry().contains(SEQUENCE));
    assert!(!focused.model_registry().contains(ANIMATION));
    let mut full = EngineBuilder::new();
    full.add_plugin(FeaturesTypesPlugin).unwrap();
    for component in [PREFAB_INSTANCE, PREFAB_COMPOSITION] {
        assert_eq!(
            before["components"][component],
            full.catalog()["components"][component]
        );
    }
    assert!(focused.add_plugin(FeaturesPlugin).is_err());
    assert!(focused.add_plugin(PrefabTypesPlugin).is_err());
    assert_eq!(before, focused.catalog());
    let before = full.catalog();
    assert!(full.add_plugin(PrefabTypesPlugin).is_err());
    assert_eq!(before, full.catalog());
}

#[test]
fn focused_prefabs_validate_anchor_identity_and_source_at_admission_and_restore() {
    for focused in [true, false] {
        let mut b = EngineBuilder::new();
        if focused {
            b.add_plugin(PrefabTypesPlugin).unwrap();
        } else {
            b.add_plugin(FeaturesTypesPlugin).unwrap();
        }
        let mut template = base();
        template
            .entities
            .get_mut(ROOT)
            .unwrap()
            .components
            .remove(TUNING);
        let resolved = resolve(SOURCE, vec![(SOURCE, template)], &b);
        let expanded = expand_resolved_prefab(
            &resolved,
            &instance(BASE, SOURCE),
            &BTreeMap::new(),
            b.model_registry(),
        )
        .unwrap();
        let authored = scene(expanded);
        let run = b.clone().build(authored.clone(), 9).unwrap();
        let original = run.checkpoint().unwrap();
        for (field, forged, message) in [
            ("instance_id", json!(VARIANT), "Prefab instance_id"),
            (
                "source",
                json!("prefabs/different.prefab.json"),
                "Composition source must match",
            ),
        ] {
            let mut changed = authored.clone();
            changed
                .entities
                .get_mut(INSTANCE)
                .unwrap()
                .components
                .get_mut(PREFAB_INSTANCE)
                .unwrap()[field] = forged;
            let error = b.clone().build(changed.clone(), 9).err().unwrap();
            assert!(error.contains(message), "{error}");
            let mut cp = original.clone();
            cp.scene = changed;
            assert!(run.restored_candidate(cp).is_err());
            assert_eq!(run.checkpoint().unwrap(), original);
        }
    }
}
