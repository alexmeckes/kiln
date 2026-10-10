use super::{failure, pointer_segment, types::*};
use crate::prefab::PrefabOverride;
use engine_model::{Diagnostic, EntityDef};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn origin(
    source: &PrefabSourceReference,
    entity: &str,
    stage: PrefabValueStage,
) -> PrefabValueOrigin {
    PrefabValueOrigin {
        stage,
        source: source.clone(),
        local_entity: entity.into(),
        nested_path: Vec::new(),
        parameter: None,
        override_index: None,
    }
}

fn leaves(value: &Value, path: &str, result: &mut Vec<String>) {
    match value {
        Value::Object(object) if !object.is_empty() => {
            for (key, value) in object {
                leaves(value, &format!("{path}/{}", pointer_segment(key)), result);
            }
        }
        Value::Array(array) if !array.is_empty() => {
            for (index, value) in array.iter().enumerate() {
                leaves(value, &format!("{path}/{index}"), result);
            }
        }
        _ => result.push(path.into()),
    }
}

pub(super) fn record_value(
    provenance: &mut PrefabProvenance,
    path: &str,
    value: &Value,
    source: &PrefabValueOrigin,
) -> Result<(), Vec<Diagnostic>> {
    let mut paths = Vec::new();
    leaves(value, path, &mut paths);
    // Include replaced/deleted descendants: absence also has an explicit source.
    let prefix = format!("{path}/");
    paths.extend(
        provenance
            .keys()
            .filter(|key| *key == path || key.starts_with(&prefix))
            .cloned(),
    );
    paths.sort();
    paths.dedup();
    for path in paths {
        provenance.entry(path).or_default().push(source.clone());
        if provenance.len() > MAX_PREFAB_PROVENANCE_FIELDS {
            return Err(failure(
                "prefab_provenance_capacity",
                "/entities",
                "Resolved field provenance exceeds 65536 fields",
            ));
        }
    }
    if provenance.values().map(Vec::len).sum::<usize>() > 262_144 {
        return Err(failure(
            "prefab_provenance_capacity",
            "/entities",
            "Resolved provenance exceeds 262144 field writes",
        ));
    }
    Ok(())
}

pub(super) fn record_entity(
    provenance: &mut PrefabProvenance,
    entity_id: &str,
    entity: &EntityDef,
    source: &PrefabValueOrigin,
) -> Result<(), Vec<Diagnostic>> {
    record_value(
        provenance,
        &format!("/entities/{entity_id}"),
        &serde_json::to_value(entity).expect("EntityDef serializes"),
        source,
    )
}

pub(super) fn apply_traced_overrides(
    entities: &mut BTreeMap<String, EntityDef>,
    provenance: &mut PrefabProvenance,
    overrides: &[PrefabOverride],
    source: &PrefabSourceReference,
    stage: PrefabValueStage,
    parameter: Option<&str>,
) -> Result<(), Vec<Diagnostic>> {
    for (index, operation) in overrides.iter().enumerate() {
        let (entity, suffix, value) = match operation {
            PrefabOverride::SetProperty {
                entity,
                component,
                path,
                value,
            } => (
                entity,
                format!("components/{}{path}", pointer_segment(component)),
                value.clone(),
            ),
            PrefabOverride::SetComponent {
                entity,
                component,
                value,
            } => (
                entity,
                format!("components/{}", pointer_segment(component)),
                value.clone(),
            ),
            PrefabOverride::RemoveComponent { entity, component } => (
                entity,
                format!("components/{}", pointer_segment(component)),
                Value::Null,
            ),
            PrefabOverride::SetLabel { entity, label } => {
                (entity, "label".into(), Value::String(label.clone()))
            }
        };
        super::super::apply_overrides(entities, std::slice::from_ref(operation))?;
        let mut origin = origin(source, entity, stage.clone());
        origin.parameter = parameter.map(str::to_owned);
        origin.override_index = parameter.is_none().then_some(index);
        record_value(
            provenance,
            &format!("/entities/{entity}/{suffix}"),
            &value,
            &origin,
        )?;
    }
    Ok(())
}

pub(super) fn remap_provenance(
    provenance: PrefabProvenance,
    mapping: &BTreeMap<String, String>,
    slot: Option<&str>,
) -> Result<PrefabProvenance, Vec<Diagnostic>> {
    provenance
        .into_iter()
        .map(|(path, mut origins)| {
            let (entity, suffix) = path
                .strip_prefix("/entities/")
                .and_then(|tail| tail.split_once('/'))
                .ok_or_else(|| {
                    failure(
                        "invalid_prefab_provenance",
                        &path,
                        "Expected a resolved entity field pointer",
                    )
                })?;
            let mapped = mapping.get(entity).ok_or_else(|| {
                failure(
                    "invalid_prefab_provenance",
                    &path,
                    "Provenance entity is absent from the template",
                )
            })?;
            if let Some(slot) = slot {
                for origin in &mut origins {
                    origin.nested_path.insert(0, slot.into());
                }
            }
            Ok((format!("/entities/{mapped}/{suffix}"), origins))
        })
        .collect()
}
