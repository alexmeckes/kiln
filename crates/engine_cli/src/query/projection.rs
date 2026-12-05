//! Bound serialized projections before copying selected values. Pagination never
//! skips a row: an oversized next row retains its offset for an explicit error.
use super::{
    Address, MAX_REPORT_BYTES, ProjectObservation, QueryCursor, coverage, error, limit_error,
    limits, ownership,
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

fn row(graph: &AssetGraph, address: &Address<'_>, fields: &[String]) -> Result<Value, CliError> {
    let mut result = json!({"path":address.path,"document_kind":address.document_kind.as_str(),
        "document_id":address.scene.id,"document_revision":graph.read_set[address.path].revision,
        "entity_id":address.entity_id,"label":address.entity.label,"parent":address.entity.parent,
        "component_types":address.entity.components.keys().collect::<Vec<_>>(),"fields":[],
        "ownership":ownership::describe(graph,address.path,address.scene,address.document_kind,address.entity_id)?});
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
        // One entity copy is bounded by the source document limit. Each selected
        // value is counted through borrowed serialization before any extra copy.
        let entity = serde_json::to_value(address.entity).map_err(crate::serialization_error)?;
        let selected = result["fields"].as_array_mut().expect("query field array");
        for path in fields {
            let value = entity.pointer(path);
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
    Ok(result)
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

#[allow(clippy::too_many_arguments)]
pub(super) fn page(
    graph: &AssetGraph,
    observation: &ProjectObservation,
    query_hash: &str,
    offset: usize,
    matches: &[Address<'_>],
    fields: &[String],
    limit: usize,
    include_metadata: bool,
) -> Result<Value, CliError> {
    let mut result = envelope(observation, matches.len(), include_metadata);
    for (accepted, address) in matches.iter().skip(offset).take(limit).enumerate() {
        let candidate = match row(graph, address, fields) {
            Ok(row) => row,
            Err(error) if error.code == "query_limit" && accepted > 0 => break,
            Err(error) => return Err(error),
        };
        result["rows"]
            .as_array_mut()
            .expect("query rows array")
            .push(candidate);
        set_cursor(
            &mut result,
            observation,
            query_hash,
            offset + accepted + 1,
            matches.len(),
        );
        if size(&result, MAX_REPORT_BYTES)?.is_none() {
            result["rows"]
                .as_array_mut()
                .expect("query rows array")
                .pop();
            if accepted == 0 {
                return Err(row_limit(address));
            }
            set_cursor(
                &mut result,
                observation,
                query_hash,
                offset + accepted,
                matches.len(),
            );
            break;
        }
    }
    bounded(result)
}

fn set_cursor(
    result: &mut Value,
    observation: &ProjectObservation,
    query_hash: &str,
    offset: usize,
    matched_count: usize,
) {
    result["next_cursor"] = json!((offset < matched_count).then(|| QueryCursor {
        observation: observation.clone(),
        query_hash: query_hash.into(),
        offset,
    }));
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
