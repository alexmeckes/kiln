use engine_core::{Component, EngineBuilder, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
const TEMPLATE: &str = "71000000-0000-4000-8000-000000000000";
const ROOT: &str = "71000000-0000-4000-8000-000000000001";
const CHILD: &str = "71000000-0000-4000-8000-000000000002";
const INSTANCE: &str = "72000000-0000-4000-8000-000000000001";
#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    target: String,
}
fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    builder.register_component::<Target>("demo.target@1",json!({"fields":{"target":{"type":"string","format":"uuid"}},"entity_references":["/target"]}),|v|uuid::Uuid::parse_str(&v.target).map(|_|()).map_err(|e|e.to_string())).unwrap();
    builder
}
fn template() -> PrefabTemplate {
    let entity = |label: &str, parent: Option<&str>| EntityDef {
        label: label.into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))]),
    };
    let mut template = PrefabTemplate {
        schema_version: 1,
        id: TEMPLATE.into(),
        label: "Reusable object".into(),
        entities: BTreeMap::from([
            (ROOT.into(), entity("Root", None)),
            (CHILD.into(), entity("Child", Some(ROOT))),
        ]),
    };
    template
        .entities
        .get_mut(ROOT)
        .unwrap()
        .components
        .insert("demo.target@1".into(), json!({"target":CHILD}));
    template
}
fn instance() -> PrefabInstance {
    PrefabInstance {
        id: INSTANCE.into(),
        template_id: TEMPLATE.into(),
        parent: None,
        transform: Transform {
            translation: [3., 0., 0.],
            ..Default::default()
        },
        source: Some("prefabs/object.prefab.json".into()),
        overrides: vec![PrefabOverride::SetProperty {
            entity: ROOT.into(),
            component: "engine.transform3d@1".into(),
            path: "/translation/0".into(),
            value: json!(5),
        }],
    }
}
fn destination(expansion: PrefabExpansion) -> Scene {
    Scene {
        schema_version: 1,
        id: "73000000-0000-4000-8000-000000000000".into(),
        label: "Instances".into(),
        entities: expansion.entities,
    }
}
#[test]
fn stable_ids_remap_hierarchy_and_declared_entity_references_only() {
    let builder = builder();
    let original = template();
    let first = expand_prefab(&original, &instance(), builder.model_registry()).unwrap();
    let mut renamed = original.clone();
    renamed.label = "Renamed template".into();
    renamed.entities.get_mut(CHILD).unwrap().label = "Renamed child".into();
    let second = expand_prefab(&renamed, &instance(), builder.model_registry()).unwrap();
    assert_eq!(first.entity_map, second.entity_map);
    assert_ne!(first.template_revision, second.template_revision);
    let root = &first.entities[&first.entity_map[ROOT]];
    assert_eq!(root.parent.as_deref(), Some(INSTANCE));
    assert_eq!(
        root.components["demo.target@1"]["target"],
        first.entity_map[CHILD]
    );
    assert_eq!(
        first.entities[&first.entity_map[CHILD]].parent.as_ref(),
        Some(&first.entity_map[ROOT])
    );
    let mut other = instance();
    other.id = "72000000-0000-4000-8000-000000000002".into();
    let other = expand_prefab(&original, &other, builder.model_registry()).unwrap();
    assert!(
        first
            .entity_map
            .values()
            .all(|id| !other.entity_map.values().any(|other| other == id))
    );
}
#[test]
fn rebase_propagates_template_changes_preserves_explicit_overrides_and_anchor_placement() {
    let builder = builder();
    let old = template();
    let expanded = expand_prefab(&old, &instance(), builder.model_registry()).unwrap();
    let map = expanded.entity_map.clone();
    let mut scene = destination(expanded);
    scene
        .entities
        .get_mut(INSTANCE)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"][0] = json!(9);
    scene.entities.get_mut(INSTANCE).unwrap().label = "Placed instance".into();
    let mut new = old.clone();
    new.entities
        .get_mut(ROOT)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([8, 2, 0]);
    new.entities.get_mut(CHILD).unwrap().label = "Updated child".into();
    let rebased = rebase_prefab(&old, &new, &scene, INSTANCE, builder.model_registry()).unwrap();
    assert_eq!(rebased.entities[INSTANCE].label, "Placed instance");
    assert_eq!(
        rebased.entities[INSTANCE].components["engine.transform3d@1"]["translation"][0],
        9
    );
    assert_eq!(
        rebased.entities[&map[ROOT]].components["engine.transform3d@1"]["translation"],
        json!([5, 2, 0])
    );
    assert_eq!(rebased.entities[&map[CHILD]].label, "Updated child");
}
#[test]
fn rebase_rejects_untracked_child_changes_and_stale_overrides_without_mutation() {
    let builder = builder();
    let old = template();
    let expanded = expand_prefab(&old, &instance(), builder.model_registry()).unwrap();
    let generated = expanded.entity_map[CHILD].clone();
    let mut scene = destination(expanded);
    scene.entities.get_mut(&generated).unwrap().label = "Untracked edit".into();
    let before = scene.clone();
    assert!(
        rebase_prefab(&old, &old, &scene, INSTANCE, builder.model_registry())
            .unwrap_err()
            .iter()
            .any(|e| e.code == "prefab_local_edit")
    );
    assert_eq!(scene, before);
    let mut instance = instance();
    instance.overrides.push(PrefabOverride::SetLabel {
        entity: CHILD.into(),
        label: "Override".into(),
    });
    let mut removed = old.clone();
    removed.entities.remove(CHILD);
    assert!(
        expand_prefab(&removed, &instance, builder.model_registry())
            .unwrap_err()
            .iter()
            .any(|e| e.code == "stale_prefab_override")
    );
}
#[test]
fn unrelated_entity_collision_prevents_rebase() {
    let builder = builder();
    let old = template();
    let mut scene =
        destination(expand_prefab(&old, &instance(), builder.model_registry()).unwrap());
    let mut new = old.clone();
    let added = "71000000-0000-4000-8000-000000000003";
    new.entities.insert(
        added.into(),
        EntityDef {
            label: "New child".into(),
            parent: Some(ROOT.into()),
            components: BTreeMap::new(),
        },
    );
    let collision = prefab_entity_id(TEMPLATE, INSTANCE, added).unwrap();
    scene.entities.insert(
        collision,
        EntityDef {
            label: "Unrelated".into(),
            parent: None,
            components: BTreeMap::new(),
        },
    );
    assert!(
        rebase_prefab(&old, &new, &scene, INSTANCE, builder.model_registry())
            .unwrap_err()
            .iter()
            .any(|e| e.code == "prefab_id_collision")
    );
}

#[test]
fn cyclic_anchor_parent_and_forged_mapping_are_rejected() {
    let builder = builder();
    let mut instance = instance();
    instance.parent = Some(prefab_entity_id(TEMPLATE, INSTANCE, CHILD).unwrap());
    assert!(
        expand_prefab(&template(), &instance, builder.model_registry())
            .unwrap_err()
            .iter()
            .any(|e| e.code == "prefab_parent_cycle")
    );
    instance.parent = None;
    let mut scene =
        destination(expand_prefab(&template(), &instance, builder.model_registry()).unwrap());
    let metadata = scene
        .entities
        .get_mut(INSTANCE)
        .unwrap()
        .components
        .get_mut(PREFAB_INSTANCE)
        .unwrap();
    metadata["entity_map"][ROOT] = json!("79000000-0000-4000-8000-000000000001");
    assert!(
        !scene
            .validate_with_registry(builder.model_registry())
            .is_empty()
    );
}
#[test]
fn removing_template_child_with_external_dependent_fails_without_mutation() {
    let builder = builder();
    let old = template();
    let mut new = old.clone();
    new.entities.remove(CHILD);
    new.entities
        .get_mut(ROOT)
        .unwrap()
        .components
        .remove("demo.target@1");
    let expansion = expand_prefab(&old, &instance(), builder.model_registry()).unwrap();
    let generated = expansion.entity_map[CHILD].clone();
    let mut scene = destination(expansion);
    scene.entities.insert(
        "79000000-0000-4000-8000-000000000001".into(),
        EntityDef {
            label: "External dependent".into(),
            parent: Some(generated),
            components: BTreeMap::new(),
        },
    );
    let before = scene.clone();
    assert!(rebase_prefab(&old, &new, &scene, INSTANCE, builder.model_registry()).is_err());
    assert_eq!(scene, before);
}

#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReferenceArray {
    joints: serde_json::Value,
    target: serde_json::Value,
}
#[test]
fn declared_reference_arrays_remap_flat_uuids_and_reject_nested_or_nonstring_entries() {
    let mut builder = builder();
    builder
        .register_component::<ReferenceArray>(
            "demo.reference_array@1",
            json!({
                "fields":{"joints":{"type":"any"},"target":{"type":"any"}},
                "entity_references":["/joints","/target"]
            }),
            |_| Ok(()),
        )
        .unwrap();
    let mut source = template();
    source.entities.get_mut(ROOT).unwrap().components.insert(
        "demo.reference_array@1".into(),
        json!({"joints":[ROOT,CHILD],"target":null}),
    );
    let expanded = expand_prefab(&source, &instance(), builder.model_registry()).unwrap();
    let component =
        &expanded.entities[&expanded.entity_map[ROOT]].components["demo.reference_array@1"];
    assert_eq!(
        component["joints"],
        json!([expanded.entity_map[ROOT], expanded.entity_map[CHILD]])
    );
    assert!(component["target"].is_null());
    for invalid in [
        json!([[CHILD]]),
        json!([null]),
        json!([1]),
        json!(["not-a-local-uuid"]),
    ] {
        source
            .entities
            .get_mut(ROOT)
            .unwrap()
            .components
            .get_mut("demo.reference_array@1")
            .unwrap()["joints"] = invalid;
        assert!(
            expand_prefab(&source, &instance(), builder.model_registry())
                .unwrap_err()
                .iter()
                .any(|error| error.code == "invalid_prefab_reference")
        );
    }
}

#[test]
fn wildcard_remapping_is_atomic_and_deduplicates_overlapping_selectors() {
    let mut registry = engine_model::ComponentRegistry::new();
    registry
        .register_raw(
            "test.refs@1",
            json!({"entity_references":["/bindings/*", "/bindings/a"]}),
            |_, _| vec![],
        )
        .unwrap();
    let mut e = EntityDef {
        label: "Refs".into(),
        parent: None,
        components: BTreeMap::from([(
            "test.refs@1".into(),
            json!({"bindings":{"a":ROOT,"b":CHILD},"history":ROOT}),
        )]),
    };
    let before = e.clone();
    assert!(
        remap_entity_references(
            &mut e,
            &BTreeMap::from([(ROOT.into(), INSTANCE.into())]),
            &registry
        )
        .is_err()
    );
    assert_eq!(
        e, before,
        "missing second mapping must leave the first untouched"
    );
    remap_entity_references(
        &mut e,
        &BTreeMap::from([(ROOT.into(), CHILD.into()), (CHILD.into(), INSTANCE.into())]),
        &registry,
    )
    .unwrap();
    assert_eq!(e.components["test.refs@1"]["bindings"]["a"], json!(CHILD));
    assert_eq!(
        e.components["test.refs@1"]["bindings"]["b"],
        json!(INSTANCE)
    );
    assert_eq!(e.components["test.refs@1"]["history"], json!(ROOT));
}

#[test]
fn generated_identity_keeps_its_wire_spelling_and_rejects_alternate_forms() {
    let generated = prefab_entity_id(TEMPLATE, INSTANCE, CHILD).unwrap();
    assert_eq!(generated, "37e587ce-b5e0-8dcd-a6ed-9dfcffdda8aa");
    let expansion = expand_prefab(&template(), &instance(), builder().model_registry()).unwrap();
    let value = &expansion.entities[INSTANCE].components[PREFAB_INSTANCE];
    let link: PrefabLink = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(link.entity_map[CHILD], generated);
    for invalid in [
        generated.to_uppercase(),
        generated.replace('-', ""),
        format!("{{{generated}}}"),
        format!("urn:uuid:{generated}"),
    ] {
        for (template, instance, local) in [
            (invalid.as_str(), INSTANCE, CHILD),
            (TEMPLATE, invalid.as_str(), CHILD),
            (TEMPLATE, INSTANCE, invalid.as_str()),
        ] {
            assert_eq!(
                prefab_entity_id(template, instance, local).unwrap_err(),
                "Prefab identities must be canonical UUIDs"
            );
        }
        let mut wrong_mapping = link.clone();
        wrong_mapping.entity_map.insert(CHILD.into(), invalid);
        assert_eq!(
            validate_prefab_link(&wrong_mapping).unwrap_err(),
            "Prefab entity mapping must have unique canonical UUIDs"
        );
    }
}
