use super::*;

fn ready_adapter(compact: bool) -> (tempfile::TempDir, McpAdapter) {
    let dir = tempfile::tempdir().unwrap();
    let mut adapter = McpAdapter::new_with_options(dir.path(), dir.path(), compact).unwrap();
    let init = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2025-11-25"}
        }))
        .unwrap();
    assert!(init.get("result").is_some());
    assert!(
        adapter
            .handle(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .is_none()
    );
    (dir, adapter)
}

#[test]
fn unknown_tool_and_method_return_structured_suggestions_and_match_writer() {
    let (_dir, mut adapter) = ready_adapter(true);
    for (typo, expected) in [
        ("engine_insepct", "kiln_inspect"),
        ("kiln_insepct", "kiln_inspect"),
        ("insepct", "kiln_inspect"),
        ("engine_scenrio", "kiln_scenario"),
    ] {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {"name": typo, "arguments": {}}
        });
        let resp = adapter.handle(req.clone()).unwrap();
        assert_eq!(resp["error"]["code"], -32602);
        assert!(
            resp["error"]["message"]
                .as_str()
                .unwrap()
                .contains(expected),
            "expected '{expected}' in message for typo '{typo}': {resp}"
        );
        let suggestions = resp["error"]["data"]["suggestions"].as_array().unwrap();
        assert!(
            suggestions.iter().any(|v| v == expected),
            "expected '{expected}' in suggestions for '{typo}': {suggestions:?}"
        );
        let mut buf = Vec::new();
        assert!(adapter.handle_to_writer(req, &mut buf).unwrap());
        let streamed: Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(streamed, resp);
    }

    let bad_method = json!({"jsonrpc": "2.0", "id": 11, "method": "tools/unknown"});
    let resp = adapter.handle(bad_method.clone()).unwrap();
    assert_eq!(resp["error"]["code"], -32601);
    assert!(
        resp["error"]["data"]["supported_methods"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "tools/call")
    );
    let mut buf = Vec::new();
    assert!(adapter.handle_to_writer(bad_method, &mut buf).unwrap());
    let streamed: Value = serde_json::from_slice(&buf).unwrap();
    assert_eq!(streamed, resp);
}

#[test]
fn argument_errors_include_did_you_mean_and_request_nesting_hints() {
    let (_dir, mut adapter) = ready_adapter(true);
    // Typo in argument key on engine_inspect suggests the closest allowed key.
    let typo_arg = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "tools/call",
            "params": {
                "name": "engine_inspect",
                "arguments": {"path": "scene.scene.json", "entity_id": ["e1"]}
            }
        }))
        .unwrap();
    let err = &typo_arg["result"]["structuredContent"]["error"];
    assert_eq!(err["code"], "invalid_arguments");
    assert_eq!(err["details"]["unknown_fields"], json!(["entity_id"]));
    assert!(
        err["details"]["did_you_mean"]["entity_id"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "entity_ids")
    );

    // Passing operation fields at top level on a request-wrapped tool gives nesting hint + discover pointer.
    let unnested = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "tools/call",
            "params": {
                "name": "engine_scenario",
                "arguments": {"path": "scene.scene.json", "ticks": 1}
            }
        }))
        .unwrap();
    let err = &unnested["result"]["structuredContent"]["error"];
    assert_eq!(err["code"], "invalid_arguments");
    assert_eq!(err["details"]["discover"]["name"], "scenario");
    assert!(err["details"]["hint"].as_str().unwrap().contains("request"));

    // Missing required 'request' field includes discover pointer and hint.
    let missing_req = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 22,
            "method": "tools/call",
            "params": {
                "name": "engine_profile",
                "arguments": {}
            }
        }))
        .unwrap();
    let err = &missing_req["result"]["structuredContent"]["error"];
    assert_eq!(err["code"], "invalid_arguments");
    assert_eq!(err["details"]["missing_fields"], json!(["request"]));
    assert_eq!(err["details"]["discover"]["name"], "profile");
}

#[test]
fn compact_tool_definitions_stay_under_30_kib_budget() {
    let compact = compact_tool_definitions();
    let bytes = serde_json::to_vec(&compact).unwrap().len();
    eprintln!("COMPACT_MCP_BYTES={bytes}");
    assert!(
        bytes < 30_000,
        "expected compact MCP tool list < 30 KiB, got {bytes} B"
    );
}

#[test]
fn shorthand_aliases_and_suffix_typo_suggestions_work() {
    let (_dir, mut adapter) = ready_adapter(true);

    // Ergonomic shorthand aliases execute cleanly without inflating tools/list.
    for alias in [
        "kiln_context",
        "engine_context",
        "kiln_health",
        "engine_health",
        "kiln_find",
        "kiln_budget",
    ] {
        let resp = adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 30,
                "method": "tools/call",
                "params": {"name": alias, "arguments": {}}
            }))
            .unwrap();
        assert!(
            resp.get("error").is_none(),
            "expected shorthand alias '{alias}' to resolve without JSON-RPC error: {resp}"
        );
        assert_eq!(
            resp["result"]["isError"], false,
            "expected shorthand alias '{alias}' to succeed: {resp}"
        );
    }

    // Suffix typos rank the true canonical tool first instead of unrelated short tools.
    for (typo, expected) in [
        ("kiln_contxt", "kiln_project_context"),
        ("kiln_helth", "kiln_project_health"),
    ] {
        let resp = adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 31,
                "method": "tools/call",
                "params": {"name": typo, "arguments": {}}
            }))
            .unwrap();
        assert_eq!(resp["error"]["code"], -32602);
        let suggestions = resp["error"]["data"]["suggestions"].as_array().unwrap();
        assert_eq!(
            suggestions.first().and_then(Value::as_str),
            Some(expected),
            "expected '{expected}' first for typo '{typo}', got {suggestions:?}"
        );
    }
}
