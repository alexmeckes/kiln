//! Bound serialized projections before copying selected values. Pagination never
//! skips a row: an oversized next row retains its offset for an explicit error.
use super::{
    Address, EntityPointer, MAX_REPORT_BYTES, ProjectObservation, QueryCursor, coverage, error,
    limit_error, limits, ownership::OwnershipCache, resolve_entity_pointer,
};
use crate::{CliError, asset_pipeline::graph::AssetGraph};
use serde::Serialize;
use serde_json::{Value, json};
use std::io::{self, Write};

#[derive(Serialize)]
struct Field<'a> {
    path: &'a str,
    exists: bool,
    value: Option<&'a Value>,
}

struct SizeLimit {
    bytes: usize,
    maximum: usize,
    exceeded: bool,
}

impl Write for SizeLimit {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.maximum.saturating_sub(self.bytes) {
            self.exceeded = true;
            return Err(io::Error::other("query projection size limit"));
        }
        self.bytes += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn size(value: &impl Serialize, maximum: usize) -> Result<Option<usize>, CliError> {
    let mut writer = SizeLimit {
        bytes: 0,
        maximum,
        exceeded: false,
    };
    let result = serde_json::to_writer(&mut writer, value);
    if writer.exceeded {
        return Ok(None);
    }
    result.map_err(crate::serialization_error)?;
    Ok(Some(writer.bytes))
}

fn row<'a>(
    graph: &'a AssetGraph,
    ownership_cache: &mut OwnershipCache<'a>,
    address: &Address<'a>,
    fields: &[String],
) -> Result<(Value, usize), CliError> {
    let mut result = json!({"path":address.path,"document_kind":address.document_kind.as_str(),
        "document_id":address.scene.id,"document_revision":graph.read_set[address.path].revision,
        "entity_id":address.entity_id,"label":address.entity.label,"parent":address.entity.parent,
        "component_types":address.entity.components.keys().collect::<Vec<_>>(),"fields":[],
        "ownership":ownership_cache.describe(graph,address.path,address.scene,address.document_kind,address.entity_id)?});
    if let Some(dependency) = address.dependency {
        result["asset_id"] = json!(dependency.asset_id);
        result["component"] = json!(dependency.component);
        result["field"] = json!(dependency.field);
        result["kind"] = json!(dependency.kind);
    }
    let Some(mut bytes) = size(&result, MAX_REPORT_BYTES)? else {
        return Err(row_limit(address));
    };
    if !fields.is_empty() {
        // Resolve /components/<name>/..., /label, and /parent directly against
        // EntityDef without materializing a full entity Value DOM unless needed.
        let mut materialized: Option<Value> = None;
        let selected = result["fields"].as_array_mut().expect("query field array");
        for path in fields {
            let resolved = resolve_entity_pointer(address.entity, path);
            let value = match &resolved {
                EntityPointer::Borrowed(opt) => *opt,
                EntityPointer::Owned(opt) => opt.as_ref(),
                EntityPointer::Fallback => {
                    let entity = match &mut materialized {
                        Some(v) => v,
                        None => {
                            let v = serde_json::to_value(address.entity)
                                .map_err(crate::serialization_error)?;
                            materialized.insert(v)
                        }
                    };
                    entity.pointer(path)
                }
            };
            let field = Field {
                path,
                exists: value.is_some(),
                value,
            };
            let separator = usize::from(!selected.is_empty());
            let Some(remaining) = MAX_REPORT_BYTES.checked_sub(bytes + separator) else {
                return Err(row_limit(address));
            };
            let Some(field_bytes) = size(&field, remaining)? else {
                return Err(row_limit(address));
            };
            bytes += separator + field_bytes;
            selected.push(serde_json::to_value(field).map_err(crate::serialization_error)?);
        }
    }
    Ok((result, bytes))
}

pub(super) fn envelope(
    observation: &ProjectObservation,
    matched_count: usize,
    include_metadata: bool,
) -> Value {
    let mut value = json!({"format":"engine_project_query","version":1,"read_only":true,"observation":observation,
        "rows":[],"next_cursor":null,"matched_count":matched_count});
    if include_metadata {
        value["coverage"] = coverage();
        value["limits"] = limits();
    }
    value
}

pub(super) struct PageRequest<'a> {
    pub(super) graph: &'a AssetGraph,
    pub(super) observation: &'a ProjectObservation,
    pub(super) query_hash: &'a str,
    pub(super) offset: usize,
    pub(super) matches: &'a [Address<'a>],
    pub(super) fields: &'a [String],
    pub(super) limit: usize,
    pub(super) include_metadata: bool,
}

pub(super) fn page(request: PageRequest<'_>) -> Result<Value, CliError> {
    let PageRequest {
        graph,
        observation,
        query_hash,
        offset,
        matches,
        fields,
        limit,
        include_metadata,
    } = request;
    let mut result = envelope(observation, matches.len(), include_metadata);
    let envelope_bytes = size(&result, MAX_REPORT_BYTES)?.ok_or_else(|| {
        limit_error("Complete query response exceeds 64 KiB; the read set cannot be truncated")
    })?;
    let mut ownership_cache = OwnershipCache::default();
    let mut rows_bytes = 0usize;
    for (accepted, address) in matches.iter().skip(offset).take(limit).enumerate() {
        let (candidate, candidate_bytes) = match row(graph, &mut ownership_cache, address, fields) {
            Ok(pair) => pair,
            Err(error) if error.code == "query_limit" && accepted > 0 => break,
            Err(error) => return Err(error),
        };
        let next_cursor = cursor_value(
            observation,
            query_hash,
            offset + accepted + 1,
            matches.len(),
        );
        let cursor_bytes = size(&next_cursor, MAX_REPORT_BYTES)?.ok_or_else(|| {
            limit_error("Complete query response exceeds 64 KiB; the read set cannot be truncated")
        })?;
        let next_rows_bytes = rows_bytes
            .saturating_add(candidate_bytes)
            .saturating_add(usize::from(accepted > 0));
        // Empty envelope counts `[]` and `null` (4 bytes). Track exact total in O(1)
        // per row instead of re-serializing all previously accepted rows (O(N^2)).
        let total_bytes = envelope_bytes
            .saturating_add(next_rows_bytes)
            .saturating_add(cursor_bytes)
            .saturating_sub(4);
        if total_bytes > MAX_REPORT_BYTES {
            if accepted == 0 {
                return Err(row_limit(address));
            }
            break;
        }
        rows_bytes = next_rows_bytes;
        result["rows"]
            .as_array_mut()
            .expect("query rows array")
            .push(candidate);
    }
    let accepted = result["rows"].as_array().expect("query rows array").len();
    result["next_cursor"] = cursor_value(observation, query_hash, offset + accepted, matches.len());
    bounded(result)
}

fn cursor_value(
    observation: &ProjectObservation,
    query_hash: &str,
    offset: usize,
    matched_count: usize,
) -> Value {
    json!((offset < matched_count).then(|| QueryCursor {
        observation: observation.clone(),
        query_hash: query_hash.into(),
        offset,
    }))
}

pub(super) fn bounded(result: Value) -> Result<Value, CliError> {
    if size(&result, MAX_REPORT_BYTES)?.is_none() {
        return Err(limit_error(
            "Complete query response exceeds 64 KiB; the read set cannot be truncated",
        ));
    }
    Ok(result)
}

fn row_limit(address: &Address<'_>) -> CliError {
    error(
        "query_limit",
        "A complete query row exceeds the 64 KiB response bound; select fewer or smaller fields",
        json!({"maximum":MAX_REPORT_BYTES,"path":address.path,"entity_id":address.entity_id}),
    )
}
