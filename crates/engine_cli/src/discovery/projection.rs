use super::{
    DiscoveryCursor, DiscoveryKind, MAX_DESCRIPTION_BYTES, MAX_REPORT_BYTES,
    catalog::{Catalog, Entry},
    error, limits,
};
use crate::CliError;
use serde::Serialize;
use serde_json::{Value, json};
use std::io::{self, Write};

/// Count borrowed serialization without allocating an oversized response first.
struct SizeLimit {
    bytes: usize,
    exceeded: bool,
}

impl Write for SizeLimit {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_REPORT_BYTES.saturating_sub(self.bytes) {
            self.exceeded = true;
            return Err(io::Error::other("discovery response size limit"));
        }
        self.bytes += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn serialized_size(value: &impl Serialize) -> Result<Option<usize>, CliError> {
    let mut writer = SizeLimit {
        bytes: 0,
        exceeded: false,
    };
    let result = serde_json::to_writer(&mut writer, value);
    if writer.exceeded {
        return Ok(None);
    }
    result.map_err(crate::serialization_error)?;
    Ok(Some(writer.bytes))
}

fn fits(value: &impl Serialize) -> Result<bool, CliError> {
    Ok(serialized_size(value)?.is_some())
}

pub(super) fn envelope(catalog: &Catalog) -> Value {
    json!({
        "format":"engine_discovery","version":1,"read_only":true,
        "validation_catalog":catalog.validation_catalog,
        "runtime_catalog_revision":catalog.runtime_catalog_revision,
        "catalog_revision":catalog.revision,
        "effects":{"build":false,"writes":false,"scene_scan":false,
            "game_startup":false,"simulation":false,
            "registration":"trusted_application_factory"},
        "limits":limits()
    })
}

fn description(entry: &Entry) -> &str {
    &entry.description
}

fn preview(value: &str, maximum: usize) -> &str {
    let mut end = value.len().min(maximum);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

pub(super) fn row(entry: &Entry) -> Value {
    let full_description = description(entry);
    let description = preview(full_description, MAX_DESCRIPTION_BYTES);
    let mut row = json!({
        "kind":entry.kind,"name":entry.name,
        "description":description,
        "description_truncated":description.len() != full_description.len(),
        "descriptor_revision":entry.descriptor_revision
    });
    if let Some(index) = entry.declaration_index {
        row["declaration_index"] = json!(index);
    }
    row
}

fn set_cursor(
    result: &mut Value,
    catalog: &Catalog,
    selection_hash: &str,
    offset: usize,
    matched: usize,
) {
    result["next_cursor"] = cursor_value(catalog, selection_hash, offset, matched);
}

fn cursor_value(catalog: &Catalog, selection_hash: &str, offset: usize, matched: usize) -> Value {
    if offset < matched {
        json!({"catalog_revision":catalog.revision,"selection_hash":selection_hash,"offset":offset})
    } else {
        Value::Null
    }
}

pub(super) fn list(
    catalog: &Catalog,
    kind: Option<DiscoveryKind>,
    search: Option<&str>,
    limit: usize,
    cursor: Option<&DiscoveryCursor>,
    selection_hash: &str,
) -> Result<Value, CliError> {
    if let Some(cursor) = cursor
        && (cursor.catalog_revision != catalog.revision || cursor.selection_hash != selection_hash)
    {
        return Err(error(
            "stale_discovery_cursor",
            "Catalog or selection changed; restart discovery and reconsider the selection",
            json!({"expected_catalog_revision":cursor.catalog_revision,
                "actual_catalog_revision":catalog.revision,
                "expected_selection_hash":cursor.selection_hash,
                "actual_selection_hash":selection_hash}),
        ));
    }
    let search = search.map(str::to_lowercase);
    let matches: Vec<_> = catalog
        .entries
        .values()
        .filter(|entry| kind.is_none_or(|kind| entry.kind == kind))
        .filter(|entry| {
            search.as_deref().is_none_or(|search| {
                entry.name.to_lowercase().contains(search)
                    || description(entry).to_lowercase().contains(search)
            })
        })
        .collect();
    let offset = cursor.map_or(0, |cursor| cursor.offset);
    if offset > matches.len() {
        return Err(error(
            "invalid_discovery",
            "Cursor offset is outside the selected declarations",
            json!({"offset":offset,"matched_count":matches.len()}),
        ));
    }
    let mut result = envelope(catalog);
    result["rows"] = json!([]);
    result["matched_count"] = json!(matches.len());
    result["next_cursor"] = Value::Null;
    let envelope_bytes = serialized_size(&result)?.ok_or_else(response_limit)?;
    let mut rows_bytes = 0;
    for entry in matches.iter().skip(offset).take(limit) {
        // Names are identities, so never truncate them into unusable addresses.
        if entry.name.len() > 256
            || entry.name.is_empty()
            || entry.name.chars().any(char::is_control)
        {
            if !result["rows"]
                .as_array()
                .expect("discovery rows")
                .is_empty()
            {
                break;
            }
            return Err(error(
                "discovery_limit",
                "A declaration name cannot be addressed by bounded discovery; correct its registration",
                json!({"kind":entry.kind,"name_preview":preview(&entry.name,256),
                    "name_truncated":entry.name.len()>256,"maximum_name_bytes":256}),
            ));
        }
        let candidate = row(entry);
        let accepted = result["rows"].as_array().expect("discovery rows").len();
        let candidate_cursor = cursor_value(
            catalog,
            selection_hash,
            offset + accepted + 1,
            matches.len(),
        );
        let candidate_rows_bytes = serialized_size(&candidate)?
            .map(|bytes| rows_bytes + bytes + usize::from(accepted > 0));
        // The empty envelope already counts [] and null. Each accepted row
        // contributes its exact escaped bytes plus a comma after the first row.
        // Replace null's four bytes with the actual candidate cursor: its offset
        // can gain digits, and the final page replaces the object with null.
        let cursor_bytes = serialized_size(&candidate_cursor)?.ok_or_else(response_limit)?;
        let candidate_bytes =
            candidate_rows_bytes.map(|bytes| envelope_bytes + bytes + cursor_bytes - 4);
        if candidate_bytes.is_none_or(|bytes| bytes > MAX_REPORT_BYTES) {
            if accepted == 0 {
                return Err(error(
                    "discovery_limit",
                    "A declaration row exceeds the discovery response limit",
                    json!({"maximum_bytes":MAX_REPORT_BYTES}),
                ));
            }
            break;
        }
        rows_bytes = candidate_rows_bytes.expect("admitted discovery row size");
        result["rows"]
            .as_array_mut()
            .expect("discovery rows")
            .push(candidate);
    }
    let accepted = result["rows"].as_array().expect("discovery rows").len();
    set_cursor(
        &mut result,
        catalog,
        selection_hash,
        offset + accepted,
        matches.len(),
    );
    // Retain a final independent bound check. Counting each row once and the
    // completed response once avoids serializing every growing response prefix.
    if !fits(&result)? {
        return Err(response_limit());
    }
    Ok(result)
}

fn response_limit() -> CliError {
    error(
        "discovery_limit",
        "Discovery response exceeds its compact JSON byte limit",
        json!({"maximum_bytes":MAX_REPORT_BYTES}),
    )
}

pub(super) fn get(
    catalog: &Catalog,
    kind: DiscoveryKind,
    name: &str,
    pointer: &str,
    expected_revision: Option<&str>,
) -> Result<Value, CliError> {
    if let Some(expected) = expected_revision
        && expected != catalog.revision
    {
        return Err(error(
            "stale_discovery_catalog",
            "Catalog changed; rediscover declarations before using the new contract",
            json!({"expected_catalog_revision":expected,"actual_catalog_revision":catalog.revision}),
        ));
    }
    let Some(entry) = catalog.entries.get(&(kind, name.to_owned())) else {
        return Err(error(
            "discovery_not_found",
            "Declaration is not registered; list this kind to discover available names",
            json!({"kind":kind,"name":name}),
        ));
    };
    let Some(value) = entry.descriptor.pointer(pointer) else {
        let (ancestor, value) = nearest_ancestor(&entry.descriptor, pointer);
        return Err(error(
            "discovery_not_found",
            "JSON pointer does not exist in this descriptor; inspect the nearest existing ancestor",
            json!({"kind":kind,"name":name,"pointer":pointer,"ancestor_pointer":ancestor,
                "children":child_pointers(value,ancestor)}),
        ));
    };
    let mut result = envelope(catalog);
    result["kind"] = json!(kind);
    result["name"] = json!(name);
    result["pointer"] = json!(pointer);
    result["descriptor_revision"] = json!(entry.descriptor_revision);
    if let Some(index) = entry.declaration_index {
        result["declaration_index"] = json!(index);
    }
    // Reject before cloning a huge descriptor, then check the complete envelope
    // as well. Exact schemas/values are never silently shortened to fit a budget.
    if !fits(value)? {
        return Err(oversized(entry, pointer, value));
    }
    result["value"] = value.clone();
    if !fits(&result)? {
        return Err(oversized(entry, pointer, value));
    }
    Ok(result)
}

fn oversized(entry: &Entry, pointer: &str, value: &Value) -> CliError {
    error(
        "discovery_limit",
        "Selected descriptor exceeds 64 KiB; request a narrower JSON pointer",
        json!({"kind":entry.kind,"name":entry.name,"pointer":pointer,
            "maximum_bytes":MAX_REPORT_BYTES,"children":child_pointers(value,pointer)}),
    )
}

fn nearest_ancestor<'a, 'b>(descriptor: &'a Value, pointer: &'b str) -> (&'b str, &'a Value) {
    let mut ancestor = pointer;
    loop {
        if let Some(value) = descriptor.pointer(ancestor) {
            return (ancestor, value);
        }
        ancestor = ancestor.rsplit_once('/').map_or("", |(parent, _)| parent);
    }
}

fn child_pointers(value: &Value, pointer: &str) -> Value {
    let count = match value {
        Value::Object(fields) => fields.len(),
        Value::Array(values) => values.len(),
        _ => 0,
    };
    let keys: Vec<String> = match value {
        Value::Object(fields) => fields
            .keys()
            .take(8)
            .filter(|key| key.len() <= 1024)
            .cloned()
            .collect(),
        Value::Array(values) => (0..values.len().min(8))
            .map(|index| index.to_string())
            .collect(),
        _ => Vec::new(),
    };
    let pointers: Vec<_> = keys
        .into_iter()
        .map(|key| format!("{pointer}/{}", key.replace('~', "~0").replace('/', "~1")))
        .filter(|pointer| pointer.len() <= 1024)
        .collect();
    json!({"pointers":pointers,"count":count,"truncated":pointers.len() != count})
}
