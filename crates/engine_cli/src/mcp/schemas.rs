//! MCP tool schema definitions, compact schema projection, and core tool subset.
use super::*;

pub fn tool_definitions() -> Vec<Value> {
    registry().definitions.clone()
}

pub fn compact_tool_definitions() -> Vec<Value> {
    registry().compact_definitions.clone()
}

pub fn core_tool_definitions() -> Vec<Value> {
    registry().core_definitions.clone()
}

pub(super) fn discover_operation_name(tool_name: &str) -> Option<&'static str> {
    let suffix = tool_name
        .strip_prefix("kiln_")
        .or_else(|| tool_name.strip_prefix("engine_"))?;
    Some(match suffix {
        "change" => "change",
        "discover" => "discover",
        "query" => "query",
        "native_authoring" => "native-authoring",
        "doctor" => "doctor",
        "ui_layout_batch" => "ui-layout-batch",
        "ui_layout" => "ui-layout",
        "transact" => "transact",
        "world" => "world",
        "tiles" => "tiles",
        "asset_pipeline" => "asset-pipeline",
        "progress" => "progress",
        "platform" => "platform",
        "audio" => "audio",
        "behavior" => "behavior",
        "sequence" => "sequence",
        "sprites" => "sprites",
        "effects" => "effects",
        "trails" => "trails",
        "material" => "material",
        "collider" => "collider",
        "navigation" => "navigation",
        "navigation2d" => "navigation2d",
        "character" => "character",
        "debug" => "debug",
        "apply" | "collab_apply" => "apply",
        "branch" => "branch",
        "scenario" => "scenario",
        "loop" => "loop",
        "explore" => "explore",
        "feedback" => "feedback",
        "feedback_batch" => "feedback-batch",
        "profile" => "profile",
        _ => return None,
    })
}

fn compact_description(description: &str) -> String {
    let trimmed = description.trim();
    let sentence = match (trimmed.find(". "), trimmed.find("; ")) {
        (Some(a), Some(b)) => &trimmed[..a.min(b)],
        (Some(a), None) => &trimmed[..a],
        (None, Some(b)) => &trimmed[..b],
        (None, None) => trimmed,
    };
    let concise = if sentence.len() > 100
        && let Some(paren) = sentence.find(" (")
        && paren >= 24
    {
        &sentence[..paren]
    } else {
        sentence
    };
    if concise.ends_with('.') {
        concise.to_owned()
    } else {
        format!("{concise}.")
    }
}

fn slim_property_map(
    properties: &serde_json::Map<String, Value>,
) -> serde_json::Map<String, Value> {
    let mut slim = serde_json::Map::new();
    for (key, value) in properties {
        let mut prop = serde_json::Map::new();
        if let Some(kind) = value.get("type") {
            prop.insert("type".into(), kind.clone());
        }
        if let Some(enum_values) = value.get("enum") {
            prop.insert("enum".into(), enum_values.clone());
        }
        slim.insert(key.clone(), Value::Object(prop));
    }
    slim
}

fn extract_discriminators(schema: &Value) -> Option<(&'static str, Vec<Value>)> {
    let variants = schema.get("oneOf").and_then(Value::as_array)?;
    for key in ["operation", "action"] {
        let mut values = Vec::new();
        for variant in variants {
            if let Some(tag) = variant
                .get("properties")
                .and_then(|props| props.get(key))
                .and_then(|field| field.get("const"))
                .and_then(Value::as_str)
            {
                let item = Value::String(tag.to_owned());
                if !values.contains(&item) {
                    values.push(item);
                }
            }
        }
        if !values.is_empty() {
            return Some((key, values));
        }
    }
    None
}

pub(super) fn compact_tool_definition(tool: &Value) -> Value {
    let name = tool["name"].as_str().unwrap_or("");
    if name == "kiln_discover" {
        return tool.clone();
    }
    let mut compact = tool.clone();
    if let Some(annotations) = compact
        .get_mut("annotations")
        .and_then(Value::as_object_mut)
    {
        if annotations.get("openWorldHint") == Some(&Value::Bool(false)) {
            annotations.remove("openWorldHint");
        }
        if annotations.get("readOnlyHint") == Some(&Value::Bool(true))
            && annotations.get("destructiveHint") == Some(&Value::Bool(false))
        {
            annotations.remove("destructiveHint");
        } else if annotations.get("readOnlyHint") == Some(&Value::Bool(false)) {
            annotations.remove("readOnlyHint");
        }
    }
    if let Some(desc) = tool["description"].as_str() {
        compact["description"] = Value::String(compact_description(desc));
    }
    if let Some(op) = discover_operation_name(name)
        && let Some(properties) = tool["inputSchema"]["properties"].as_object()
        && let Some(request_schema) = properties.get("request")
    {
        let hint = format!("kiln_discover '{op}'");
        let compact_request = if let Some((key, values)) = extract_discriminators(request_schema) {
            json!({
                "type": "object",
                "required": [key],
                "properties": {
                    // extract_discriminators only collects strings. The enum
                    // therefore already restricts the type in compact schemas.
                    key: {"enum": values}
                },
                "description": hint
            })
        } else {
            json!({
                "type": "object",
                "description": hint
            })
        };
        let mut slim = slim_property_map(properties);
        slim.insert("request".into(), compact_request);
        if let Some(schema_obj) = compact["inputSchema"].as_object_mut() {
            schema_obj.remove("additionalProperties");
            schema_obj.insert("properties".into(), Value::Object(slim));
        }
        return compact;
    }
    if let Some(tex_op) = name.strip_prefix("kiln_texture_") {
        let required = tool["inputSchema"]["required"].clone();
        let mut schema = serde_json::Map::new();
        schema.insert("type".into(), json!("object"));
        if required.as_array().is_some_and(|arr| !arr.is_empty()) {
            schema.insert("required".into(), required);
        }
        schema.insert(
            "description".into(),
            json!(format!("kiln texture {tex_op}")),
        );
        compact["inputSchema"] = Value::Object(schema);
        return compact;
    }
    if let Some(collab_op) = name.strip_prefix("kiln_collab_") {
        let required = tool["inputSchema"]["required"].clone();
        let mut schema = serde_json::Map::new();
        schema.insert("type".into(), json!("object"));
        if required.as_array().is_some_and(|arr| !arr.is_empty()) {
            schema.insert("required".into(), required);
        }
        schema.insert(
            "description".into(),
            json!(format!("kiln collab {}", collab_op.replace('_', "-"))),
        );
        compact["inputSchema"] = Value::Object(schema);
        return compact;
    }
    if let Some(prefab_op) = name.strip_prefix("kiln_prefab_") {
        let required = tool["inputSchema"]["required"].clone();
        let mut schema = serde_json::Map::new();
        schema.insert("type".into(), json!("object"));
        if required.as_array().is_some_and(|arr| !arr.is_empty()) {
            schema.insert("required".into(), required);
        }
        schema.insert(
            "description".into(),
            json!(format!("kiln_discover 'prefab.{prefab_op}'")),
        );
        compact["inputSchema"] = Value::Object(schema);
        return compact;
    }
    if let Some(properties) = tool["inputSchema"]["properties"].as_object() {
        let required = tool["inputSchema"]["required"].clone();
        let has_required = required.as_array().is_some_and(|arr| !arr.is_empty());
        if !properties.is_empty() {
            let mut schema = serde_json::Map::new();
            schema.insert("type".into(), json!("object"));
            schema.insert(
                "properties".into(),
                Value::Object(slim_property_map(properties)),
            );
            if has_required {
                schema.insert("required".into(), required);
            }
            compact["inputSchema"] = Value::Object(schema);
        } else if !has_required {
            compact["inputSchema"] = json!({"type": "object"});
        }
    }
    compact
}

pub(super) fn build_tool_definitions() -> Vec<Value> {
    let path = json!({"type":"string","description":"Project-relative path; no absolute, parent, hidden, or symlink paths"});
    let definitions = [
        (
            "kiln_build",
            "Compile matching native and Wasm profiles (or native_only:true to skip Wasm during iteration); dev favors iteration, release is required for export. Retain last good build on failure",
            json!({
                "profile":{"type":"string","enum":["dev","release"],"default":"release"},
                "native_only":{"type":"boolean","default":false,"description":"Compile only the native runtime, skipping Wasm and wasm-bindgen"}
            }),
            vec![],
            false,
        ),
        (
            "kiln_build_status",
            "Inspect source identity, selected application build and structured Cargo diagnostics",
            json!({}),
            vec![],
            true,
        ),
        (
            "kiln_test",
            "Run game tests and scenarios, or select one Rust integration target for focused feedback",
            json!({"compact":{"type":"boolean","default":false},
                "rust_target":{"type":"string","pattern":"^[A-Za-z0-9_][A-Za-z0-9_-]*$",
                    "description":"Run only the named Cargo integration test target; returns partial Rust evidence"}}),
            vec![],
            false,
        ),
        (
            "kiln_test_changed",
            "Run affected scenarios only, skipping Rust tests and Wasm. Update local passing hints for iteration.",
            json!({}),
            vec![],
            false,
        ),
        (
            "kiln_test_suite",
            "Observe every declared regression scenario without building or running gameplay",
            json!({}),
            vec![],
            true,
        ),
        (
            "kiln_project",
            "Discover scene identities, current revisions, assets, and capabilities (pass summary:true for a compact read-only bootstrap without capabilities schemas or implicit builds)",
            json!({"summary":{"type":"boolean","default":false,"description":"Return compact read-only bootstrap summary without static capabilities schemas or implicit builds"}}),
            vec![],
            true,
        ),
        (
            "kiln_discover",
            "Discover bounded capability summaries or exact selected component, resource, action, system, recipe and authoring contracts from the current application. Read-only: never builds, writes or runs game startup. Use returned identities for discovery consistency; obtain original authoring guards with inspect/query before editing.",
            json!({"request":crate::discovery::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_schema",
            "Discover component schemas and complete guarded authoring request schema",
            json!({}),
            vec![],
            true,
        ),
        (
            "kiln_native_authoring",
            "Build a native dev worker to inspect or edit one scene. Discover contracts, inspect source scenes, resolve guarded UI layout batches or apply guarded edits. Never selects a paired publication or runs game startup. Preserve the original native context and document/catalog guards for apply and UI batches. Writes Cargo artifacts and apply writes scenes. Use verification for acceptance.",
            json!({"request":crate::toolchain::native_authoring::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "kiln_change",
            "Compare guarded scene edits and publish a tested candidate. Evaluate fixed baseline and candidate scenarios in isolated pinned workers. prepare_prefab_rebase derives all linked scene instances from one observed prefab source, preserves explicit overrides and rejects the whole preparation on conflicts. Use job_start for durable background work, job_status for current progress, and generation-guarded job_cancel/job_resume controls; progress does not advance the control generation. Inspect evidence and publish exactly the passing tested candidate. New preparation/publication require a current selected application; retained evaluation/jobs/status/bundles and exact retries remain available after source changes. Never builds. Original observations and complete guards reject stale publication. Writes candidate/evaluation/job records; publish writes scenes.",
            json!({"request":crate::changes::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "kiln_query",
            "Find entities or asset users, or verify a pinned observation. Search scenes and prefab sources in the current application. Reads only, without build, recovery or startup. Use entity-relative JSON pointers for predicates and fields.",
            json!({"request":crate::query::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_inspect",
            "Inspect a scene before editing; returns document_revision and complete content (or compact entity directory with summary:true / filtered entity_ids). source_only:true refuses build/recovery and never runs startup.",
            json!({
                "path": path,
                "source_only": {"type": "boolean", "default": false},
                "summary": {"type": "boolean", "default": false, "description": "Return guards, entity directory and startup errors. Omit runtime catalog and schedule."},
                "entity_ids": {"type": "array", "maxItems": 256, "items": {"type": "string"}, "description": "Optional list of entity UUIDs to include"}
            }),
            vec!["path"],
            true,
        ),
        (
            "kiln_scene_diff",
            "Compute a compact deterministic structural diff between two project scene files (added/removed/modified entities and bounded RFC 6901 JSON-pointer component changes). Read-only: never builds, writes, or runs game startup.",
            json!({
                "from": path,
                "to": path,
                "max_changes": {"type": "integer", "minimum": 1, "maximum": 512, "default": 64, "description": "Maximum component-level JSON pointer changes to retain"}
            }),
            vec!["from", "to"],
            true,
        ),
        (
            "kiln_image_diff",
            "Compare two PNG images for visual regression testing. Reports changed pixels/percent, max channel delta, MAE, PSNR, tight changed_bounds box, and optional magenta/red diff heatmap PNG.",
            json!({
                "from": path,
                "to": path,
                "channel_tolerance": {"type": "integer", "minimum": 0, "maximum": 255, "default": 0, "description": "Per-channel absolute difference tolerated before counting a pixel as changed"},
                "max_diff_percent": {"type": "number", "minimum": 0.0, "maximum": 100.0, "description": "Optional max percentage of changed pixels still treated as matched"},
                "heatmap": {"type": "string", "description": "Optional project-relative output path for an RGBA diff heatmap PNG"}
            }),
            vec!["from", "to"],
            false,
        ),
        (
            "kiln_script_check",
            "Validate and fuel-profile engine.script@1 scripts (source, file, scene, or all_scenes) without booting.",
            json!({
                "file": {"type": "string", "description": "Project-relative script file path"},
                "source": {"type": "string", "description": "Inline script source code"},
                "scene": {"type": "string", "description": "Project-relative scene JSON path"},
                "all_scenes": {"type": "boolean", "default": false, "description": "Validate all discovered project scenes"},
                "dry_run_ticks": {"type": "integer", "minimum": 0, "maximum": 120, "default": 0},
                "fuel_limit": {"type": "integer", "minimum": 64, "maximum": 16384},
                "params": {"type": "object"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_perf_audit",
            "Static performance readiness audit. Inspects Cargo.toml ([profile.release], [profile.wasm-release]) and engine.toml ([build] physics2d/physics3d) without compiling.",
            json!({}),
            vec![],
            true,
        ),
        (
            "kiln_project_context",
            "One-shot zero-compile project context snapshot. Returns engine.toml metadata, discovered project scenes, bounded entry-scene (or scene_path) entity/script summary, static performance readiness, and next-step CLI commands.",
            json!({
                "scene_path": {"type": "string", "description": "Optional project-relative scene path to inspect instead of engine.toml entry_scene"},
                "max_entities": {"type": "integer", "minimum": 1, "maximum": 256, "default": 64, "description": "Maximum entry-scene entities to include"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_find_entities",
            "Find entities across project scenes. Filters by label substring, component kind, or scene_path without compiling.",
            json!({
                "label": {"type": "string", "description": "Optional case-insensitive label/ID substring"},
                "component": {"type": "string", "description": "Optional exact component kind (e.g. engine.script@1)"},
                "scene_path": {"type": "string", "description": "Optional project-relative scene path"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 256, "default": 64, "description": "Maximum matches to return"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_asset_audit",
            "Audit project asset integrity and sizes. Reports missing references, orphans, extension totals, and largest files without compiling.",
            json!({
                "top_largest": {"type": "integer", "minimum": 1, "maximum": 50, "default": 10, "description": "Maximum largest asset entries to return"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_project_health",
            "One-shot zero-compile project health gate. Combines scene JSON integrity, all-scene script checks, asset audit, and performance readiness.",
            json!({
                "dry_run_ticks": {"type": "integer", "minimum": 0, "maximum": 120, "default": 10, "description": "Script dry-run ticks per scene"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_scene_tree",
            "Inspect scene entity hierarchy and tags. Returns bounded parent-child roots, depth, cycle/dangling counts, and component summary without compiling.",
            json!({
                "scene_path": {"type": "string", "description": "Optional project-relative scene path"},
                "max_depth": {"type": "integer", "minimum": 1, "maximum": 32, "default": 16, "description": "Maximum hierarchy depth"},
                "max_nodes": {"type": "integer", "minimum": 1, "maximum": 512, "default": 128, "description": "Maximum emitted nodes"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_scene_budget",
            "Audit scene GPU and runtime budgets. Checks local lights, shadow faces, scripts, views, and post effects against engine limits without compiling.",
            json!({
                "scene_path": {"type": "string", "description": "Optional project-relative scene path"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_perf_fix",
            "Patch Cargo.toml release profiles for performance. Surgically updates [profile.release] and adds [profile.wasm-release]; pass dry_run:true to preview without writing.",
            json!({
                "dry_run": {"type": "boolean", "default": false, "description": "Preview changes without modifying Cargo.toml"}
            }),
            vec![],
            false,
        ),
        (
            "kiln_component_schema",
            "Look up authoritative built-in component schemas without compiling. Pass component for exact fields or filter to search component kinds.",
            json!({
                "component": {"type": "string", "description": "Exact component kind (e.g. engine.material@1)"},
                "filter": {"type": "string", "description": "Case-insensitive substring filter over component kinds"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_validate_scenes",
            "Validate built-in component payloads across scenes without compiling. Skips custom game components cleanly.",
            json!({
                "scene_path": {"type": "string", "description": "Optional project-relative scene path"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_see",
            "Visually inspect a scene at tick N (framing, 2D/3D boxes, HUD overlaps, warnings, PNG/image_health).",
            json!({
                "scene": {"type": "string", "description": "Optional scene path (defaults to entry_scene)"},
                "tick": {"type": "integer", "minimum": 0, "maximum": 100000, "default": 0},
                "seed": {"type": "integer", "minimum": 0, "default": 1},
                "width": {"type": "integer", "minimum": 1, "maximum": 2048, "default": 800},
                "height": {"type": "integer", "minimum": 1, "maximum": 2048, "default": 450},
                "out": {"type": "string", "description": "Optional output PNG path"},
                "software": {"type": "boolean", "default": false, "description": "Force software wgpu fallback adapter"},
                "camera": {"type": "object", "description": "Optional camera override JSON"}
            }),
            vec![],
            true,
        ),
        (
            "kiln_set",
            "Ergonomically set one component field (or replace/add a component) via guarded inspect + atomic apply. Defaults to engine.toml entry_scene when scene is omitted; accepts entity UUID or exact unique label; pass dry_run:true to preview without writing.",
            json!({
                "scene": {"type": "string", "description": "Optional project-relative scene path (defaults to engine.toml entry_scene)"},
                "entity": {"type": "string", "description": "Target entity UUID or exact unique entity label"},
                "component": {"type": "string", "description": "Target component kind (e.g. engine.transform3d@1)"},
                "pointer": {"type": "string", "description": "Optional RFC 6901 JSON pointer within component (e.g. /translation/0)"},
                "value": {"description": "Replacement JSON value"},
                "dry_run": {"type": "boolean", "default": false, "description": "Validate without writing"}
            }),
            vec!["entity", "component", "value"],
            false,
        ),
        (
            "kiln_branch",
            "Compare moves at a checkpoint and verify a replay. Use kiln_discover for controls. Use explore to check invariants.",
            json!({"request":crate::branch::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_playtest",
            "Run deterministic bots and replay one episode. Compare pacing, reachability, entropy and skill across policies. Set replay_policy when recording a comparison.",
            crate::playtest::mcp_properties(),
            vec![],
            true,
        ),
        (
            "kiln_why",
            "Trace a value to its last writer. The tick option selects an input boundary. Use before_input.boundary for kiln_branch.",
            crate::why::request_schema()["properties"].take(),
            vec!["pointer"],
            true,
        ),
        (
            "kiln_apply",
            "Persist an atomic guarded scene authoring transaction (or pass params.dry_run:true to validate guards, operations, schemas and assets without writing); stale revisions and invalid final scenes fail without mutation",
            json!({"path":path,"request":apply_request_schema()}),
            vec!["path", "request"],
            false,
        ),
        (
            "kiln_undo",
            "Guardedly undo a transaction only if the scene is still at its committed revision",
            json!({"path":path,"transaction_id":{"type":"string","format":"uuid"},"request_id":{"type":"string"}}),
            vec!["path", "transaction_id", "request_id"],
            false,
        ),
        (
            "kiln_scene_create",
            "Create a new persistent empty or arena scene; existing paths are never overwritten",
            json!({"path":path,"template":{"enum":["empty","arena"]}}),
            vec!["path", "template"],
            false,
        ),
        (
            "kiln_tiles",
            "Inspect named tile maps, prepare bounded paint/fill/rectangle/stamp edits, or preview fixed-tick tile animation in isolation. Returns original guards, complete visual/collision projection and exact apply operations; sampled preview frames are never source projections. Current application required; never builds, writes or runs startup. Persist all returned operations together with guarded apply/transact.",
            json!({"request":crate::tiles::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_asset_pipeline",
            "Inspect asset dependencies, prepare tracked-source imports and three-way reimports, or atomically publish a reviewed plan with original guards. Immutable runtime assets; explicit merge conflicts; fresh build required. Undo/status use kiln_transact.",
            json!({"request":crate::asset_pipeline::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "kiln_progress",
            "Inspect a durable progress save, preview guarded schema migrations, capture isolated play, or verify fresh-entry reconstruction. Requires a fresh selected build; never builds, writes saves or changes a live game.",
            json!({"request":crate::progress::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_platform",
            "Platform-services agent surface: catalog (contract, manifest, bindings per target, provider support, packaging), schema (paged contract schemas), inspect (platform tables of a restored world), validate_event, bindings_template, journal (read a host journal, compare with a save) and simulate (mock device faults in memory). Requires a fresh selected build and an application that installs engine_platform; never builds. Only simulate runs, and it runs in memory and writes nothing.",
            json!({"request":crate::platform::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_audio",
            "Inspect audio mixer buses, named cues and adaptive music, or preview bounded fixed-tick cue, mix and music decisions in isolation. Requires original document/catalog guards and a current application; never builds, writes or runs game startup. Returns complete validated candidate and guarded apply operations.",
            json!({"request":crate::audio::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_sprites",
            "Prepare a static sprite from an imported texture and pixel rectangle, inspect clips, or run an isolated preview without game startup. Returns original guards and candidate operations/state. Persist through guarded apply/transact.",
            json!({"request":crate::sprites::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_behavior",
            "Inspect authored state machines and registered command/condition contracts, or prepare a complete validated replacement using original document/catalog guards. Requires a current application; never builds, writes, executes commands or runs game startup. Publish exact returned operations through guarded apply/transact; runtime transition decisions are available in debugger snapshots.",
            json!({"request":crate::behavior::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_sequence",
            "Discover typed animation targets and ownership diagnostics, prepare guarded multi-entity sequences, or describe an isolated browser preview. Requires a current application, never builds, writes, steps a live game or runs game startup. Preview descriptors are not executed evidence. Publish exact returned operations using the original document/catalog guards.",
            json!({"request":crate::sequence::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_effects",
            "Inspect authored particle emitters or run a bounded isolated preview. Returns original scene/catalog guards and deterministic state, render instances and saturation counters. Requires a current application; never starts gameplay, builds or writes. Persist candidate components with guarded apply/transact.",
            json!({"request":crate::effects::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_trails",
            "Inspect bounded trail contracts, prepare complete guarded candidates, or preview Rust-driven motion and immutable ribbons. Requires current application and original scene/catalog guards for prepare/preview; never builds, writes, starts gameplay or steps a live game. Publish exact returned operations through guarded apply/transact.",
            json!({"request":crate::trails::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_material",
            "Inspect an immutable material program, prepare a guarded surface binding or describe an isolated preview. Pure WGSL validation returns source-located diagnostics; preview descriptors are not GPU execution evidence. Requires a current application, never builds, writes or runs game startup. Publish assets through import and scene changes through guarded apply/transact.",
            json!({"request":crate::material::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_collider",
            "Inspect imported static GLB geometry or prepare bounded convex/compound/triangle collision. Read-only, current application required; original destination guards are mandatory for preparation. Publish returned exact operations through guarded apply/transact.",
            json!({"request":crate::collider::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_navigation",
            "Inspect, prepare or route on static 3D navigation. Current application required; never builds, recovers, writes scenes or executes startup. Preparation returns an observed guarded candidate; route reports projection and search failures explicitly.",
            json!({"request":crate::navigation::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_navigation2d",
            "Inspect explicit XY grids, prepare complete grid/frame candidates, or query conservative clearance-aware routes. Current application required; preparation and route queries retain original document/catalog guards. Read-only, no startup or live physics. Publish exact prepared operations through guarded apply/transact.",
            json!({"request":crate::navigation2d::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_character",
            "Inspect character skeletons/clips/materials; prepare or retarget asset fragments, or prepare_controllable/validate_controllable, prepare_interaction/validate_interaction and prepare_game_flow/validate_game_flow for opt-in local 2D recipes. Recipe preparation requires a current application, returns original guards and complete scene operations, validates wiring without startup, and never writes a scene. Publish with guarded kiln_apply.",
            json!({"request":crate::character::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_doctor",
            "Read-only authored-scene and target prerequisite checks. Reuses the current game's validators; never builds, runs startup, exports or repairs. Inspect result.passed and coverage, not only transport ok.",
            json!({"request":crate::doctor::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_ui_layout_batch",
            "Resolve 1..16 authored UI queries with one observation guard, reusing scene admission. Optional original scene/catalog guards reject stale observations. No startup or writes; no partial results on failure. Maximum request 64 KiB and results 8 MiB.",
            json!({"request":crate::ui::batch_request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_ui_layout",
            "Inspect UI layout, clipping, scrolling and focus at a viewport. This read-only query skips startup. Use entity_ids (up to 256) or diagnostics_only:true to reduce output while keeping revisions, diagnostics and input.",
            json!({"request":crate::ui::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_world",
            "Validate a world's declared scene graph or return a pinned bundle; coordinated authored graph edits use kiln_transact",
            json!({"request":crate::world::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_transact",
            "Apply, undo or recover a guarded multi-document edit. Scene, world and prefab instance edits share one durable decision. Inspect the receipt before retrying. Supply observed read-set revisions and reuse the exact request ID and payload on uncertain retries.",
            json!({"request":crate::transaction::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "kiln_assets",
            "List imported content-addressed GLB, PNG, JPEG and WAV assets",
            json!({}),
            vec![],
            true,
        ),
        (
            "kiln_asset_import",
            "Import a project-local GLB, PNG, JPEG or WAV into immutable storage. Use result.asset_id (not id) as the component asset reference; repeated identical bytes return the same receipt.",
            json!({"path":path}),
            vec!["path"],
            false,
        ),
        (
            "kiln_debug",
            "Step, inspect and replay isolated games. Use guarded steps, bounded queries, event provenance, checkpoint restore and evidence export. Game callbacks execute in deadline-supervised processes.",
            json!({"request":crate::debug::schema::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "kiln_feedback_batch",
            "Run 1–50 named scenarios in fresh runtimes. Scripted games run in process. Rust games compile once and share one worker deadline. Rechecks all sources before returning. Use full verification for release evidence.",
            json!({"request":crate::toolchain::feedback::batch_schema()}),
            vec!["request"],
            false,
        ),
        (
            "kiln_feedback",
            "Run a scenario with assertions and optional save checks. Scripted games run in process. Rust games use a supervised native dev build with a deadline and optional GPU captures at input boundaries. No paired bundle is selected or published. Check passed before using the result.",
            json!({"request":crate::toolchain::feedback::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "kiln_loop",
            "Check or watch gameplay and screens. Use frame with png_sha256 for images. Inspect review_required evidence before repair publication.",
            json!({"request":crate::verification::gameplay::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "kiln_explore",
            "Find and replay a reduced failure. Check verdict, passed, counterexample.visual frames and the verified replay and regression.",
            json!({"request":crate::scenario::explore::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_scenario",
            "Replay a scene or session and check assertions. Failed assertions return passed:false.",
            json!({"request":crate::scenario::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_profile",
            "Measure native monotonic elapsed time around systems and phases (including preemption and callback blocking) for a pinned scene/session scenario on the fresh selected build; no rebuild or selection, exact unprofiled replay comparison, bounded report, check passed",
            json!({"request":crate::profile::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "kiln_simulate",
            "Run a bounded native simulation and return structured state (or selected paths + state_hash) and optional checkpoint",
            json!({
                "path": path,
                "ticks": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": 100000
                },
                "seed": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": u32::MAX
                },
                "paths": {
                    "type": "array",
                    "maxItems": 32,
                    "items": {"type": "string", "maxLength": 1024},
                    "description": "Optional JSON pointers to read instead of returning the full snapshot"
                },
                "no_checkpoint": {
                    "type": "boolean",
                    "default": false,
                    "description": "Omit the serialized checkpoint payload from the reply"
                },
                "inputs": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "move_x": {
                                "type": "number",
                                "minimum": -1,
                                "maximum": 1
                            },
                            "move_z": {
                                "type": "number",
                                "minimum": -1,
                                "maximum": 1
                            },
                            "dash": {
                                "type": "boolean"
                            }
                        }
                    }
                }
            }),
            vec!["path", "ticks"],
            true,
        ),
        (
            "kiln_export",
            "Export a scene or complete world into a fresh project-relative directory. Web is the default; macOS and Windows apps require their matching host OS and an explicit stable app_id. Desktop uses the same offline web player in a Rust app window.",
            crate::export::mcp_properties(path.clone()),
            vec!["path", "output"],
            false,
        ),
        (
            "kiln_replay_release",
            "Replay the selected paired release across native and Wasm without rebuilding",
            json!({
                "output": {
                    "type": "string",
                    "description": "Optional fresh project-relative path under .engine/evidence/ or test-results/"
                },
                "gzip_snapshots": {
                    "type": "boolean",
                    "default": false
                },
                "node": {
                    "type": "string",
                    "default": "node"
                }
            }),
            vec![],
            true,
        ),
        (
            "kiln_collab_status",
            "Fetch live collaborative hub status. Returns connected actors, active soft claims, asset jobs, scene revisions, and head seq",
            json!({}),
            vec![],
            true,
        ),
        (
            "kiln_collab_claim",
            "Acquire a soft advisory entity claim. Returns the lease plus any overlapping actor warnings from the collaborative hub",
            json!({
                "scene": path,
                "entities": {
                    "type": "array",
                    "maxItems": 256,
                    "items": {"type": "string"},
                    "description": "Entity UUIDs to claim"
                },
                "intent": {"type": "string", "description": "Short description of planned edits"},
                "area": {"type": "string", "description": "Optional human-readable area label"},
                "ttl_secs": {"type": "integer", "minimum": 1, "maximum": 600, "default": 120}
            }),
            vec!["scene", "entities", "intent"],
            false,
        ),
        (
            "kiln_collab_release",
            "Release an active soft entity claim. Frees the lease on the collaborative hub",
            json!({
                "claim_id": {"type": "string", "description": "Claim ID to release"}
            }),
            vec!["claim_id"],
            false,
        ),
        (
            "kiln_collab_apply",
            "Apply a guarded collaborative scene edit. Automatically rebases disjoint edits over concurrent commits on the hub",
            json!({
                "path": path,
                "request": apply_request_schema(),
                "summary": {"type": "string", "description": "Optional human-readable commit summary"}
            }),
            vec!["path", "request"],
            false,
        ),
        (
            "kiln_collab_asset_job",
            "Register or update an async asset job. Optionally uploads a generated asset file and auto-swaps it live into the scene",
            json!({
                "job_id": {"type": "string", "description": "Stable asset job identifier"},
                "scene": path,
                "entity": {"type": "string", "description": "Target entity UUID"},
                "component": {"type": "string", "description": "Target component kind"},
                "pointer": {"type": "string", "description": "RFC 6901 component pointer"},
                "kind": {"type": "string", "description": "Asset kind (mesh, texture, audio, sprite)"},
                "label": {"type": "string", "description": "Human-readable asset label"},
                "status": {"type": "string", "enum": ["pending", "generating", "ready", "failed"]},
                "placeholder": {"type": "string", "description": "Optional placeholder description"},
                "asset_file": {"type": "string", "description": "Optional project-relative generated asset file to hash and upload"},
                "asset_sha256": {"type": "string", "description": "Optional pre-uploaded 64-hex SHA-256 digest"},
                "error": {"type": "string", "description": "Optional failure reason when status is failed"},
                "auto_swap": {"type": "boolean", "default": false, "description": "Submit a guarded ComponentSet swap op once ready"}
            }),
            vec![
                "job_id",
                "scene",
                "entity",
                "component",
                "pointer",
                "kind",
                "label",
                "status",
            ],
            false,
        ),
        (
            "kiln_texture_compress",
            "Compress a PNG/JPEG to full-mip KTX2. Supports BC7/BC1/BC4/BC5/ETC2, auto block-alignment, and max-dim resizing",
            json!({
                "input": path,
                "output": {"type": "string", "description": "Optional project-relative .ktx2 output path"},
                "format": {"type": "string", "enum": ["auto", "bc7", "bc1", "bc4", "bc5", "etc2"], "default": "auto"},
                "color_space": {"type": "string", "enum": ["auto", "srgb", "linear"], "default": "auto"},
                "normal_map": {"type": "boolean", "default": false},
                "max_dim": {"type": "integer", "minimum": 4, "maximum": 4096},
                "resize_to_block": {"type": "boolean", "default": true},
                "power_of_two": {"type": "boolean", "default": false},
                "dry_run": {"type": "boolean", "default": false}
            }),
            vec!["input"],
            false,
        ),
        (
            "kiln_texture_inspect",
            "Inspect a PNG, JPEG, or KTX2 texture. Reports dimensions, format, color space, mips, alpha, GPU VRAM footprint, and recommended format",
            json!({
                "file": path
            }),
            vec!["file"],
            true,
        ),
    ];
    let mut tools: Vec<Value> = definitions
        .into_iter()
        .map(|(name, description, properties, required, read_only)| {
            json!({
                "name": name,
                "description": description,
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": properties,
                    "required": required
                },
                "annotations": {
                    "readOnlyHint": read_only,
                    "destructiveHint": !read_only,
                    "openWorldHint": false
                }
            })
        })
        .collect();
    for operation in [
        "list",
        "inspect",
        "prepare",
        "preview",
        "put",
        "capture",
        "instantiate",
        "rebase",
        "set_parameters",
    ] {
        tools.push(json!({
            "name": format!("kiln_prefab_{operation}"),
            "description": format!("Prefab {operation}; persistent writes require request_id and explicit revision guards"),
            "inputSchema": crate::content::prefab_operation_schema(operation),
            "annotations": {
                "readOnlyHint": (["list", "inspect", "prepare", "preview"].contains(&operation)),
                "destructiveHint": !["list", "inspect", "prepare", "preview"].contains(&operation),
                "openWorldHint": false
            }
        }));
    }
    tools
}
