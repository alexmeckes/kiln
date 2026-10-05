//! Bounded projections. Large state is an explicit evidence artifact, never a default reply.
use super::{error, types::*};
use crate::CliError;
use serde_json::{Value, json};

pub fn validate_paths(paths: &[String]) -> Result<(), CliError> {
    if paths.len() > 32
        || paths.iter().any(|p| {
            p.len() > 1024 || !p.starts_with('/') || {
                let mut chars = p.chars();
                let mut invalid = false;
                while let Some(c) = chars.next() {
                    if c == '~' && !matches!(chars.next(), Some('0' | '1')) {
                        invalid = true;
                    }
                }
                invalid
            }
        })
    {
        return Err(error(
            "invalid_projection",
            "Select at most 32 valid JSON pointers of at most 1024 bytes",
        ));
    }
    Ok(())
}
pub fn select_paths(snapshot: &Value, paths: &[String]) -> Vec<Value> {
    paths.iter().map(|path| json!({"path":path,"exists":snapshot.pointer(path).is_some(),"value":snapshot.pointer(path)})).collect()
}
pub fn bounded(value: Value) -> Result<Value, CliError> {
    let bytes = serde_json::to_vec(&value)
        .map_err(crate::serialization_error)?
        .len();
    if bytes > MAX_REPLY_BYTES {
        return Err(CliError::new(
            "projection_too_large",
            "Reply exceeds 64 KiB; select fewer fields or records, or request a bundle artifact",
            json!({"bytes":bytes,"maximum":MAX_REPLY_BYTES}),
        ));
    }
    Ok(value)
}
pub fn query(
    session: &Session,
    generation: u64,
    tick: u64,
    after: &Option<String>,
    limit: usize,
    components: &[String],
    paths: &[String],
) -> Result<Value, CliError> {
    if generation != session.generation || tick != session.checkpoint.tick {
        return Err(CliError::new(
            "stale_observation",
            "Query is pinned to a different generation or tick",
            session.identity(),
        ));
    }
    if !(1..=100).contains(&limit)
        || components.len() > 16
        || components.iter().any(|c| c.len() > 128)
    {
        return Err(error(
            "invalid_projection",
            "Query permits 1–100 entities and at most 16 component types",
        ));
    }
    validate_paths(paths)?;
    if let Some(after) = after {
        super::valid_uuid(after)?;
    }
    let entities = session.snapshot["scene"]["entities"]
        .as_object()
        .ok_or_else(|| error("debug_corrupt", "Snapshot has no entity map"))?;
    let mut selected = Vec::new();
    let mut more = false;
    for (id, entity) in entities {
        if after.as_ref().is_some_and(|a| id <= a) {
            continue;
        }
        if selected.len() == limit {
            more = true;
            break;
        }
        let mut row = json!({
            "id": id,
            "label": entity["label"],
            "parent": entity["parent"],
            "component_types": entity["components"].as_object().map(|m|m.keys().collect::<Vec<_>>())
        });
        if !components.is_empty() {
            row["components"] = Value::Object(
                components
                    .iter()
                    .filter_map(|c| entity["components"].get(c).map(|v| (c.clone(), v.clone())))
                    .collect(),
            );
        }
        selected.push(row);
    }
    let next = if more {
        selected.last().map(|v| v["id"].clone())
    } else {
        None
    };
    bounded(json!({
        "identity": session.identity(),
        "entities": selected,
        "fields": select_paths(&session.snapshot,paths),
        "next_after": next,
        "total_entities": entities.len(),
        "truncated": false
    }))
}
