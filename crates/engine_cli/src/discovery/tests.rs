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
