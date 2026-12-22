use super::{
    DiscoveryCursor, DiscoveryGetItem, DiscoveryKind, MAX_DESCRIPTION_BYTES, MAX_REPORT_BYTES,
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

#[cfg(test)]
pub(super) fn envelope(catalog: &Catalog) -> Value {
    envelope_with_metadata(catalog, true)
}

pub(super) fn envelope_with_metadata(catalog: &Catalog, include_metadata: bool) -> Value {
    let mut value = json!({
        "format":"engine_discovery","version":1,"read_only":true,
        "validation_catalog":catalog.validation_catalog,
        "runtime_catalog_revision":catalog.runtime_catalog_revision,
        "catalog_revision":catalog.revision,
        "effects":{"build":false,"writes":false,"scene_scan":false,
            "game_startup":false,"simulation":false,
            "registration":"trusted_application_factory"}
    });
    if include_metadata {
        value["limits"] = limits();
    }
    value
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

#[cfg(test)]
pub(super) fn list(
    catalog: &Catalog,
    kind: Option<DiscoveryKind>,
    search: Option<&str>,
    limit: usize,
    cursor: Option<&DiscoveryCursor>,
    selection_hash: &str,
) -> Result<Value, CliError> {
    list_with_metadata(catalog, kind, search, limit, cursor, selection_hash, true)
}

pub(super) fn list_with_metadata(
    catalog: &Catalog,
    kind: Option<DiscoveryKind>,
    search: Option<&str>,
    limit: usize,
    cursor: Option<&DiscoveryCursor>,
    selection_hash: &str,
    include_metadata: bool,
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
    let matches_search = |haystack: &str| match search.as_deref() {
        None => true,
        Some(needle) if needle.is_ascii() && haystack.is_ascii() => {
            contains_ascii_ci(haystack, needle)
        }
        Some(needle) => haystack.to_lowercase().contains(needle),
    };
    let matches: Vec<_> = catalog
        .entries
        .values()
        .filter(|entry| kind.is_none_or(|kind| entry.kind == kind))
        .filter(|entry| matches_search(&entry.name) || matches_search(description(entry)))
        .collect();
    let offset = cursor.map_or(0, |cursor| cursor.offset);
    if offset > matches.len() {
        return Err(error(
            "invalid_discovery",
            "Cursor offset is outside the selected declarations",
            json!({"offset":offset,"matched_count":matches.len()}),
        ));
    }
    let mut result = envelope_with_metadata(catalog, include_metadata);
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

fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|window| {
        window
            .iter()
            .zip(n)
            .all(|(&a, &b)| a.to_ascii_lowercase() == b)
    })
}

fn response_limit() -> CliError {
    error(
        "discovery_limit",
        "Discovery response exceeds its compact JSON byte limit",
        json!({"maximum_bytes":MAX_REPORT_BYTES}),
    )
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

fn core_token(name: &str) -> &str {
    let without_version = name.split('@').next().unwrap_or(name);
    if let Some((_, tail)) = without_version.rsplit_once('.') {
        return tail;
    }
    without_version
        .strip_prefix("kiln_")
        .or_else(|| without_version.strip_prefix("engine_"))
        .unwrap_or(without_version)
}

/// Deterministic near-match suggestions: prefix, substring, then bounded edit distance.
pub(crate) fn suggest_names<'a>(
    query: &str,
    candidates: impl IntoIterator<Item = &'a str>,
    limit: usize,
) -> Vec<String> {
    if limit == 0 || query.is_empty() {
        return Vec::new();
    }
    let q = query.to_lowercase();
    let q_core = core_token(&q);
    let max_dist = (q.chars().count() / 2).clamp(2, 6);
    let core_max_dist = (q_core.chars().count() / 2).clamp(1, 4);
    let mut scored: Vec<(u8, usize, usize, &'a str)> = Vec::new();
    for candidate in candidates {
        let cl = candidate.to_lowercase();
        let c_core = core_token(&cl);
        if cl.starts_with(&q) || c_core.starts_with(&q) {
            let dist = levenshtein(&q, &cl);
            scored.push((0, dist, candidate.len(), candidate));
        } else if cl.contains(&q)
            || (q_core.len() >= 3 && c_core.contains(q_core))
            || (q.len() >= 3 && q.contains(c_core) && c_core.len() >= 3)
        {
            let dist = levenshtein(q_core, c_core);
            scored.push((1, dist, candidate.len(), candidate));
        } else {
            let full_dist = levenshtein(&q, &cl);
            let core_dist = levenshtein(q_core, c_core);
            let seg_dist = c_core
                .split('_')
                .filter(|seg| seg.len() >= 3)
                .map(|seg| levenshtein(q_core, seg))
                .min();
            let seg_max = (q_core.chars().count() / 3).clamp(1, 2);
            if let Some(d) = seg_dist
                && q_core.len() >= 4
                && d <= seg_max
            {
                scored.push((2, d, candidate.len(), candidate));
            } else if full_dist <= max_dist {
                scored.push((3, full_dist, candidate.len(), candidate));
            } else if core_dist <= core_max_dist {
                scored.push((4, core_dist, candidate.len(), candidate));
            }
        }
    }
    scored.sort_by(|a, b| (a.0, a.1, a.2, a.3).cmp(&(b.0, b.1, b.2, b.3)));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, _, name)| name.to_owned())
        .collect()
}

fn resolve_entry<'a>(
    catalog: &'a Catalog,
    kind: DiscoveryKind,
    name: &str,
    pointer: &str,
) -> Result<(&'a Entry, &'a Value), CliError> {
    let Some(entry) = catalog.entries.get(&(kind, name.to_owned())) else {
        let suggestions = suggest_names(
            name,
            catalog
                .entries
                .iter()
                .filter(|((entry_kind, _), _)| *entry_kind == kind)
                .map(|((_, entry_name), _)| entry_name.as_str()),
            5,
        );
        let found_in_kinds: Vec<DiscoveryKind> = catalog
            .entries
            .keys()
            .filter(|(entry_kind, entry_name)| *entry_kind != kind && entry_name == name)
            .map(|(entry_kind, _)| *entry_kind)
            .collect();
        let mut details = json!({"kind":kind,"name":name,"suggestions":suggestions});
        let message = if !found_in_kinds.is_empty() {
            details["found_in_kinds"] = json!(found_in_kinds);
            "Declaration is not registered under this kind; retry with one of details.found_in_kinds"
        } else {
            "Declaration is not registered; list this kind to discover available names"
        };
        return Err(error("discovery_not_found", message, details));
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
    Ok((entry, value))
}

#[cfg(test)]
pub(super) fn get(
    catalog: &Catalog,
    kind: DiscoveryKind,
    name: &str,
    pointer: &str,
    expected_revision: Option<&str>,
) -> Result<Value, CliError> {
    get_with_metadata(catalog, kind, name, pointer, expected_revision, true)
}

pub(super) fn get_with_metadata(
    catalog: &Catalog,
    kind: DiscoveryKind,
    name: &str,
    pointer: &str,
    expected_revision: Option<&str>,
    include_metadata: bool,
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
    let (entry, value) = resolve_entry(catalog, kind, name, pointer)?;
    let mut result = envelope_with_metadata(catalog, include_metadata);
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

pub(super) fn get_many(
    catalog: &Catalog,
    items: &[DiscoveryGetItem],
    expected_revision: Option<&str>,
    include_metadata: bool,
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
    let mut result = envelope_with_metadata(catalog, include_metadata);
    let mut resolved = Vec::with_capacity(items.len());
    for item in items {
        let (entry, value) = resolve_entry(catalog, item.kind, &item.name, &item.pointer)?;
        if !fits(value)? {
            return Err(oversized(entry, &item.pointer, value));
        }
        let mut row = json!({
            "kind": item.kind,
            "name": item.name,
            "pointer": item.pointer,
            "descriptor_revision": entry.descriptor_revision,
            "value": value.clone()
        });
        if let Some(index) = entry.declaration_index {
            row["declaration_index"] = json!(index);
        }
        resolved.push(row);
    }
    result["items"] = Value::Array(resolved);
    if !fits(&result)? {
        return Err(error(
            "discovery_limit",
            "Batch discovery get_many response exceeds 64 KiB; request fewer items or narrower pointers",
            json!({"maximum_bytes":MAX_REPORT_BYTES,"item_count":items.len()}),
        ));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::{DiscoveryRequest, validation};
    use std::collections::BTreeMap;

    fn sample_catalog() -> Catalog {
        Catalog::from_values(
            "a".repeat(64),
            json!({
                "components": {
                    "engine.transform3d@1": {"description": "3D transform", "fields": {"translation": [0, 0, 0]}},
                    "engine.sprite@1": {"description": "2D sprite"},
                    "engine.shape@1": {"description": "Primitive shape"},
                    "engine.rigid_body@1": {"description": "3D rigid body"}
                },
                "resources": {},
                "actions": {},
                "systems": [{"name": "physics.step", "description": "Step physics"}],
                "startup": []
            }),
            BTreeMap::new(),
            BTreeMap::new(),
        )
        .unwrap()
    }

    #[test]
    fn get_many_fetches_items_checks_revision_and_enforces_report_budget() {
        let catalog = sample_catalog();
        let req = DiscoveryRequest::from_json(
            serde_json::to_vec(&json!({
                "operation": "get_many",
                "catalog_revision": catalog.revision,
                "include_metadata": false,
                "items": [
                    {"kind": "component", "name": "engine.transform3d@1", "pointer": "/fields/translation"},
                    {"kind": "system", "name": "physics.step"}
                ]
            }))
            .unwrap()
            .as_slice(),
        )
        .unwrap();
        let DiscoveryRequest::GetMany {
            items,
            catalog_revision,
            include_metadata,
        } = req
        else {
            panic!("expected GetMany");
        };
        let result = get_many(
            &catalog,
            &items,
            catalog_revision.as_deref(),
            include_metadata.unwrap_or(true),
        )
        .unwrap();
        assert!(result.get("limits").is_none());
        let rows = result["items"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["name"], "engine.transform3d@1");
        assert_eq!(rows[0]["value"], json!([0, 0, 0]));
        assert_eq!(rows[1]["name"], "physics.step");
        assert_eq!(rows[1]["declaration_index"], 0);

        let stale = get_many(&catalog, &items, Some(&"0".repeat(64)), true).unwrap_err();
        assert_eq!(stale.code, "stale_discovery_catalog");

        // Reject empty and >16 batches.
        assert_eq!(
            DiscoveryRequest::from_json(br#"{"operation":"get_many","items":[]}"#)
                .unwrap_err()
                .code,
            "discovery_limit"
        );
        let too_many: Vec<_> = (0..17)
            .map(|_| json!({"kind": "component", "name": "engine.shape@1"}))
            .collect();
        assert_eq!(
            DiscoveryRequest::from_json(
                &serde_json::to_vec(&json!({"operation":"get_many","items":too_many})).unwrap()
            )
            .unwrap_err()
            .code,
            "discovery_limit"
        );

        // Enforce combined 64 KiB budget across multiple individually valid items.
        let large = Catalog::from_values(
            "a".repeat(64),
            json!({
                "components": {
                    "test.a@1": {"blob": "x".repeat(40_000)},
                    "test.b@1": {"blob": "y".repeat(40_000)}
                },
                "resources": {},
                "actions": {},
                "systems": [],
                "startup": []
            }),
            BTreeMap::new(),
            BTreeMap::new(),
        )
        .unwrap();
        let batch_items = vec![
            DiscoveryGetItem {
                kind: DiscoveryKind::Component,
                name: "test.a@1".into(),
                pointer: String::new(),
            },
            DiscoveryGetItem {
                kind: DiscoveryKind::Component,
                name: "test.b@1".into(),
                pointer: String::new(),
            },
        ];
        assert_eq!(
            get_many(&large, &batch_items, None, true).unwrap_err().code,
            "discovery_limit"
        );
    }

    #[test]
    fn include_metadata_false_omits_limits_and_preserves_selection_hash() {
        let catalog = sample_catalog();
        let with_meta =
            DiscoveryRequest::from_json(br#"{"operation":"list","kind":"component"}"#).unwrap();
        let without_meta = DiscoveryRequest::from_json(
            br#"{"operation":"list","kind":"component","include_metadata":false}"#,
        )
        .unwrap();
        assert_eq!(
            validation::selection_hash(&with_meta).unwrap(),
            validation::selection_hash(&without_meta).unwrap()
        );
        let sel = validation::selection_hash(&without_meta).unwrap();
        let page = list_with_metadata(
            &catalog,
            Some(DiscoveryKind::Component),
            None,
            10,
            None,
            &sel,
            false,
        )
        .unwrap();
        assert!(page.get("limits").is_none());
        let default_page = list_with_metadata(
            &catalog,
            Some(DiscoveryKind::Component),
            None,
            10,
            None,
            &sel,
            true,
        )
        .unwrap();
        assert!(default_page.get("limits").is_some());
    }

    #[test]
    fn discovery_not_found_returns_deterministic_near_match_suggestions() {
        let catalog = sample_catalog();
        let err = get_with_metadata(
            &catalog,
            DiscoveryKind::Component,
            "engine.transfom3d@1",
            "",
            None,
            true,
        )
        .unwrap_err();
        assert_eq!(err.code, "discovery_not_found");
        let suggestions = err.details["suggestions"].as_array().unwrap();
        assert!(!suggestions.is_empty());
        assert_eq!(suggestions[0], "engine.transform3d@1");

        // Exact name under a different DiscoveryKind reports found_in_kinds.
        let wrong_kind = get_with_metadata(
            &catalog,
            DiscoveryKind::Component,
            "physics.step",
            "",
            None,
            true,
        )
        .unwrap_err();
        assert_eq!(wrong_kind.code, "discovery_not_found");
        assert_eq!(wrong_kind.details["found_in_kinds"], json!(["system"]));

        // Prefixless MCP tool typos match engine_* names cleanly.
        let tool_matches = suggest_names("insepct", ["engine_inspect", "engine_export"], 3);
        assert_eq!(tool_matches, vec!["engine_inspect"]);
    }
}
