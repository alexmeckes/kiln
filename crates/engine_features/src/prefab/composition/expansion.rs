use super::{failure, parameters::parameter_overrides, provenance::*, types::*};
use crate::prefab::{PREFAB_INSTANCE, PrefabInstance, PrefabLink, expand_prefab};
use engine_model::{ComponentRegistry, Diagnostic, Scene};
use serde_json::Value;
use std::collections::BTreeMap;

/// Bind named arguments before explicit instance overrides. The existing flat
/// link records effective writes; composition metadata preserves author intent.
pub fn expand_resolved_prefab(
    resolved: &ResolvedPrefab,
    instance: &PrefabInstance,
    arguments: &BTreeMap<String, Value>,
    registry: &ComponentRegistry,
) -> Result<ComposedPrefabExpansion, Vec<Diagnostic>> {
    if resolved.provenance.len() > MAX_PREFAB_PROVENANCE_FIELDS
        || serde_json::to_vec(resolved)
            .map_err(|error| failure("invalid_prefab_resolution", "", error.to_string()))?
            .len()
            > MAX_PREFAB_CLOSURE_BYTES
    {
        return Err(failure(
            "prefab_provenance_capacity",
            "/provenance",
            "Resolved input exceeds bounded output capacity",
        ));
    }
    if instance.source.as_deref() != Some(resolved.root.path.as_str()) {
        return Err(failure(
            "prefab_source_mismatch",
            "/instance/source",
            "Composed instance source must match the resolved root path",
        ));
    }
    let metadata = PrefabCompositionLink {
        root: resolved.root.clone(),
        dependencies: resolved.dependencies.clone(),
        parameters: arguments.clone(),
        overrides: instance.overrides.clone(),
    };
    super::validate_prefab_composition_link(&metadata)
        .map_err(|error| failure("invalid_prefab_composition", "/instance", error))?;
    let parameters = parameter_overrides(
        &resolved.template.entities,
        &resolved.parameters,
        arguments,
        false,
    )?;
    let mut effective = instance.clone();
    effective.overrides = parameters
        .iter()
        .map(|(_, operation)| operation.clone())
        .collect();
    effective.overrides.extend(instance.overrides.clone());
    let mut expansion = expand_prefab(&resolved.template, &effective, registry)?;
    expansion
        .entities
        .get_mut(&instance.id)
        .expect("Expansion has an anchor")
        .components
        .insert(
            PREFAB_COMPOSITION.into(),
            serde_json::to_value(&metadata).expect("Metadata serializes"),
        );
    let mut provenance = resolved.provenance.clone();
    let mut entities = resolved.template.entities.clone();
    for (name, operation) in parameters {
        apply_traced_overrides(
            &mut entities,
            &mut provenance,
            &[operation],
            &resolved.root,
            PrefabValueStage::ParameterArgument,
            Some(&name),
        )?;
    }
    apply_traced_overrides(
        &mut entities,
        &mut provenance,
        &instance.overrides,
        &resolved.root,
        PrefabValueStage::InstanceOverride,
        None,
    )?;
    provenance = remap_provenance(provenance, &expansion.entity_map, None)?;
    // The external anchor parent is validated by the destination-scene caller.
    let mut internal = Scene {
        schema_version: 1,
        id: resolved.template.id.clone(),
        label: resolved.template.label.clone(),
        entities: expansion.entities.clone(),
    };
    internal.entities.get_mut(&instance.id).unwrap().parent = None;
    validate_scene(&internal, registry)?;
    Ok(ComposedPrefabExpansion {
        expansion,
        metadata,
        provenance,
    })
}

pub fn rebase_resolved_prefab(
    old: &ResolvedPrefab,
    new: &ResolvedPrefab,
    scene: &Scene,
    instance_id: &str,
    registry: &ComponentRegistry,
) -> Result<Scene, Vec<Diagnostic>> {
    let result = rebase_resolved_prefab_candidate(old, new, scene, instance_id, registry)?;
    validate_scene(&result, registry)?;
    Ok(result)
}

/// Produce one replacement without validating cross-instance references in an
/// intermediate scene. The coordinated caller must validate its final candidate.
pub fn rebase_resolved_prefab_candidate(
    old: &ResolvedPrefab,
    new: &ResolvedPrefab,
    scene: &Scene,
    instance_id: &str,
    registry: &ComponentRegistry,
) -> Result<Scene, Vec<Diagnostic>> {
    replace_instance(old, new, scene, instance_id, None, registry)
}

/// Replace the complete explicit argument map; omitted names use source defaults.
/// This operation checks the original generated contents before changing values.
pub fn update_resolved_prefab_parameters(
    resolved: &ResolvedPrefab,
    scene: &Scene,
    instance_id: &str,
    arguments: &BTreeMap<String, Value>,
    registry: &ComponentRegistry,
) -> Result<Scene, Vec<Diagnostic>> {
    let result = replace_instance(
        resolved,
        resolved,
        scene,
        instance_id,
        Some(arguments),
        registry,
    )?;
    validate_scene(&result, registry)?;
    Ok(result)
}

fn replace_instance(
    old: &ResolvedPrefab,
    new: &ResolvedPrefab,
    scene: &Scene,
    instance_id: &str,
    new_arguments: Option<&BTreeMap<String, Value>>,
    registry: &ComponentRegistry,
) -> Result<Scene, Vec<Diagnostic>> {
    let anchor = scene.entities.get(instance_id).ok_or_else(|| {
        failure(
            "missing_prefab_instance",
            "/entities",
            "Instance anchor does not exist",
        )
    })?;
    let link: PrefabLink = serde_json::from_value(
        anchor
            .components
            .get(PREFAB_INSTANCE)
            .ok_or_else(|| {
                failure(
                    "missing_prefab_link",
                    "/entities",
                    "Anchor has no prefab ownership metadata",
                )
            })?
            .clone(),
    )
    .map_err(|error| failure("invalid_prefab_link", "/entities", error.to_string()))?;
    let metadata: Option<PrefabCompositionLink> = anchor
        .components
        .get(PREFAB_COMPOSITION)
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()
        .map_err(|error| failure("invalid_prefab_composition", "/entities", error.to_string()))?;
    if link.instance_id != instance_id
        || link.template_id != old.template.id
        || new.template.id != old.template.id
        || old.root.path != new.root.path
        || link.source.as_deref() != Some(old.root.path.as_str())
        || link.template_revision != crate::prefab_revision(&old.template)
    {
        return Err(failure(
            "stale_prefab_base",
            "/entities",
            "Stored instance identity/source does not match the resolved old template",
        ));
    }
    let (arguments, explicit_overrides) = if let Some(metadata) = &metadata {
        super::validate_prefab_composition_link(metadata)
            .map_err(|error| failure("invalid_prefab_composition", "/entities", error))?;
        if metadata.root != old.root || metadata.dependencies != old.dependencies {
            return Err(failure(
                "stale_prefab_base",
                "/entities",
                "Recorded source closure does not match the resolved old template",
            ));
        }
        (metadata.parameters.clone(), metadata.overrides.clone())
    } else {
        (BTreeMap::new(), link.overrides.clone())
    };
    let instance = PrefabInstance {
        id: instance_id.into(),
        template_id: old.template.id.clone(),
        parent: anchor.parent.clone(),
        transform: serde_json::from_value(
            anchor
                .components
                .get("engine.transform3d@1")
                .ok_or_else(|| {
                    failure(
                        "missing_prefab_transform",
                        "/entities",
                        "Anchor transform is missing",
                    )
                })?
                .clone(),
        )
        .map_err(|error| failure("invalid_prefab_transform", "/entities", error.to_string()))?,
        source: link.source.clone(),
        overrides: explicit_overrides,
    };
    let previous = expand_resolved_prefab(old, &instance, &arguments, registry)?;
    let expected_link = &previous.expansion.entities[instance_id].components[PREFAB_INSTANCE];
    if !same_value(
        expected_link,
        &serde_json::to_value(&link).expect("Link serializes"),
    )? {
        return Err(failure(
            "invalid_prefab_mapping",
            "/entities",
            "Stored mapping or effective overrides disagree with the resolved parameter intent",
        ));
    }
    for id in previous.expansion.entity_map.values() {
        let actual = scene.entities.get(id).ok_or_else(|| {
            failure(
                "prefab_local_edit",
                format!("/entities/{id}"),
                "Generated entity was removed outside prefab operations",
            )
        })?;
        if !same_value(actual, &previous.expansion.entities[id])? {
            return Err(failure(
                "prefab_local_edit",
                format!("/entities/{id}"),
                "Generated entity has untracked edits; record explicit overrides before updating",
            ));
        }
    }
    let mut next = expand_resolved_prefab(
        new,
        &instance,
        new_arguments.unwrap_or(&arguments),
        registry,
    )?
    .expansion;
    for id in next.entity_map.values() {
        if scene.entities.contains_key(id) && !link.entity_map.values().any(|old| old == id) {
            return Err(failure(
                "prefab_id_collision",
                format!("/entities/{id}"),
                "New prefab entity would replace an unrelated entity",
            ));
        }
    }
    let mut result = scene.clone();
    for id in link.entity_map.values() {
        result.entities.remove(id);
    }
    let generated_anchor = next
        .entities
        .remove(instance_id)
        .expect("Expansion has anchor");
    let mut preserved_anchor = anchor.clone();
    for component in [PREFAB_INSTANCE, PREFAB_COMPOSITION] {
        preserved_anchor.components.insert(
            component.into(),
            generated_anchor.components[component].clone(),
        );
    }
    result.entities.insert(instance_id.into(), preserved_anchor);
    result.entities.extend(next.entities);
    Ok(result)
}

fn same_value(
    left: &impl serde::Serialize,
    right: &impl serde::Serialize,
) -> Result<bool, Vec<Diagnostic>> {
    Ok(engine_core::canonical_hash(left)
        .map_err(|error| failure("prefab_hash", "/entities", error))?
        == engine_core::canonical_hash(right)
            .map_err(|error| failure("prefab_hash", "/entities", error))?)
}

fn validate_scene(scene: &Scene, registry: &ComponentRegistry) -> Result<(), Vec<Diagnostic>> {
    let errors = scene.validate_with_registry(registry);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}
