//! Pure authored-template expansion. IDs are deterministic SHA256-derived UUIDv8.
//! Prefab placement belongs to a stable anchor; generated child edits must be
//! represented by explicit overrides before a template rebase can replace them.
use engine_core::{Component, Transform};
use engine_model::{ComponentRegistry, Diagnostic, EntityDef, Scene, parse_canonical_uuid};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;
mod composition;
pub use composition::*;
pub const PREFAB_INSTANCE: &str = "engine.prefab_instance@1";
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PrefabTemplate {
    pub schema_version: u32,
    pub id: String,
    pub label: String,
    pub entities: BTreeMap<String, EntityDef>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PrefabInstance {
    pub id: String,
    pub template_id: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub transform: Transform,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub overrides: Vec<PrefabOverride>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum PrefabOverride {
    SetProperty {
        entity: String,
        component: String,
        path: String,
        value: Value,
    },
    SetComponent {
        entity: String,
        component: String,
        value: Value,
    },
    RemoveComponent {
        entity: String,
        component: String,
    },
    SetLabel {
        entity: String,
        label: String,
    },
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PrefabLink {
    pub template_id: String,
    pub template_revision: String,
    pub instance_id: String,
    pub source: Option<String>,
    pub entity_map: BTreeMap<String, String>,
    pub overrides: Vec<PrefabOverride>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PrefabExpansion {
    pub root_id: String,
    pub template_revision: String,
    pub entity_map: BTreeMap<String, String>,
    pub entities: BTreeMap<String, EntityDef>,
}
fn id(value: &str) -> bool {
    parse_canonical_uuid(value).is_some()
}
fn error(code: &str, path: impl Into<String>, message: impl Into<String>) -> Vec<Diagnostic> {
    vec![Diagnostic::new(code, path, message)]
}
pub fn prefab_revision(template: &PrefabTemplate) -> String {
    engine_core::canonical_hash(template).unwrap_or_else(|_| {
        Scene {
            schema_version: template.schema_version,
            id: template.id.clone(),
            label: template.label.clone(),
            entities: template.entities.clone(),
        }
        .revision()
    })
}
/// Identity depends only on template, instance and local entity identity, never path,
/// label, contents, enumeration order, or the current template revision.
pub fn prefab_entity_id(
    template_id: &str,
    instance_id: &str,
    local_id: &str,
) -> Result<String, String> {
    let [Some(template), Some(instance), Some(local)] =
        [template_id, instance_id, local_id].map(parse_canonical_uuid)
    else {
        return Err("Prefab identities must be canonical UUIDs".into());
    };
    Ok(derived_entity_uuid(template, instance, local)
        .hyphenated()
        .to_string())
}

fn derived_entity_uuid(template: Uuid, instance: Uuid, local: Uuid) -> Uuid {
    let mut hash = Sha256::new();
    hash.update(b"engine-prefab-uuid-v8\0");
    for id in [template, instance, local] {
        hash.update(id.as_bytes());
    }
    let mut bytes: [u8; 16] = hash.finalize()[..16].try_into().unwrap();
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}
pub fn validate_prefab_link(link: &PrefabLink) -> Result<(), String> {
    let (Some(template), Some(instance)) = (
        parse_canonical_uuid(&link.template_id),
        parse_canonical_uuid(&link.instance_id),
    ) else {
        return Err("Invalid prefab identity, revision, source or capacity".into());
    };
    if !crate::asset_id(&link.template_revision)
        || link.entity_map.len() > 4095
        || link.overrides.len() > 1024
        || link
            .source
            .as_ref()
            .is_some_and(|v| v.is_empty() || v.len() > 1024 || v.chars().any(char::is_control))
    {
        return Err("Invalid prefab identity, revision, source or capacity".into());
    }
    let mut ids = BTreeSet::new();
    for (local, world) in &link.entity_map {
        let valid = parse_canonical_uuid(local).is_some_and(|local| {
            // The derived spelling is canonical by construction. Comparing the original
            // text also rejects alternate spellings of the same UUID.
            let derived = derived_entity_uuid(template, instance, local);
            derived.hyphenated().encode_lower(&mut [0; 36]) == world.as_str()
        });
        if !valid || world == &link.instance_id || !ids.insert(world) {
            return Err("Prefab entity mapping must have unique canonical UUIDs".into());
        }
    }
    for operation in &link.overrides {
        let (entity, component, path) = match operation {
            PrefabOverride::SetProperty {
                entity,
                component,
                path,
                ..
            } => (entity, Some(component), Some(path)),
            PrefabOverride::SetComponent {
                entity, component, ..
            }
            | PrefabOverride::RemoveComponent { entity, component } => {
                (entity, Some(component), None)
            }
            PrefabOverride::SetLabel { entity, .. } => (entity, None, None),
        };
        if !id(entity)
            || component.is_some_and(|c| {
                c.is_empty() || c.len() > 128 || c == PREFAB_INSTANCE || c == PREFAB_COMPOSITION
            })
            || path.is_some_and(|p| p.len() > 512 || (!p.is_empty() && !p.starts_with('/')))
        {
            return Err("Invalid prefab override target/component/pointer".into());
        }
    }
    if serde_json::to_vec(&link.overrides)
        .map_err(|e| e.to_string())?
        .len()
        > 1024 * 1024
    {
        return Err("Prefab overrides exceed1MiB".into());
    }
    Ok(())
}
fn apply_overrides(
    entities: &mut BTreeMap<String, EntityDef>,
    overrides: &[PrefabOverride],
) -> Result<(), Vec<Diagnostic>> {
    for (index, operation) in overrides.iter().enumerate() {
        let local = match operation {
            PrefabOverride::SetProperty { entity, .. }
            | PrefabOverride::SetComponent { entity, .. }
            | PrefabOverride::RemoveComponent { entity, .. }
            | PrefabOverride::SetLabel { entity, .. } => entity,
        };
        let path = format!("/overrides/{index}");
        let entity = entities.get_mut(local).ok_or_else(|| {
            error(
                "stale_prefab_override",
                &path,
                format!("Template entity {local} no longer exists"),
            )
        })?;
        match operation {
            PrefabOverride::SetLabel { label, .. } => entity.label = label.clone(),
            PrefabOverride::SetComponent {
                component, value, ..
            } => {
                entity.components.insert(component.clone(), value.clone());
            }
            PrefabOverride::RemoveComponent { component, .. } => {
                if entity.components.remove(component).is_none() {
                    return Err(error(
                        "stale_prefab_override",
                        &path,
                        format!("Component {component} no longer exists"),
                    ));
                }
            }
            PrefabOverride::SetProperty {
                component,
                path: pointer,
                value,
                ..
            } => {
                let component = entity.components.get_mut(component).ok_or_else(|| {
                    error(
                        "stale_prefab_override",
                        &path,
                        "Target component no longer exists",
                    )
                })?;
                let target = component.pointer_mut(pointer).ok_or_else(|| {
                    error(
                        "stale_prefab_override",
                        &path,
                        "Target property no longer exists",
                    )
                })?;
                *target = value.clone();
            }
        }
    }
    Ok(())
}
/// Component descriptors may declare entity_references:["/target",...]. Such
/// UUID strings, null scalar references, flat arrays of UUID strings and wildcard
/// object/array selectors are supported. Declared fields are remapped explicitly; arbitrary UUID-looking strings
/// (asset IDs, labels, user data) are never heuristically rewritten.
/// Remap all explicitly declared component entity references through a closed
/// identity map. Shared by prefab instantiation and additive scene admission.
pub fn remap_entity_references(
    entity: &mut EntityDef,
    map: &BTreeMap<String, String>,
    registry: &ComponentRegistry,
) -> Result<(), Vec<Diagnostic>> {
    let references = registry.entity_references(entity).map_err(|mut errors| {
        // Preserve the public prefab diagnostic while sharing selector semantics.
        for error in &mut errors {
            error.code = "invalid_prefab_reference".into();
        }
        errors
    })?;
    // Resolve all destinations before publishing any remap. Wildcard and explicit
    // selectors can overlap; concrete paths are deduplicated by the shared walker.
    let updates = references
        .into_iter()
        .map(|r| {
            let mapped = map.get(&r.entity_id).ok_or_else(|| {
                error(
                    "invalid_prefab_reference",
                    &r.pointer,
                    format!("Entity reference {} is outside this template", r.entity_id),
                )
            })?;
            Ok((r.component, r.pointer, mapped.clone()))
        })
        .collect::<Result<Vec<_>, Vec<Diagnostic>>>()?;
    for (component, pointer, id) in updates {
        *entity
            .components
            .get_mut(&component)
            .unwrap()
            .pointer_mut(&pointer)
            .unwrap() = Value::String(id);
    }
    Ok(())
}
pub fn expand_prefab(
    template: &PrefabTemplate,
    instance: &PrefabInstance,
    registry: &ComponentRegistry,
) -> Result<PrefabExpansion, Vec<Diagnostic>> {
    let template_scene = Scene {
        schema_version: template.schema_version,
        id: template.id.clone(),
        label: template.label.clone(),
        entities: template.entities.clone(),
    };
    let errors = template_scene.validate_with_registry(registry);
    if !errors.is_empty() {
        return Err(errors);
    }
    if template.entities.len() > 4095 || template.entities.is_empty() {
        return Err(error(
            "prefab_capacity",
            "/entities",
            "Template requires1..4095 entities; one slot is reserved for the instance anchor",
        ));
    }
    if template.entities.values().any(|e| {
        e.components.contains_key(PREFAB_INSTANCE) || e.components.contains_key(PREFAB_COMPOSITION)
    }) {
        return Err(error(
            "nested_prefab",
            "/entities",
            "Nested prefab links must be expanded before creating a template",
        ));
    }
    if !id(&instance.id)
        || instance.id == template.id
        || instance.template_id != template.id
        || instance
            .parent
            .as_ref()
            .is_some_and(|p| !id(p) || p == &instance.id)
    {
        return Err(error(
            "prefab_identity",
            "/instance",
            "Invalid instance/parent/template identity",
        ));
    }
    let map = template
        .entities
        .keys()
        .map(|local| {
            Ok((
                local.clone(),
                prefab_entity_id(&template.id, &instance.id, local)
                    .map_err(|e| error("prefab_identity", "/entities", e))?,
            ))
        })
        .collect::<Result<BTreeMap<_, _>, Vec<Diagnostic>>>()?;
    if instance
        .parent
        .as_ref()
        .is_some_and(|parent| map.values().any(|id| id == parent))
    {
        return Err(error(
            "prefab_parent_cycle",
            "/instance/parent",
            "Instance parent cannot be one of its generated children",
        ));
    }
    let revision = prefab_revision(template);
    let link = PrefabLink {
        template_id: template.id.clone(),
        template_revision: revision.clone(),
        instance_id: instance.id.clone(),
        source: instance.source.clone(),
        entity_map: map.clone(),
        overrides: instance.overrides.clone(),
    };
    validate_prefab_link(&link).map_err(|e| error("invalid_prefab_link", "/instance", e))?;
    let mut local = template.entities.clone();
    apply_overrides(&mut local, &instance.overrides)?;
    let mut entities = BTreeMap::new();
    for (local_id, mut entity) in local {
        entity.parent = Some(
            entity
                .parent
                .as_ref()
                .map_or_else(|| instance.id.clone(), |parent| map[parent].clone()),
        );
        remap_entity_references(&mut entity, &map, registry)?;
        entities.insert(map[&local_id].clone(), entity);
    }
    entities.insert(
        instance.id.clone(),
        EntityDef {
            label: template.label.clone(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(instance.transform)),
                (PREFAB_INSTANCE.into(), json!(link)),
            ]),
        },
    );
    // Validate internal graph before attaching the external parent supplied by
    // the caller. The caller validates the completed destination scene as well.
    let scene = Scene {
        schema_version: 1,
        id: template.id.clone(),
        label: template.label.clone(),
        entities: entities.clone(),
    };
    let errors = scene.validate_with_registry(registry);
    if !errors.is_empty() {
        return Err(errors);
    }
    entities.get_mut(&instance.id).unwrap().parent = instance.parent.clone();
    Ok(PrefabExpansion {
        root_id: instance.id.clone(),
        template_revision: revision,
        entity_map: map,
        entities,
    })
}
pub fn rebase_prefab(
    old: &PrefabTemplate,
    new: &PrefabTemplate,
    scene: &Scene,
    instance_id: &str,
    registry: &ComponentRegistry,
) -> Result<Scene, Vec<Diagnostic>> {
    let result = rebase_prefab_candidate(old, new, scene, instance_id, registry)?;
    let errors = result.validate_with_registry(registry);
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(result)
}
/// Produce one replacement inside a coordinated rollout. The caller must
/// validate the complete final scene after replacing every affected instance.
pub fn rebase_prefab_candidate(
    old: &PrefabTemplate,
    new: &PrefabTemplate,
    scene: &Scene,
    instance_id: &str,
    registry: &ComponentRegistry,
) -> Result<Scene, Vec<Diagnostic>> {
    let anchor = scene.entities.get(instance_id).ok_or_else(|| {
        error(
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
                error(
                    "missing_prefab_link",
                    "/entities",
                    "Anchor has no prefab metadata",
                )
            })?
            .clone(),
    )
    .map_err(|e| error("invalid_prefab_link", "/entities", e.to_string()))?;
    if link.instance_id != instance_id
        || link.template_id != old.id
        || old.id != new.id
        || link.template_revision != prefab_revision(old)
    {
        return Err(error(
            "stale_prefab_base",
            "/entities",
            "Stored template identity/revision does not match the supplied old template",
        ));
    }
    let transform = serde_json::from_value(
        anchor
            .components
            .get("engine.transform3d@1")
            .ok_or_else(|| {
                error(
                    "missing_prefab_transform",
                    "/entities",
                    "Anchor transform missing",
                )
            })?
            .clone(),
    )
    .map_err(|e| error("invalid_prefab_transform", "/entities", e.to_string()))?;
    let instance = PrefabInstance {
        id: instance_id.into(),
        template_id: old.id.clone(),
        parent: anchor.parent.clone(),
        transform,
        source: link.source.clone(),
        overrides: link.overrides.clone(),
    };
    let previous = expand_prefab(old, &instance, registry)?;
    if previous.entity_map != link.entity_map {
        return Err(error(
            "invalid_prefab_mapping",
            "/entities",
            "Stored prefab mapping disagrees with deterministic IDs",
        ));
    }
    for id in previous.entity_map.values() {
        let actual = scene.entities.get(id).ok_or_else(|| {
            error(
                "prefab_local_edit",
                "/entities",
                format!("Generated entity {id} was removed outside prefab overrides"),
            )
        })?;
        if engine_core::canonical_hash(actual).map_err(|e| error("prefab_hash", "/entities", e))?
            != engine_core::canonical_hash(&previous.entities[id])
                .map_err(|e| error("prefab_hash", "/entities", e))?
        {
            return Err(error(
                "prefab_local_edit",
                format!("/entities/{id}"),
                "Generated entity has untracked edits; record explicit overrides before rebasing",
            ));
        }
    }
    let mut expanded = expand_prefab(new, &instance, registry)?;
    for id in expanded.entity_map.values() {
        if scene.entities.contains_key(id) && !link.entity_map.values().any(|old_id| old_id == id) {
            return Err(error(
                "prefab_id_collision",
                format!("/entities/{id}"),
                "New prefab entity would replace an unrelated scene entity",
            ));
        }
    }
    let mut result = scene.clone();
    for id in link.entity_map.values() {
        result.entities.remove(id);
    }
    let mut preserved_anchor = anchor.clone();
    preserved_anchor.components.insert(
        PREFAB_INSTANCE.into(),
        expanded
            .entities
            .remove(instance_id)
            .unwrap()
            .components
            .remove(PREFAB_INSTANCE)
            .unwrap(),
    );
    result.entities.insert(instance_id.into(), preserved_anchor);
    result.entities.extend(expanded.entities);
    Ok(result)
}
