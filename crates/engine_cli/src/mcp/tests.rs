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

#[test]
fn mcp_collab_tools_schema_and_live_two_agent_dispatch() {
    // 1. Verify all 5 collab tools are registered in tool_definitions and compact_tool_definitions.
    let full = tool_definitions();
    let compact = compact_tool_definitions();
    for tool_name in [
        "kiln_collab_status",
        "kiln_collab_claim",
        "kiln_collab_release",
        "kiln_collab_apply",
        "kiln_collab_asset_job",
    ] {
        assert!(
            full.iter().any(|t| t["name"] == tool_name),
            "expected {tool_name} in full tool_definitions"
        );
        assert!(
            compact.iter().any(|t| t["name"] == tool_name),
            "expected {tool_name} in compact_tool_definitions"
        );
    }

    // 2. Start a real collaborative hub with 2 entities and join a peer mirror.
    let host_dir = tempfile::tempdir().unwrap();
    let mirror_dir = tempfile::tempdir().unwrap();
    let scene_id = uuid::Uuid::new_v4().to_string();
    let entity_a = uuid::Uuid::new_v4().to_string();
    let entity_b = uuid::Uuid::new_v4().to_string();
    let placeholder_bytes = b"placeholder-mesh-bytes";
    let placeholder_sha = engine_cli_core::digest(placeholder_bytes);
    std::fs::create_dir_all(host_dir.path().join("assets")).unwrap();
    std::fs::write(
        host_dir.path().join("assets").join(&placeholder_sha),
        placeholder_bytes,
    )
    .unwrap();
    let scene_json = json!({
        "schema_version": 1,
        "id": scene_id,
        "label": "MCP Collab Scene",
        "entities": {
            entity_a.clone(): {
                "label": "Player",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    "engine.sprite@1": {
                        "texture": placeholder_sha,
                        "orientation": "xy"
                    }
                }
            },
            entity_b.clone(): {
                "label": "Goal",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [8.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    }
                }
            }
        }
    });
    std::fs::create_dir_all(host_dir.path().join("scenes")).unwrap();
    let host_scene_path = host_dir.path().join("scenes/main.scene.json");
    std::fs::write(
        &host_scene_path,
        serde_json::to_vec_pretty(&scene_json).unwrap(),
    )
    .unwrap();

    let started = crate::collab::start_host(&crate::collab::CollabHostArgs {
        project: host_dir.path().to_path_buf(),
        bind: "127.0.0.1:0".to_owned(),
        room_code: Some("mcp-room".to_owned()),
        ticket_file: None,
        actor: "alex-agent".to_owned(),
        agent: true,
        allow_lan: false,
        entry_scene: Some("scenes/main.scene.json".to_owned()),
        print_ticket: false,
        relay: None,
        relay_workers: engine_cli_network::collab::DEFAULT_RELAY_BRIDGE_WORKERS,
    })
    .unwrap();

    crate::collab::run_join_until(
        crate::collab::CollabJoinArgs {
            url: Some(started.url.clone()),
            relay: None,
            room_code: None,
            ticket_file: started.ticket_file.clone(),
            project: mirror_dir.path().to_path_buf(),
            actor: "sam-agent".to_owned(),
            display_name: Some("Sam Agent".to_owned()),
            agent: true,
            owner: Some("sam".to_owned()),
            scene: None,
            once: true,
            poll_ms: 5_000,
        },
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
    .unwrap();

    let mut alex_mcp = McpAdapter::new(host_dir.path(), host_dir.path()).unwrap();
    let mut sam_mcp = McpAdapter::new(mirror_dir.path(), mirror_dir.path()).unwrap();
    for adapter in [&mut alex_mcp, &mut sam_mcp] {
        adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {"protocolVersion": "2025-11-25"}
            }))
            .unwrap();
        adapter.handle(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    }

    let call = |adapter: &mut McpAdapter, tool: &str, arguments: Value| -> Value {
        let resp = adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "tools/call",
                "params": {"name": tool, "arguments": arguments}
            }))
            .unwrap();
        assert!(
            resp.get("error").is_none(),
            "JSON-RPC error on {tool}: {resp}"
        );
        assert_eq!(
            resp["result"]["isError"], false,
            "tool {tool} returned error: {resp}"
        );
        resp["result"]["structuredContent"]["result"].clone()
    };

    // Status via bare alias `collab_status` and canonical `kiln_collab_status`.
    let status_out = call(&mut sam_mcp, "collab_status", json!({}));
    assert_eq!(status_out["room_code"], "mcp-room");
    assert_eq!(status_out["presence"].as_array().unwrap().len(), 2);

    // Alex claims entity_a via `kiln_collab_claim`.
    let claim_out = call(
        &mut alex_mcp,
        "kiln_collab_claim",
        json!({
            "scene": "scenes/main.scene.json",
            "entities": [entity_a],
            "intent": "Adjust player spawn",
            "area": "Start",
            "ttl_secs": 120
        }),
    );
    let claim_id = claim_out["claim"]["claim_id"].as_str().unwrap().to_owned();

    // Shared base revision R1.
    let r1 = engine_cli_core::digest(&std::fs::read(&host_scene_path).unwrap());

    // Alex applies edit to entity_a via `collab_apply`.
    let alex_apply = call(
        &mut alex_mcp,
        "collab_apply",
        json!({
            "path": "scenes/main.scene.json",
            "summary": "Move player",
            "request": {
                "protocol_version": "1.0",
                "request_id": uuid::Uuid::new_v4().to_string(),
                "method": "project.apply",
                "params": {
                    "documents": { scene_id.clone(): r1.clone() },
                    "operations": [{
                        "op": "component.set",
                        "document_id": scene_id.clone(),
                        "entity_id": entity_a.clone(),
                        "component": "engine.transform3d@1",
                        "pointer": "/translation/0",
                        "expected": 0.0,
                        "value": 3.0
                    }],
                    "dry_run": false
                }
            }
        }),
    );
    assert_eq!(alex_apply["rebased"], false);

    // Sam applies edit to entity_b still anchored at R1 via `kiln_collab_apply` -> auto-rebased!
    let sam_apply = call(
        &mut sam_mcp,
        "kiln_collab_apply",
        json!({
            "path": "scenes/main.scene.json",
            "summary": "Move goal",
            "request": {
                "protocol_version": "1.0",
                "request_id": uuid::Uuid::new_v4().to_string(),
                "method": "project.apply",
                "params": {
                    "documents": { scene_id.clone(): r1 },
                    "operations": [{
                        "op": "component.set",
                        "document_id": scene_id,
                        "entity_id": entity_b,
                        "component": "engine.transform3d@1",
                        "pointer": "/translation/0",
                        "expected": 8.0,
                        "value": 16.0
                    }],
                    "dry_run": false
                }
            }
        }),
    );
    assert_eq!(sam_apply["rebased"], true);
    assert_eq!(sam_apply["rebased_over_commits"], 1);

    // Sam writes generated asset inside mirror and uploads + auto-swaps via `collab_asset_job`.
    let gen_bytes = b"mcp-generated-player-sprite";
    let gen_sha = engine_cli_core::digest(gen_bytes);
    std::fs::create_dir_all(mirror_dir.path().join("generated")).unwrap();
    std::fs::write(mirror_dir.path().join("generated/player.png"), gen_bytes).unwrap();

    let job_out = call(
        &mut sam_mcp,
        "collab_asset_job",
        json!({
            "job_id": "mcp-job-1",
            "scene": "scenes/main.scene.json",
            "entity": entity_a,
            "component": "engine.sprite@1",
            "pointer": "/texture",
            "kind": "texture",
            "label": "Player HD",
            "status": "ready",
            "placeholder": "Low-res placeholder",
            "asset_file": "generated/player.png",
            "auto_swap": true
        }),
    );
    assert_eq!(job_out["asset_sha256"], gen_sha);
    assert_eq!(job_out["hub_status"], "applied");
    assert_eq!(
        job_out["swap"]["claim_warnings"][0]["holder_actor_id"],
        "alex-agent"
    );

    // Alex releases claim via `collab_release`.
    let release_out = call(
        &mut alex_mcp,
        "collab_release",
        json!({"claim_id": claim_id}),
    );
    assert_eq!(release_out["released_claim_ids"], json!([claim_id]));

    started.server.shutdown();
}

#[test]
fn mcp_texture_compress_and_inspect_tools_work_end_to_end() {
    let (dir, mut adapter) = ready_adapter(true);
    let mut rgba = Vec::with_capacity(32 * 32 * 4);
    for y in 0..32u32 {
        for x in 0..32u32 {
            rgba.extend_from_slice(&[(x * 8) as u8, (y * 8) as u8, 128, 200]);
        }
    }
    let png = crate::image_diff::encode_png_rgba(32, 32, &rgba).unwrap();
    std::fs::create_dir_all(dir.path().join("textures")).unwrap();
    std::fs::write(dir.path().join("textures/leaf.png"), &png).unwrap();

    let inspect_png = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 90,
            "method": "tools/call",
            "params": {
                "name": "kiln_texture_inspect",
                "arguments": {"file": "textures/leaf.png"}
            }
        }))
        .unwrap();
    assert_eq!(inspect_png["result"]["isError"], false);
    let png_info = &inspect_png["result"]["structuredContent"]["result"];
    assert_eq!(png_info["container"], "png");
    assert_eq!(png_info["has_alpha"], true);
    assert_eq!(png_info["recommended_format"], "bc7_rgba_srgb");

    let compressed = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 91,
            "method": "tools/call",
            "params": {
                "name": "kiln_texture_compress",
                "arguments": {
                    "input": "textures/leaf.png",
                    "output": "textures/leaf.ktx2",
                    "format": "auto"
                }
            }
        }))
        .unwrap();
    assert_eq!(compressed["result"]["isError"], false);
    let comp_res = &compressed["result"]["structuredContent"]["result"];
    assert_eq!(comp_res["format"], "bc7_rgba_srgb");
    assert_eq!(comp_res["written"], true);
    assert!(dir.path().join("textures/leaf.ktx2").is_file());

    let inspect_ktx = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 92,
            "method": "tools/call",
            "params": {
                "name": "kiln_texture_inspect",
                "arguments": {"file": "textures/leaf.ktx2"}
            }
        }))
        .unwrap();
    assert_eq!(inspect_ktx["result"]["isError"], false);
    let ktx_info = &inspect_ktx["result"]["structuredContent"]["result"];
    assert_eq!(ktx_info["container"], "ktx2");
    assert_eq!(ktx_info["compressed"], true);
    assert_eq!(ktx_info["format"], "bc7_rgba_srgb");
}
