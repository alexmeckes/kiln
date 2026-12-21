use super::{failure, parameters::parameter_name, provenance::*, types::*};
use crate::prefab::{
    PREFAB_INSTANCE, PrefabLink, PrefabTemplate, prefab_entity_id, remap_entity_references,
    validate_prefab_link,
};
use engine_model::{ComponentRegistry, Diagnostic, EntityDef, Scene};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

/// Legacy documents retain their established semantic revision. Composition has
/// a distinct versioned domain so edits to pins/contracts cannot disappear when
/// they happen to produce identical resolved entity values.
pub fn prefab_source_revision(source: &PrefabSource) -> Result<String, String> {
    if source.composition.is_none() {
        engine_core::canonical_hash(source)?;
        Ok(engine_model::canonical_json_revision(source))
    } else {
        #[derive(serde::Serialize)]
        struct VersionedSource<'a> {
            prefab_composition_version: u32,
            source: &'a PrefabSource,
        }
        engine_core::canonical_hash(&VersionedSource {
            prefab_composition_version: 1,
            source,
        })
    }
}

pub fn parse_prefab_source(text: &str) -> Result<PrefabSource, Vec<Diagnostic>> {
    let value = engine_model::parse_unique_json(text, MAX_PREFAB_SOURCE_BYTES)
        .map_err(|message| failure("invalid_prefab_source", "", message))?;
    let source = serde_json::from_value(value)
        .map_err(|error| failure("invalid_prefab_source", "", error.to_string()))?;
    validate_prefab_source_shape(&source)?;
    Ok(source)
}

fn valid_source_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && !path.starts_with('/')
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn validate_reference(reference: &PrefabSourceReference) -> Result<(), Vec<Diagnostic>> {
    if !valid_source_path(&reference.path) || !crate::asset_id(&reference.revision) {
        return Err(failure(
            "invalid_prefab_dependency",
            "/composition",
            "Dependency requires a normalized relative path and SHA256 semantic revision",
        ));
    }
    Ok(())
}

fn validate_override_shape(overrides: &[crate::PrefabOverride]) -> Result<(), Vec<Diagnostic>> {
    // Reuse the flat contract for canonical IDs, pointer lengths and payload size.
    let link = PrefabLink {
        template_id: "00000000-0000-4000-8000-000000000001".into(),
        template_revision: "0".repeat(64),
        instance_id: "00000000-0000-4000-8000-000000000002".into(),
        source: None,
        entity_map: BTreeMap::new(),
        overrides: overrides.to_vec(),
    };
    validate_prefab_link(&link)
        .map_err(|error| failure("invalid_prefab_override", "/overrides", error))?;
    if overrides.iter().any(|operation| match operation {
        crate::PrefabOverride::SetProperty { component, .. }
        | crate::PrefabOverride::SetComponent { component, .. }
        | crate::PrefabOverride::RemoveComponent { component, .. } => {
            component == PREFAB_COMPOSITION
        }
        crate::PrefabOverride::SetLabel { .. } => false,
    }) {
        return Err(failure(
            "invalid_prefab_override",
            "/overrides",
            "Composition ownership metadata cannot be authored as an override",
        ));
    }
    Ok(())
}

fn validate_arguments(
    arguments: &BTreeMap<String, serde_json::Value>,
) -> Result<(), Vec<Diagnostic>> {
    if arguments.len() > MAX_PREFAB_PARAMETERS || arguments.keys().any(|name| !parameter_name(name))
    {
        return Err(failure(
            "invalid_prefab_parameters",
            "/parameters",
            "Parameter argument names or count are invalid",
        ));
    }
    let bytes = crate::json_byte_len(arguments)
        .map_err(|error| failure("invalid_prefab_parameters", "/parameters", error))?;
    if bytes > 1024 * 1024 {
        return Err(failure(
            "prefab_parameter_capacity",
            "/parameters",
            "Arguments exceed 1 MiB",
        ));
    }
    engine_core::canonical_hash(arguments)
        .map_err(|error| failure("invalid_prefab_parameters", "/parameters", error))?;
    Ok(())
}

pub fn validate_prefab_source_shape(source: &PrefabSource) -> Result<(), Vec<Diagnostic>> {
    validate_prefab_source_shape_info(source).map(|_| ())
}

fn validate_prefab_source_shape_info(
    source: &PrefabSource,
) -> Result<(usize, String), Vec<Diagnostic>> {
    let header = Scene {
        schema_version: source.schema_version,
        id: source.id.clone(),
        label: source.label.clone(),
        entities: BTreeMap::new(),
    };
    let diagnostics = header.validate();
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    if source.entities.len() > 4095
        || source
            .entities
            .keys()
            .any(|entity| !super::super::id(entity) || entity == &source.id)
        || source.entities.values().any(|entity| {
            entity.components.contains_key(PREFAB_INSTANCE)
                || entity.components.contains_key(PREFAB_COMPOSITION)
        })
    {
        return Err(failure(
            "invalid_prefab_source",
            "/entities",
            "Source entities require canonical identities, bounded capacity and no ownership metadata",
        ));
    }
    let bytes = crate::json_byte_len(source)
        .map_err(|error| failure("invalid_prefab_source", "", error))?;
    if bytes > MAX_PREFAB_SOURCE_BYTES {
        return Err(failure(
            "prefab_source_capacity",
            "",
            "Source exceeds 8 MiB",
        ));
    }
    let revision = prefab_source_revision(source)
        .map_err(|error| failure("invalid_prefab_source", "", error))?;
    if let Some(composition) = &source.composition {
        if composition.nested.len() > 64 || composition.parameters.len() > MAX_PREFAB_PARAMETERS {
            return Err(failure(
                "prefab_composition_capacity",
                "/composition",
                "At most 64 nested slots and 64 local parameter declarations are supported",
            ));
        }
        if let Some(base) = &composition.base {
            validate_reference(base)?;
        }
        validate_override_shape(&composition.overrides)?;
        let mut slots = BTreeSet::new();
        for slot in &composition.nested {
            if !super::super::id(&slot.id)
                || slot.id == source.id
                || !slots.insert(&slot.id)
                || slot
                    .parent
                    .as_ref()
                    .is_some_and(|parent| !super::super::id(parent) || parent == &slot.id)
            {
                return Err(failure(
                    "invalid_prefab_slot",
                    "/composition/nested",
                    "Nested slots require unique canonical IDs and a distinct parent",
                ));
            }
            validate_reference(&slot.source)?;
            validate_override_shape(&slot.overrides)?;
            validate_arguments(&slot.parameters)?;
        }
    }
    Ok((bytes, revision))
}

pub fn validate_prefab_composition_link(link: &PrefabCompositionLink) -> Result<(), String> {
    let validate = || -> Result<(), Vec<Diagnostic>> {
        validate_reference(&link.root)?;
        if link.dependencies.is_empty()
            || link.dependencies.len() > MAX_PREFAB_SOURCES
            || !link.dependencies.contains(&link.root)
            || link
                .dependencies
                .windows(2)
                .any(|pair| pair[0].path >= pair[1].path)
        {
            return Err(failure(
                "invalid_prefab_dependencies",
                "/dependencies",
                "Dependencies must be a sorted, unique complete closure including the root",
            ));
        }
        for reference in &link.dependencies {
            validate_reference(reference)?;
        }
        validate_arguments(&link.parameters)?;
        validate_override_shape(&link.overrides)?;
        Ok(())
    };
    validate().map_err(|errors| {
        errors
            .into_iter()
            .map(|error| error.message)
            .collect::<Vec<_>>()
            .join("; ")
    })
}

/// Resolve a caller-observed closure. One pinned revision per path is supported
/// per root; incompatible pins fail explicitly rather than choosing a winner.
/// `dependencies` includes the root and only sources actually consumed.
pub fn resolve_prefab(
    root: &str,
    sources: &BTreeMap<String, PinnedPrefabSource>,
    registry: &ComponentRegistry,
) -> Result<ResolvedPrefab, Vec<Diagnostic>> {
    if sources.is_empty() || sources.len() > MAX_PREFAB_SOURCES {
        return Err(failure(
            "prefab_dependency_capacity",
            "/sources",
            "Source closure requires 1..64 sources",
        ));
    }
    let mut bytes = 0usize;
    for (path, pinned) in sources {
        if !valid_source_path(path) || !crate::asset_id(&pinned.revision) {
            return Err(failure(
                "invalid_prefab_dependency",
                "/composition",
                "Dependency requires a normalized relative path and SHA256 semantic revision",
            ));
        }
        let (source_bytes, actual_revision) = validate_prefab_source_shape_info(&pinned.source)?;
        if actual_revision != pinned.revision {
            return Err(failure(
                "stale_prefab_dependency",
                path,
                "Supplied source does not match its pinned semantic revision",
            ));
        }
        bytes += source_bytes;
        if bytes > MAX_PREFAB_CLOSURE_BYTES {
            return Err(failure(
                "prefab_dependency_capacity",
                "/sources",
                "Source closure exceeds 32 MiB",
            ));
        }
    }
    let mut context = Resolver {
        sources,
        registry,
        stack: Vec::new(),
        visits: 0,
    };
    context.resolve(root)
}

struct Resolver<'a> {
    sources: &'a BTreeMap<String, PinnedPrefabSource>,
    registry: &'a ComponentRegistry,
    stack: Vec<String>,
    visits: usize,
}

impl Resolver<'_> {
    fn dependency(
        &mut self,
        reference: &PrefabSourceReference,
    ) -> Result<ResolvedPrefab, Vec<Diagnostic>> {
        let source = self.sources.get(&reference.path).ok_or_else(|| {
            failure(
                "missing_prefab_dependency",
                &reference.path,
                "Pinned dependency is absent from the source closure",
            )
        })?;
        if source.revision != reference.revision {
            return Err(failure(
                "stale_prefab_dependency",
                &reference.path,
                "Dependency revision differs from the authored pin",
            ));
        }
        self.resolve(&reference.path)
    }

    fn resolve(&mut self, path: &str) -> Result<ResolvedPrefab, Vec<Diagnostic>> {
        if self.stack.iter().any(|ancestor| ancestor == path) {
            return Err(failure(
                "prefab_dependency_cycle",
                path,
                format!("Dependency cycle: {} -> {path}", self.stack.join(" -> ")),
            ));
        }
        self.visits += 1;
        if self.stack.len() >= MAX_PREFAB_DEPTH || self.visits > 4096 {
            return Err(failure(
                "prefab_dependency_capacity",
                path,
                "Composition exceeds depth 16 or 4096 source visits",
            ));
        }
        let pinned = self.sources.get(path).ok_or_else(|| {
            failure(
                "missing_prefab_dependency",
                path,
                "Root source is absent from the source closure",
            )
        })?;
        let source = &pinned.source;
        let root = PrefabSourceReference {
            path: path.into(),
            revision: pinned.revision.clone(),
        };
        self.stack.push(path.into());
        let mut resolved = if let Some(base) = source
            .composition
            .as_ref()
            .and_then(|value| value.base.as_ref())
        {
            self.dependency(base)?
        } else {
            ResolvedPrefab {
                template: PrefabTemplate {
                    schema_version: 1,
                    id: source.id.clone(),
                    label: source.label.clone(),
                    entities: BTreeMap::new(),
                },
                root: root.clone(),
                dependencies: Vec::new(),
                parameters: BTreeMap::new(),
                provenance: BTreeMap::new(),
            }
        };
        let mut parameter_sources = BTreeMap::new();
        for (name, parameter) in &resolved.parameters {
            let prefixes = parameter
                .bindings
                .iter()
                .map(|binding| {
                    format!(
                        "/entities/{}/components/{}{}",
                        binding.entity,
                        super::pointer_segment(&binding.component),
                        binding.path
                    )
                })
                .collect::<Vec<_>>();
            if let Some(origin) = resolved
                .provenance
                .iter()
                .filter(|(path, _)| {
                    prefixes
                        .iter()
                        .any(|prefix| *path == prefix || path.starts_with(&format!("{prefix}/")))
                })
                .flat_map(|(_, history)| history.iter().rev())
                .find(|origin| {
                    origin.parameter.as_ref() == Some(name)
                        && origin.stage == PrefabValueStage::ParameterDefault
                        && origin.nested_path.is_empty()
                })
            {
                parameter_sources.insert(name.clone(), origin.source.clone());
            }
        }
        resolved.template.id.clone_from(&source.id);
        resolved.template.label.clone_from(&source.label);
        resolved.root = root.clone();
        resolved.dependencies.push(root.clone());
        for (entity_id, entity) in &source.entities {
            insert_entity(&mut resolved.template.entities, entity_id, entity.clone())?;
            record_entity(
                &mut resolved.provenance,
                entity_id,
                entity,
                &origin(&root, entity_id, PrefabValueStage::Source),
            )?;
        }
        if let Some(composition) = &source.composition {
            for slot in &composition.nested {
                let child = self.dependency(&slot.source)?;
                self.append_nested(&mut resolved, slot, child)?;
            }
            apply_traced_overrides(
                &mut resolved.template.entities,
                &mut resolved.provenance,
                &composition.overrides,
                &root,
                PrefabValueStage::VariantOverride,
                None,
            )?;
            resolved.parameters.extend(composition.parameters.clone());
            for name in composition.parameters.keys() {
                parameter_sources.insert(name.clone(), root.clone());
            }
        }
        let defaults = super::parameters::parameter_overrides(
            &resolved.template.entities,
            &resolved.parameters,
            &BTreeMap::new(),
            true,
        )?;
        for (name, operation) in defaults {
            apply_traced_overrides(
                &mut resolved.template.entities,
                &mut resolved.provenance,
                &[operation],
                parameter_sources.get(&name).unwrap_or(&root),
                PrefabValueStage::ParameterDefault,
                Some(&name),
            )?;
        }
        validate_resolved_template(&resolved.template, self.registry)?;
        resolved.dependencies.sort();
        resolved.dependencies.dedup();
        if resolved.provenance.len() > MAX_PREFAB_PROVENANCE_FIELDS
            || serde_json::to_vec(&resolved)
                .expect("Resolved prefab serializes")
                .len()
                > MAX_PREFAB_CLOSURE_BYTES
        {
            return Err(failure(
                "prefab_provenance_capacity",
                path,
                "Resolved template and provenance exceed their bounded output capacity",
            ));
        }
        self.stack.pop();
        Ok(resolved)
    }

    fn append_nested(
        &self,
        resolved: &mut ResolvedPrefab,
        slot: &PrefabNestedInstance,
        mut child: ResolvedPrefab,
    ) -> Result<(), Vec<Diagnostic>> {
        if resolved.template.entities.len() + child.template.entities.len() + 1 > 4095 {
            return Err(failure(
                "prefab_capacity",
                "/composition/nested",
                "Flattened template exceeds 4095 entities",
            ));
        }
        let parameters = super::parameters::parameter_overrides(
            &child.template.entities,
            &child.parameters,
            &slot.parameters,
            false,
        )?;
        for (name, operation) in parameters {
            apply_traced_overrides(
                &mut child.template.entities,
                &mut child.provenance,
                &[operation],
                &resolved.root,
                PrefabValueStage::ParameterArgument,
                Some(&name),
            )?;
        }
        apply_traced_overrides(
            &mut child.template.entities,
            &mut child.provenance,
            &slot.overrides,
            &resolved.root,
            PrefabValueStage::InstanceOverride,
            None,
        )?;
        validate_resolved_template(&child.template, self.registry)?;
        let mapping = child
            .template
            .entities
            .keys()
            .map(|local| {
                prefab_entity_id(&child.template.id, &slot.id, local)
                    .map(|id| (local.clone(), id))
                    .map_err(|error| failure("prefab_identity", "/composition/nested", error))
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        for (local, mut entity) in child.template.entities {
            entity.parent = Some(
                entity
                    .parent
                    .as_ref()
                    .map_or_else(|| slot.id.clone(), |parent| mapping[parent].clone()),
            );
            remap_entity_references(&mut entity, &mapping, self.registry)?;
            insert_entity(&mut resolved.template.entities, &mapping[&local], entity)?;
        }
        let anchor = EntityDef {
            label: child.template.label,
            parent: slot.parent.clone(),
            components: BTreeMap::from([("engine.transform3d@1".into(), json!(slot.transform))]),
        };
        insert_entity(&mut resolved.template.entities, &slot.id, anchor.clone())?;
        record_entity(
            &mut resolved.provenance,
            &slot.id,
            &anchor,
            &origin(&resolved.root, &slot.id, PrefabValueStage::NestedPlacement),
        )?;
        resolved.provenance.extend(remap_provenance(
            child.provenance,
            &mapping,
            Some(&slot.id),
        )?);
        resolved.dependencies.extend(child.dependencies);
        Ok(())
    }
}

fn insert_entity(
    entities: &mut BTreeMap<String, EntityDef>,
    id: &str,
    entity: EntityDef,
) -> Result<(), Vec<Diagnostic>> {
    if entities.contains_key(id) {
        return Err(failure(
            "prefab_id_collision",
            format!("/entities/{id}"),
            "Authored, inherited and nested entity IDs must be distinct; use an explicit override for inherited values",
        ));
    }
    entities.insert(id.into(), entity);
    Ok(())
}

pub(super) fn validate_resolved_template(
    template: &PrefabTemplate,
    registry: &ComponentRegistry,
) -> Result<(), Vec<Diagnostic>> {
    if template.entities.is_empty() || template.entities.len() > 4095 {
        return Err(failure(
            "prefab_capacity",
            "/entities",
            "Resolved template requires 1..4095 entities",
        ));
    }
    let mut scene = Scene {
        schema_version: template.schema_version,
        id: template.id.clone(),
        label: template.label.clone(),
        entities: template.entities.clone(),
    };
    if serde_json::to_vec(&scene).expect("Scene serializes").len() > MAX_PREFAB_SOURCE_BYTES {
        return Err(failure(
            "prefab_capacity",
            "/entities",
            "Resolved template exceeds 8 MiB",
        ));
    }
    let errors = scene.validate_with_registry(registry);
    if !errors.is_empty() {
        return Err(errors);
    }
    // Component descriptors declare references independently of custom typed
    // validators. Enforce the same closed reference graph as final expansion,
    // even when this resolution is only being inspected or saved as a source.
    let identity_map = scene
        .entities
        .keys()
        .map(|id| (id.clone(), id.clone()))
        .collect();
    for entity in scene.entities.values_mut() {
        remap_entity_references(entity, &identity_map, registry)?;
    }
    Ok(())
}
