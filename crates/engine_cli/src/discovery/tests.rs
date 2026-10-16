use super::{
    DiscoveryCursor, DiscoveryKind, DiscoveryRequest, MAX_REPORT_BYTES, MAX_REQUEST_BYTES,
    catalog::Catalog, projection,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn catalog(components: Value) -> Catalog {
    Catalog::from_values(
        "a".repeat(64),
        json!({"components":components,"resources":{},"actions":{},"systems":[],"startup":[]}),
        BTreeMap::new(),
        BTreeMap::new(),
    )
    .unwrap()
}

#[test]
fn byte_limited_pages_keep_whole_rows_and_resume_without_skips() {
    // Escaping makes the serialized size larger than the description byte limit.
    let components: serde_json::Map<String, Value> = (0..120)
        .map(|index| {
            (
                format!("test.{index:03}@1"),
                json!({"description":"\u{1}".repeat(512)}),
            )
        })
        .collect();
    let catalog = catalog(Value::Object(components));
    let selection_hash = "b".repeat(64);
    let mut cursor = None;
    let mut names = Vec::new();
    loop {
        let page =
            projection::list(&catalog, None, None, 100, cursor.as_ref(), &selection_hash).unwrap();
        assert!(serde_json::to_vec(&page).unwrap().len() <= MAX_REPORT_BYTES);
        let rows = page["rows"].as_array().unwrap();
        assert!(!rows.is_empty());
        assert!(rows.len() < 100);
        names.extend(
            rows.iter()
                .map(|row| row["name"].as_str().unwrap().to_owned()),
        );
        cursor =
            serde_json::from_value::<Option<DiscoveryCursor>>(page["next_cursor"].clone()).unwrap();
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(
        names,
        (0..120)
            .map(|index| format!("test.{index:03}@1"))
            .collect::<Vec<_>>()
    );
}

#[test]
fn oversized_descriptor_has_bounded_pointer_guidance_and_exact_narrow_reads() {
    let catalog = catalog(json!({"test.large@1":{
        "description":"é".repeat(400),
        "huge":"x".repeat(MAX_REPORT_BYTES * 2),
        "a/b~c":{"small":17}
    }}));
    let error =
        projection::get(&catalog, DiscoveryKind::Component, "test.large@1", "", None).unwrap_err();
    assert_eq!(error.code, "discovery_limit");
    assert!(
        error.details["children"]["pointers"]
            .as_array()
            .unwrap()
            .contains(&json!("/a~1b~0c"))
    );
    assert!(serde_json::to_vec(&error).unwrap().len() <= MAX_REPORT_BYTES);
    let result = projection::get(
        &catalog,
        DiscoveryKind::Component,
        "test.large@1",
        "/a~1b~0c/small",
        Some(&catalog.revision),
    )
    .unwrap();
    assert_eq!(result["value"], 17);
    let page = projection::list(&catalog, None, None, 25, None, &"b".repeat(64)).unwrap();
    assert_eq!(page["rows"][0]["description"].as_str().unwrap().len(), 512);
    assert_eq!(page["rows"][0]["description_truncated"], true);
}

#[test]
fn hostile_descriptor_keys_cannot_expand_error_evidence_beyond_the_report_limit() {
    let fields: serde_json::Map<String, Value> = (0..20)
        .map(|index| {
            (
                format!("{}{}", "\u{1}".repeat(1000), index),
                json!("x".repeat(4000)),
            )
        })
        .collect();
    let catalog = catalog(json!({"test.keys@1":Value::Object(fields)}));
    let error =
        projection::get(&catalog, DiscoveryKind::Component, "test.keys@1", "", None).unwrap_err();
    assert_eq!(error.code, "discovery_limit");
    assert!(serde_json::to_vec(&error).unwrap().len() <= MAX_REPORT_BYTES);
    assert_eq!(error.details["children"]["truncated"], true);
}

#[test]
fn request_parser_bounds_raw_input_and_rejects_ambiguous_fields() {
    assert_eq!(
        DiscoveryRequest::from_json(&vec![b' '; MAX_REQUEST_BYTES + 1])
            .unwrap_err()
            .code,
        "discovery_limit"
    );
    assert_eq!(
        DiscoveryRequest::from_json(br#"{"operation":"list","limit":1,"limit":2}"#)
            .unwrap_err()
            .code,
        "invalid_discovery"
    );
    let mut request = json!({"operation":"list"});
    request
        .as_object_mut()
        .unwrap()
        .insert("x".repeat(MAX_REQUEST_BYTES - 128), Value::Null);
    let error = DiscoveryRequest::from_json(&serde_json::to_vec(&request).unwrap()).unwrap_err();
    assert_eq!(error.code, "invalid_discovery");
    assert!(error.message.chars().count() <= 1024);
    assert_eq!(error.details["diagnostic_truncated"], true);
}

#[test]
fn unaddressable_registered_names_fail_explicitly_without_unbounded_evidence() {
    let catalog = catalog(json!({"x".repeat(MAX_REPORT_BYTES):{}}));
    let error = projection::list(&catalog, None, None, 25, None, &"b".repeat(64)).unwrap_err();
    assert_eq!(error.code, "discovery_limit");
    assert!(serde_json::to_vec(&error).unwrap().len() <= MAX_REPORT_BYTES);
    assert_eq!(error.details["name_truncated"], true);
}

/// The original admission algorithm serializes the complete proposed response
/// after every row. Keep it as an independent oracle for incremental byte counts.
fn fully_serialized_page(catalog: &Catalog, offset: usize, limit: usize) -> Value {
    let matched = catalog.entries.len();
    let cursor = |offset| {
        if offset < matched {
            json!({"catalog_revision":catalog.revision,"selection_hash":"b".repeat(64),"offset":offset})
        } else {
            Value::Null
        }
    };
    let mut result = projection::envelope(catalog);
    result["rows"] = json!([]);
    result["matched_count"] = json!(matched);
    result["next_cursor"] = Value::Null;
    for entry in catalog.entries.values().skip(offset).take(limit) {
        result["rows"]
            .as_array_mut()
            .unwrap()
            .push(projection::row(entry));
        let accepted = result["rows"].as_array().unwrap().len();
        result["next_cursor"] = cursor(offset + accepted);
        if serde_json::to_vec(&result).unwrap().len() > MAX_REPORT_BYTES {
            result["rows"].as_array_mut().unwrap().pop();
            assert!(accepted > 1, "the fixture's individual rows must fit");
            break;
        }
    }
    result["next_cursor"] = cursor(offset + result["rows"].as_array().unwrap().len());
    result
}

#[test]
fn incremental_sizes_match_full_serialization_at_byte_and_cursor_boundaries() {
    let components: serde_json::Map<String, Value> = (0..120)
        .map(|index| {
            let description = match index % 4 {
                0 => "\u{1}".repeat(512),
                1 => "é".repeat(257),
                2 => "🙂\"\\\n".repeat(90),
                _ => "a".repeat(512),
            };
            (
                format!("test.{index:03}@1"),
                json!({"description":description}),
            )
        })
        .collect();
    let systems: Vec<_> = (0..12)
        .map(|index| json!({"name":format!("system.{:03}",11-index),"description":"é\n".repeat(180)}))
        .collect();
    let catalog = Catalog::from_values(
        "a".repeat(64),
        json!({"components":components,"resources":{},"actions":{},"systems":systems,"startup":[]}),
        BTreeMap::new(),
        BTreeMap::new(),
    )
    .unwrap();
    for (offset, limit) in [
        (0, 1),
        (0, 25),
        (0, 100),
        (8, 2),
        (9, 2),
        (98, 2),
        (99, 2),
        (119, 3),
        (120, 12),
        (130, 2),
        (132, 100),
    ] {
        let cursor = DiscoveryCursor {
            catalog_revision: catalog.revision.clone(),
            selection_hash: "b".repeat(64),
            offset,
        };
        let result = projection::list(
            &catalog,
            None,
            None,
            limit,
            Some(&cursor),
            &cursor.selection_hash,
        )
        .unwrap();
        let expected = fully_serialized_page(&catalog, offset, limit);
        assert_eq!(result, expected, "offset={offset}, limit={limit}");
        assert!(serde_json::to_vec(&result).unwrap().len() <= MAX_REPORT_BYTES);
        if offset == 0 && limit == 100 {
            assert!(serde_json::to_vec(&result).unwrap().len() > MAX_REPORT_BYTES - 4096);
            assert!(result["rows"].as_array().unwrap().len() < 100);
        }
        if offset == 120 {
            assert_eq!(result["rows"][0]["declaration_index"], 11);
            assert_eq!(result["rows"][11]["declaration_index"], 0);
            assert_eq!(result["next_cursor"], Value::Null);
        }
    }
}

fn ascii_description_catalog(lengths: &[usize]) -> Catalog {
    let components: serde_json::Map<String, Value> = lengths
        .iter()
        .enumerate()
        .map(|(index, length)| {
            (
                format!("test.{index:03}@1"),
                json!({"description":"a".repeat(*length)}),
            )
        })
        .collect();
    catalog(Value::Object(components))
}

fn complete_page(catalog: &Catalog) -> Value {
    let mut result = projection::envelope(catalog);
    result["rows"] = json!(
        catalog
            .entries
            .values()
            .map(projection::row)
            .collect::<Vec<_>>()
    );
    result["matched_count"] = json!(catalog.entries.len());
    result["next_cursor"] = Value::Null;
    result
}

#[test]
fn final_null_cursor_admits_exact_byte_limit_and_rejects_one_extra_byte() {
    const ROWS: usize = 100;
    const FINAL_DESCRIPTION_BYTES: usize = 128;
    let empty = ascii_description_catalog(&[0; ROWS]);
    let base_bytes = serde_json::to_vec(&complete_page(&empty)).unwrap().len();
    let mut remaining = MAX_REPORT_BYTES - base_bytes - FINAL_DESCRIPTION_BYTES;
    let mut lengths = vec![0; ROWS];
    for length in &mut lengths[..ROWS - 1] {
        *length = remaining.min(super::MAX_DESCRIPTION_BYTES);
        remaining -= *length;
    }
    assert_eq!(
        remaining, 0,
        "the fixture must fit within description bounds"
    );
    lengths[ROWS - 1] = FINAL_DESCRIPTION_BYTES;

    // Description bytes are ASCII; changing their contents changes only fixed-
    // width hashes elsewhere. The final row exceeds the cursor object's size,
    // ensuring the preceding prefix fits before the final cursor becomes null.
    let exact = ascii_description_catalog(&lengths);
    let result = projection::list(&exact, None, None, ROWS, None, &"b".repeat(64)).unwrap();
    assert_eq!(result, fully_serialized_page(&exact, 0, ROWS));
    assert_eq!(result["rows"].as_array().unwrap().len(), ROWS);
    assert_eq!(result["next_cursor"], Value::Null);
    assert_eq!(serde_json::to_vec(&result).unwrap().len(), MAX_REPORT_BYTES);
    let mut with_cursor = result;
    with_cursor["next_cursor"] = json!({"catalog_revision":exact.revision,
        "selection_hash":"b".repeat(64),"offset":ROWS});
    assert!(serde_json::to_vec(&with_cursor).unwrap().len() > MAX_REPORT_BYTES);

    lengths[ROWS - 1] += 1;
    let oversized = ascii_description_catalog(&lengths);
    assert_eq!(
        serde_json::to_vec(&complete_page(&oversized))
            .unwrap()
            .len(),
        MAX_REPORT_BYTES + 1
    );
    let result = projection::list(&oversized, None, None, ROWS, None, &"b".repeat(64)).unwrap();
    assert_eq!(result, fully_serialized_page(&oversized, 0, ROWS));
    assert_eq!(result["rows"].as_array().unwrap().len(), ROWS - 1);
    assert_eq!(result["next_cursor"]["offset"], ROWS - 1);
    assert!(serde_json::to_vec(&result).unwrap().len() <= MAX_REPORT_BYTES);
}
