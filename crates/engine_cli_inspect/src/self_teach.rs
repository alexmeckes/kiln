//! Self-teaching validation, copy-paste working examples, and Core MCP surface catalog.
//!
//! Keeps error recovery single-roundtrip for both AI coding agents and human developers:
//! - `validate_tool_arguments` validates unknown fields, ALL missing required fields, and ALL
//!   schema type/enum/range violations in a single pass instead of failing one field per retry.
//! - Every MCP/CLI validation error attaches a minimal, copy-paste-ready `working_example`
//!   (and `cli_example` where applicable).
//! - `CORE_MCP_TOOLS` defines the tight 19-tool default MCP surface (`<12 KiB`) while keeping
//!   every `kiln_*` and legacy `engine_*` tool 100% directly callable.

use crate::CliError;
use clap::error::{ContextKind, ContextValue};
use serde_json::{Map, Value, json};

/// Default Core MCP surface returned by `tools/list` unless `--all-tools` is passed.
///
/// Covers the complete `discover -> inspect -> see -> edit -> verify -> playtest -> why -> ship`
/// loop in under 12 KiB of context, while `kiln_discover` exposes all 70+ tools/operations on
/// demand and every `kiln_*` / `engine_*` tool remains directly callable via `tools/call`.
pub const CORE_MCP_TOOLS: &[&str] = &[
    "kiln_discover",
    "kiln_project_context",
    "kiln_project_health",
    "kiln_component_schema",
    "kiln_find_entities",
    "kiln_scene_tree",
    "kiln_inspect",
    "kiln_see",
    "kiln_set",
    "kiln_apply",
    "kiln_scene_diff",
    "kiln_image_diff",
    "kiln_script_check",
    "kiln_feedback",
    "kiln_playtest",
    "kiln_branch",
    "kiln_why",
    "kiln_scenario",
    "kiln_export",
];

/// Core CLI commands listed first in `kiln --help`, in workflow order.
pub const CORE_CLI_COMMANDS: &[&str] = &[
    "new",
    "context",
    "health",
    "discover",
    "schema",
    "find",
    "scene-tree",
    "inspect",
    "see",
    "set",
    "apply",
    "scene-diff",
    "image-diff",
    "script-check",
    "feedback",
    "playtest",
    "branch",
    "why",
    "play",
    "dev",
    "export",
    "mcp",
];

pub const CORE_HELP_FOOTER: &str = "\
Core workflow commands (listed first):
  new [--scripted] | context | health | discover | schema | find | scene-tree | inspect | see
  set | apply | scene-diff | image-diff | script-check | feedback | playtest | branch | why | play | dev | export | mcp

Trace the last change to a value, including its input and writer:
  kiln why --project examples/scripted-arcade --scenario tests/hazard_loss.scenario.json --pointer /resources/engine.script_state@1/globals/hp --compact

For MCP, `kiln mcp` exposes the 19-tool Core surface (<12 KiB) by default; pass `--all-tools` for all 70+ tools.";

/// Apply Core-first `display_order` dynamically without expanding Clap's derived subcommand stack frame.
pub fn apply_core_command_order(cmd: clap::Command) -> clap::Command {
    cmd.mut_subcommands(|sub| {
        if let Some(pos) = CORE_CLI_COMMANDS
            .iter()
            .position(|name| *name == sub.get_name())
        {
            sub.display_order(pos + 1)
        } else {
            sub.display_order(100)
        }
    })
}

pub fn is_core_mcp_tool(canonical_name: &str) -> bool {
    CORE_MCP_TOOLS.contains(&canonical_name)
}

/// Minimal, copy-paste-ready JSON request/argument example for a CLI/MCP operation name.
pub fn working_example_for_operation(operation: &str, for_mcp_tool: Option<&str>) -> Value {
    let canonical = for_mcp_tool
        .map(|name| {
            name.strip_prefix("engine_")
                .map(|suffix| format!("kiln_{suffix}"))
                .unwrap_or_else(|| name.to_owned())
        })
        .unwrap_or_else(|| format!("kiln_{}", operation.replace('-', "_")));
    let full = working_example_for_tool(&canonical, &json!({}));
    if for_mcp_tool.is_some() {
        full
    } else if operation == "feedback"
        && let Some(scenario) = full.get("request").and_then(|req| req.get("scenario"))
    {
        scenario.clone()
    } else if let Some(inner) = full.get("request") {
        inner.clone()
    } else {
        full
    }
}

/// Minimal, copy-paste-ready JSON argument example for an MCP tool.
pub fn working_example_for_tool(canonical_name: &str, input_schema: &Value) -> Value {
    let suffix = canonical_name
        .strip_prefix("kiln_")
        .or_else(|| canonical_name.strip_prefix("engine_"))
        .unwrap_or(canonical_name);

    match suffix {
        "discover" => {
            json!({"request": {"operation": "list", "kind": "component", "search": "transform", "limit": 10}})
        }
        "project_context" => json!({"max_entities": 64}),
        "project_health" => json!({"dry_run_ticks": 10}),
        "component_schema" => json!({"component": "engine.transform3d@1"}),
        "find_entities" => json!({"label": "Player", "limit": 20}),
        "scene_tree" => json!({"max_depth": 8, "max_nodes": 128}),
        "inspect" => {
            json!({"path": "scenes/main.scene.json", "source_only": true, "summary": true})
        }
        "see" => json!({
            "scene": "scenes/main.scene.json",
            "tick": 30,
            "software": true
        }),
        "branch" => json!({"request":{
            "scenario":"tests/smoke.scenario.json", "at":17,
            "candidates":[{"id":"right","actions":{"move_right":1}},{"id":"left","actions":{"move_left":1}}],
            "observe":["/resources/engine.script_state@1/globals/status"]
        }}),
        "playtest" => json!({
            "runs": 20,
            "max_ticks": 300,
            "policy": "compare"
        }),
        "why" => json!({
            "scenario": "tests/playthrough.scenario.json",
            "pointer": "/resources/engine.script_state@1/globals/score",
            "depth": 2
        }),
        "set" => json!({
            "scene": "scenes/main.scene.json",
            "entity": "Signal Beacon",
            "component": "engine.transform3d@1",
            "pointer": "/translation/1",
            "value": 2.0,
            "dry_run": true
        }),
        "apply" => json!({
            "path": "scenes/main.scene.json",
            "request": {
                "protocol_version": "1.0",
                "request_id": "edit-001",
                "method": "project.apply",
                "params": {
                    "documents": {"<document_id>": "<document_revision>"},
                    "validation_catalog": "<validation_catalog>",
                    "dry_run": true,
                    "operations": [{
                        "op": "component.set",
                        "document_id": "<document_id>",
                        "entity_id": "<entity_uuid>",
                        "component": "engine.transform3d@1",
                        "pointer": "/translation/1",
                        "expected": 0.0,
                        "value": 2.0
                    }]
                }
            }
        }),
        "undo" => json!({
            "path": "scenes/main.scene.json",
            "transaction_id": "00000000-0000-4000-8000-000000000001",
            "request_id": "undo-001"
        }),
        "scene_create" => json!({"path": "scenes/level2.scene.json", "template": "empty"}),
        "scene_diff" => {
            json!({"from": "scenes/main.scene.json", "to": "scenes/candidate.scene.json", "max_changes": 64})
        }
        "image_diff" => {
            json!({"from": "captures/before.png", "to": "captures/after.png", "channel_tolerance": 0})
        }
        "script_check" => json!({"scene": "scenes/main.scene.json", "dry_run_ticks": 10}),
        "feedback" => json!({
            "request": {
                "scenario": {
                    "path": "scenes/main.scene.json",
                    "ticks": 60,
                    "seed": 17,
                    "assertions": [{"path": "/tick", "op": "eq", "value": 60}]
                }
            }
        }),
        "feedback_batch" => json!({
            "request": {
                "compact_passing": true,
                "cases": [{
                    "name": "smoke",
                    "scenario": {
                        "path": "scenes/main.scene.json",
                        "ticks": 60,
                        "seed": 17,
                        "assertions": [{"path": "/tick", "op": "eq", "value": 60}]
                    }
                }]
            }
        }),
        "loop" => json!({"request":{"operation":"suggest"}}),
        "scenario" => json!({
            "request": {
                "path": "scenes/main.scene.json",
                "ticks": 60,
                "seed": 17,
                "assertions": [{"path": "/tick", "op": "eq", "value": 60}]
            }
        }),
        "simulate" => json!({
            "path": "scenes/main.scene.json",
            "ticks": 60,
            "seed": 1,
            "paths": ["/tick"],
            "no_checkpoint": true
        }),
        "export" => json!({"path": "scenes/main.scene.json", "output": "dist"}),
        "project" => json!({"summary": true}),
        "build" => json!({"profile": "dev", "native_only": true}),
        "build_status" | "test_suite" | "schema" | "assets" | "perf_audit" => json!({}),
        "test" => json!({"compact": true}),
        "perf_fix" => json!({"dry_run": true}),
        "asset_audit" => json!({"top_largest": 10}),
        "scene_budget" | "validate_scenes" => json!({"scene_path": "scenes/main.scene.json"}),
        "asset_import" => json!({"path": "sources/hero.png"}),
        "doctor" => json!({"request": {"compact": true}}),
        "query" => json!({"request": {"operation": "entities", "limit": 25}}),
        "transact" => json!({"request": {"operation": "status", "request_id": "tx-001"}}),
        "change" => json!({"request": {"operation": "suite"}}),
        "world" => json!({"request": {"path": "scenes/hub.scene.json", "op": "inspect"}}),
        "profile" => json!({
            "request": {
                "scenario": {
                    "path": "scenes/main.scene.json",
                    "ticks": 60,
                    "seed": 1,
                    "assertions": [{"path": "/tick", "op": "eq", "value": 60}]
                }
            }
        }),
        "debug" => json!({"request": {"operation": "list"}}),
        "ui_layout" => json!({
            "request": {
                "path": "scenes/main.scene.json",
                "viewport": {"width": 1280, "height": 720}
            }
        }),
        "replay_release" => json!({"gzip_snapshots": true}),
        _ => synthesize_example_from_schema(input_schema),
    }
}

/// Minimal, copy-paste-ready CLI command example for a Kiln subcommand.
pub fn cli_example_for_command(command: &str) -> Option<&'static str> {
    Some(match command {
        "new" => "kiln new ../my-game --scripted  # or: --template 3d-action",
        "context" => "kiln context --project examples/sky-citadel --compact",
        "health" => "kiln health --project examples/sky-citadel --compact",
        "schema" => "kiln schema --component engine.transform3d@1 --compact",
        "find" => "kiln find --project examples/sky-citadel --component engine.script@1 --compact",
        "scene-tree" => "kiln scene-tree --project examples/sky-citadel --compact",
        "inspect" => "kiln --compact inspect examples/physics.scene.json --summary",
        "see" => "kiln see --project examples/scripted-arcade --tick 30 --software --compact",
        "branch" => {
            "kiln branch --project . --scenario tests/smoke.scenario.json --at 17 --try move_right --try move_left --compact"
        }
        "playtest" => {
            "kiln playtest --project examples/scripted-arcade --runs 20 --max-ticks 300 --policy compare --compact"
        }
        "why" => {
            "kiln why --project examples/scripted-arcade --scenario tests/playthrough.scenario.json --pointer /resources/engine.script_state@1/globals/score --compact"
        }
        "set" => {
            "kiln set --project . --scene scenes/main.scene.json --entity \"Signal Beacon\" --component engine.transform3d@1 --pointer /translation/1 --value 2.0 --dry-run --compact"
        }
        "apply" => {
            "kiln apply scenes/main.scene.json --project . --request edit.json --dry-run --compact-json"
        }
        "undo" => {
            "kiln undo scenes/main.scene.json --project . --transaction <TX_UUID> --request-id undo-001"
        }
        "scene-diff" => {
            "kiln scene-diff --from scenes/a.scene.json --to scenes/b.scene.json --compact"
        }
        "image-diff" => "kiln image-diff --from before.png --to after.png --compact",
        "script-check" => {
            "kiln script-check --scene examples/sky-citadel/scenes/citadel.scene.json --dry-run-ticks 60 --compact"
        }
        "feedback" => {
            "kiln feedback --project examples/workshop-game --request tests/launch.scenario.json --compact"
        }
        "loop" => {
            "kiln loop --project examples/scripted-arcade --request-json '{\"operation\":\"suggest\"}' --compact"
        }
        "scenario" => "kiln scenario --project . --request examples/physics.scenario.json",
        "simulate" => {
            "kiln simulate examples/physics.scene.json --ticks 60 --paths /tick --no-checkpoint"
        }
        "play" => "kiln play --project ../my-game --hot-reload",
        "dev" => "kiln dev --project ../my-game --port 4180",
        "serve" => "kiln serve --project . --port 4180 --web web",
        "build" => "kiln build --project ../my-game --profile dev --native-only",
        "build-status" => "kiln --compact build-status --project ../my-game",
        "test" => "kiln test --project ../my-game --compact",
        "test-suite" => "kiln --compact test-suite --project examples/workshop-game",
        "verify" => {
            "kiln verify --project ../my-game --mode iteration --output ../my-game/.engine/evidence/iter-01"
        }
        "export" => {
            "kiln export --project . --scene examples/physics.scene.json --web web --output dist"
        }
        "mcp" => "kiln mcp --project /abs/my-game --web /abs/kiln/web",
        "discover" => {
            "kiln --compact discover --project . --request-json '{\"operation\":\"list\",\"kind\":\"component\",\"search\":\"transform\"}'"
        }
        "project" => "kiln --compact project --project . --summary",
        "doctor" => "kiln doctor --project examples/sky-citadel --perf-only --compact",
        "budget" => "kiln budget --project examples/sky-citadel --compact",
        "asset-audit" => "kiln asset-audit --project examples/sky-citadel --compact",
        "validate-scenes" => "kiln validate-scenes --project examples/sky-citadel --compact",
        "perf-fix" => "kiln perf-fix --project examples/sky-citadel --dry-run --compact",
        "transact" => "kiln transact --project . --request group.json",
        "change" => "kiln change --project . --request-json '{\"operation\":\"suite\"}'",
        "query" => {
            "kiln query --project . --request-json '{\"operation\":\"entities\",\"limit\":25}'"
        }
        "profile" => "kiln profile --project . --request profile.json",
        "debug" => "kiln debug --project . --request-json '{\"operation\":\"list\"}'",
        "world" => {
            "kiln world --project . --request-json '{\"path\":\"scenes/hub.scene.json\",\"op\":\"inspect\"}'"
        }
        "asset-import" => "kiln asset-import --project . --path sources/hero.png",
        "assets" => "kiln --compact assets --project .",
        "texture-compress" => "kiln texture compress sources/hero.png --format auto --compact",
        "texture-inspect" => "kiln texture inspect sources/hero.png --compact",
        _ => return None,
    })
}

/// Map a canonical MCP tool name to its CLI command example, if one exists.
pub fn cli_example_for_tool(canonical_name: &str) -> Option<&'static str> {
    let suffix = canonical_name
        .strip_prefix("kiln_")
        .or_else(|| canonical_name.strip_prefix("engine_"))
        .unwrap_or(canonical_name);
    let cli_cmd = match suffix {
        "project_context" => "context",
        "project_health" => "health",
        "component_schema" => "schema",
        "find_entities" => "find",
        "scene_tree" => "scene-tree",
        "scene_budget" => "budget",
        "asset_audit" => "asset-audit",
        "validate_scenes" => "validate-scenes",
        "scene_diff" => "scene-diff",
        "image_diff" => "image-diff",
        "script_check" => "script-check",
        "perf_audit" => "doctor",
        "perf_fix" => "perf-fix",
        "build_status" => "build-status",
        "test_suite" => "test-suite",
        "asset_import" => "asset-import",
        "texture_compress" => "texture-compress",
        "texture_inspect" => "texture-inspect",
        "feedback_batch" => "feedback",
        other => other,
    };
    cli_example_for_command(cli_cmd)
}

fn synthesize_example_from_schema(schema: &Value) -> Value {
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return json!({});
    };
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut obj = Map::new();
    for key in required {
        if let Some(prop_schema) = props.get(key) {
            obj.insert(key.to_owned(), sample_value_for_property(key, prop_schema));
        }
    }
    Value::Object(obj)
}

fn sample_value_for_property(key: &str, schema: &Value) -> Value {
    if let Some(default) = schema.get("default") {
        return default.clone();
    }
    if let Some(first_enum) = schema
        .get("enum")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
    {
        return first_enum.clone();
    }
    if let Some(const_val) = schema.get("const") {
        return const_val.clone();
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("string") => match key {
            "path" | "scene" | "scene_path" | "from" | "to" => json!("scenes/main.scene.json"),
            "output" => json!("dist"),
            "entity" | "entity_id" => json!("00000000-0000-4000-8000-000000000001"),
            "component" => json!("engine.transform3d@1"),
            "pointer" => json!("/translation/0"),
            "transaction_id" => json!("00000000-0000-4000-8000-000000000001"),
            "request_id" => json!("req-001"),
            _ => json!(format!("<{key}>")),
        },
        Some("integer") => schema
            .get("minimum")
            .and_then(Value::as_i64)
            .map(|min| json!(min.max(1)))
            .unwrap_or_else(|| json!(1)),
        Some("number") => schema
            .get("minimum")
            .and_then(Value::as_f64)
            .map(|min| json!(min))
            .unwrap_or_else(|| json!(1.0)),
        Some("boolean") => json!(false),
        Some("array") => json!([]),
        Some("object") => {
            if let Some(variants) = schema.get("oneOf").and_then(Value::as_array)
                && let Some(first) = variants.first()
            {
                return synthesize_example_from_schema(first);
            }
            synthesize_example_from_schema(schema)
        }
        _ => json!(null),
    }
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn validate_value_against_property(field: &str, value: &Value, schema: &Value) -> Option<Value> {
    if let Some(expected_type) = schema.get("type").and_then(Value::as_str) {
        let type_ok = match expected_type {
            "string" => value.is_string(),
            "boolean" => value.is_boolean(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "array" => value.is_array(),
            "object" => value.is_object(),
            "null" => value.is_null(),
            _ => true,
        };
        if !type_ok {
            return Some(json!({
                "field": field,
                "expected": expected_type,
                "actual": json_type_name(value),
                "reason": format!("expected {expected_type}, got {}", json_type_name(value))
            }));
        }
    }

    if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
        && !allowed.contains(value)
    {
        return Some(json!({
            "field": field,
            "expected": allowed,
            "actual": value,
            "reason": "value is not one of the allowed enum values"
        }));
    }

    if let Some(n) = value.as_f64() {
        if let Some(min) = schema.get("minimum").and_then(Value::as_f64)
            && n < min
        {
            return Some(json!({
                "field": field,
                "expected": format!(">= {min}"),
                "actual": value,
                "reason": format!("value {n} is below minimum {min}")
            }));
        }
        if let Some(max) = schema.get("maximum").and_then(Value::as_f64)
            && n > max
        {
            return Some(json!({
                "field": field,
                "expected": format!("<= {max}"),
                "actual": value,
                "reason": format!("value {n} exceeds maximum {max}")
            }));
        }
    }

    if let Some(s) = value.as_str() {
        if let Some(min_len) = schema.get("minLength").and_then(Value::as_u64)
            && (s.len() as u64) < min_len
        {
            return Some(json!({
                "field": field,
                "expected": format!("string length >= {min_len}"),
                "actual": s.len(),
                "reason": format!("string length {} is below minimum {min_len}", s.len())
            }));
        }
        if let Some(max_len) = schema.get("maxLength").and_then(Value::as_u64)
            && (s.len() as u64) > max_len
        {
            return Some(json!({
                "field": field,
                "expected": format!("string length <= {max_len}"),
                "actual": s.len(),
                "reason": format!("string length {} exceeds maximum {max_len}", s.len())
            }));
        }
    }

    if let Some(arr) = value.as_array() {
        if let Some(max_items) = schema.get("maxItems").and_then(Value::as_u64)
            && (arr.len() as u64) > max_items
        {
            return Some(json!({
                "field": field,
                "expected": format!("array length <= {max_items}"),
                "actual": arr.len(),
                "reason": format!("array has {} items, exceeding maximum {max_items}", arr.len())
            }));
        }
        if let Some(item_type) = schema
            .get("items")
            .and_then(|items| items.get("type"))
            .and_then(Value::as_str)
            && let Some((idx, bad_item)) =
                arr.iter().enumerate().find(|(_, item)| match item_type {
                    "string" => !item.is_string(),
                    "integer" => !(item.is_i64() || item.is_u64()),
                    "number" => !item.is_number(),
                    "boolean" => !item.is_boolean(),
                    "object" => !item.is_object(),
                    "array" => !item.is_array(),
                    _ => false,
                })
        {
            return Some(json!({
                "field": format!("{field}[{idx}]"),
                "expected": item_type,
                "actual": json_type_name(bad_item),
                "reason": format!("item {idx} expected {item_type}, got {}", json_type_name(bad_item))
            }));
        }
    }

    None
}

/// Validate ALL MCP tool arguments in one pass, collecting every unknown field,
/// every missing required field, and every schema type/enum/range violation together
/// with a copy-paste-ready `working_example`.
pub fn validate_tool_arguments(
    requested_name: &str,
    canonical_name: &str,
    definition: &Value,
    allowed: &[String],
    required: &[String],
    discover_op: Option<&'static str>,
    args_map: &Map<String, Value>,
) -> Result<(), CliError> {
    let input_schema = &definition["inputSchema"];
    let properties = input_schema["properties"]
        .as_object()
        .expect("tool properties");

    let mut unknown_fields: Vec<&str> = args_map
        .keys()
        .filter(|key| !properties.contains_key(*key))
        .map(String::as_str)
        .collect();
    unknown_fields.sort_unstable();

    let mut missing_fields: Vec<&str> = required
        .iter()
        .filter(|field| !args_map.contains_key(*field))
        .map(String::as_str)
        .collect();
    missing_fields.sort_unstable();

    let mut invalid_fields: Vec<Value> = Vec::new();
    let mut present_keys: Vec<&str> = args_map
        .keys()
        .filter(|key| properties.contains_key(*key))
        .map(String::as_str)
        .collect();
    present_keys.sort_unstable();
    for key in present_keys {
        if let (Some(val), Some(prop_schema)) = (args_map.get(key), properties.get(key))
            && let Some(issue) = validate_value_against_property(key, val, prop_schema)
        {
            invalid_fields.push(issue);
        }
    }

    if unknown_fields.is_empty() && missing_fields.is_empty() && invalid_fields.is_empty() {
        return Ok(());
    }

    let mut details = json!({
        "tool": requested_name,
        "allowed_fields": allowed,
        "working_example": working_example_for_tool(canonical_name, input_schema),
    });
    if let Some(cli_ex) = cli_example_for_tool(canonical_name) {
        details["cli_example"] = json!(cli_ex);
    }

    if !unknown_fields.is_empty() {
        details["unknown_fields"] = json!(unknown_fields);
        let mut did_you_mean = Map::new();
        for &unknown in &unknown_fields {
            let matches =
                engine_cli_core::suggest_names(unknown, allowed.iter().map(String::as_str), 3);
            if !matches.is_empty() {
                did_you_mean.insert(unknown.to_owned(), json!(matches));
            }
        }
        if !did_you_mean.is_empty() {
            details["did_you_mean"] = Value::Object(did_you_mean);
        }
    }

    if !missing_fields.is_empty() {
        details["required"] = json!(required);
        details["missing_fields"] = json!(missing_fields);
    }

    if !invalid_fields.is_empty() {
        details["invalid_fields"] = Value::Array(invalid_fields.clone());
    }

    let wraps_request = properties.contains_key("request");
    if wraps_request
        && let Some(op) = discover_op
        && (!unknown_fields.is_empty() || missing_fields.contains(&"request"))
    {
        details["discover"] = json!({
            "operation": "get",
            "kind": "operation",
            "name": op
        });
        if !unknown_fields.is_empty() {
            details["hint"] = json!(format!(
                "Nest operation parameters inside the 'request' object; call kiln_discover {{\"operation\":\"get\",\"kind\":\"operation\",\"name\":\"{op}\"}} for the exact request schema."
            ));
        } else {
            details["hint"] = json!(format!(
                "Pass the operation payload under arguments.request; call kiln_discover {{\"operation\":\"get\",\"kind\":\"operation\",\"name\":\"{op}\"}} for the exact request schema."
            ));
        }
    } else if !missing_fields.is_empty() && unknown_fields.is_empty() && invalid_fields.is_empty() {
        details["hint"] = json!(format!(
            "Provide required field(s) for {requested_name}: {}",
            missing_fields.join(", ")
        ));
    } else if !allowed.is_empty() {
        details["hint"] = json!(format!(
            "Allowed fields for {requested_name}: {}. See working_example for a valid call.",
            allowed.join(", ")
        ));
    }

    let mut summary_parts: Vec<String> = Vec::new();
    if !unknown_fields.is_empty() {
        summary_parts.push(format!("unknown field(s): {}", unknown_fields.join(", ")));
    }
    if !missing_fields.is_empty() {
        summary_parts.push(format!(
            "missing required field(s): {}",
            missing_fields.join(", ")
        ));
    }
    if !invalid_fields.is_empty() {
        let bad: Vec<String> = invalid_fields
            .iter()
            .map(|item| {
                format!(
                    "{} ({})",
                    item["field"].as_str().unwrap_or("?"),
                    item["reason"].as_str().unwrap_or("invalid")
                )
            })
            .collect();
        summary_parts.push(format!("invalid field(s): {}", bad.join(", ")));
    }

    Err(CliError::new(
        "invalid_arguments",
        format!(
            "Invalid arguments for {requested_name}: {}",
            summary_parts.join("; ")
        ),
        details,
    ))
}

/// Detect the attempted subcommand from raw CLI argv (skipping argv[0] and leading root flags).
fn detect_subcommand_from_argv(raw_args: &[String]) -> Option<String> {
    raw_args
        .iter()
        .skip(1)
        .find(|arg| !arg.starts_with('-'))
        .cloned()
}

/// Enrich a Clap parse failure with structured missing/invalid arguments and a copy-paste
/// `working_example` for the attempted subcommand.
pub fn enrich_cli_parse_error(error: &clap::Error, raw_args: &[String]) -> CliError {
    let command = detect_subcommand_from_argv(raw_args);
    let is_invalid_subcommand = error.kind() == clap::error::ErrorKind::InvalidSubcommand;
    let mut missing_args: Vec<String> = Vec::new();
    let mut invalid_arg: Option<String> = None;
    let mut suggested_subcommands: Vec<String> = Vec::new();

    for (kind, value) in error.context() {
        if kind == ContextKind::InvalidArg {
            let text = value.to_string();
            if error.kind() == clap::error::ErrorKind::MissingRequiredArgument {
                for line in text.lines() {
                    for part in line.split(", ") {
                        let trimmed = part.trim();
                        if !trimmed.is_empty() {
                            missing_args.push(trimmed.to_owned());
                        }
                    }
                }
            } else {
                invalid_arg = Some(text);
            }
        } else if kind == ContextKind::SuggestedSubcommand {
            match value {
                ContextValue::Strings(items) => {
                    suggested_subcommands.extend(items.iter().cloned());
                }
                ContextValue::String(item) => {
                    suggested_subcommands.push(item.clone());
                }
                _ => {
                    let text = value.to_string();
                    if !text.is_empty() {
                        suggested_subcommands.push(text);
                    }
                }
            }
        }
    }

    let mut details = Map::new();
    if is_invalid_subcommand {
        if let Some(cmd) = &command {
            details.insert("command".into(), json!(cmd));
        }
        if !suggested_subcommands.is_empty() {
            details.insert("suggestions".into(), json!(suggested_subcommands));
            let preferred = suggested_subcommands
                .iter()
                .find(|s| s.as_str() != "help")
                .unwrap_or(&suggested_subcommands[0]);
            if let Some(example) = cli_example_for_command(preferred) {
                details.insert("working_example".into(), json!(example));
            }
            details.insert(
                "hint".into(),
                json!(format!(
                    "Did you mean 'kiln {preferred}'? Run 'kiln --help' to see core and advanced commands."
                )),
            );
        } else {
            details.insert(
                "hint".into(),
                json!("Run 'kiln --help' to see core and advanced commands."),
            );
        }
    } else if let Some(cmd) = &command {
        details.insert("command".into(), json!(cmd));
        if let Some(example) = cli_example_for_command(cmd) {
            details.insert("working_example".into(), json!(example));
        }
        details.insert(
            "hint".into(),
            json!(format!("Run 'kiln {cmd} --help' to inspect all flags.")),
        );
    } else {
        details.insert(
            "working_example".into(),
            json!("kiln context --project examples/sky-citadel --compact"),
        );
        details.insert(
            "hint".into(),
            json!("Run 'kiln --help' to see core and advanced commands."),
        );
    }
    if !missing_args.is_empty() {
        details.insert("missing_args".into(), json!(missing_args));
    }
    if let Some(bad) = invalid_arg {
        details.insert("invalid_arg".into(), json!(bad));
    }

    CliError::new(
        "invalid_arguments",
        error.to_string(),
        Value::Object(details),
    )
}
