//! MCP stdio adapter pinned to the published 2025-11-25 handshake protocol.
//! No private API implementation is duplicated here: tools call Project methods.
use crate::CliError;
use crate::project::{Project, confined_path};
use crate::store::{MAX_DOCUMENT_BYTES, apply_request_schema};
use serde_json::{Value, json};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};

pub struct McpAdapter {
    project: Project,
    web: PathBuf,
    initialized: bool,
    ready: bool,
}

impl McpAdapter {
    pub fn new(project: &Path, web: &Path) -> Result<Self, CliError> {
        let project = Project::open(project)?;
        let web = if web.is_absolute() {
            web.to_path_buf()
        } else {
            project.root().join(web)
        };
        Ok(Self {
            project,
            web,
            initialized: false,
            ready: false,
        })
    }

    pub fn handle(&mut self, message: Value) -> Option<Value> {
        let id = message.get("id").cloned();
        if message.get("jsonrpc") != Some(&json!("2.0"))
            || !message.get("method").is_some_and(Value::is_string)
        {
            return Some(rpc_error(
                id.unwrap_or(Value::Null),
                -32600,
                "Invalid JSON-RPC request",
            ));
        }
        let method = message["method"].as_str().unwrap();
        if id.is_none() {
            if method == "notifications/initialized" && self.initialized {
                self.ready = true;
            }
            return None;
        }
        let id = id.unwrap();
        if !id.is_string() && !id.is_i64() && !id.is_u64() {
            return Some(rpc_error(
                Value::Null,
                -32600,
                "Request ID must be a string or integer",
            ));
        }
        let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
        let result = match method {
            "initialize" => {
                if self.initialized {
                    return Some(rpc_error(id, -32600, "Already initialized"));
                }
                if !params.get("protocolVersion").is_some_and(Value::is_string) {
                    return Some(rpc_error(id, -32602, "protocolVersion is required"));
                }
                self.initialized = true;
                Ok(json!({
                    "protocolVersion": "2025-11-25",
                    "capabilities": {
                        "tools": {
                            "listChanged": false
                        }
                    },
                    "serverInfo": {
                        "name": "rust-game-engine",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": "Start with compact engine_discover summaries, then request the exact selected contracts you need. Inspect source scenes and preserve the original document/catalog guards and complete query read set for authoring transactions. Reuse request IDs only for identical retries. Tools are confined to the selected local project."
                }))
            }
            "ping" => Ok(json!({})),
            _ if !self.ready => {
                return Some(rpc_error(
                    id,
                    -32002,
                    "Initialize and send notifications/initialized before using tools",
                ));
            }
            "tools/list" => {
                if params.get("cursor").is_some() {
                    return Some(rpc_error(
                        id,
                        -32602,
                        "This bounded tool list has no pagination cursor",
                    ));
                }
                Ok(json!({"tools":tool_definitions()}))
            }
            "tools/call" => {
                let Some(name) = params.get("name").and_then(Value::as_str) else {
                    return Some(rpc_error(id, -32602, "Tool name is required"));
                };
                if !tool_definitions().iter().any(|tool| tool["name"] == name) {
                    return Some(rpc_error(id, -32602, "Unknown tool"));
                }
                let arguments = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if !arguments.is_object() {
                    return Some(rpc_error(id, -32602, "Tool arguments must be an object"));
                }
                let (content, is_error) = match self.call(name, arguments) {
                    Ok(result) => (json!({"ok":true,"result":result}), false),
                    Err(error) => (json!({"ok":false,"error":error}), true),
                };
                Ok(
                    json!({"content":[{"type":"text","text":serde_json::to_string(&content).expect("tool JSON")}],"structuredContent":content,"isError":is_error}),
                )
            }
            _ => Err((-32601, "Method not found")),
        };
        Some(match result {
            Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            Err((code, message)) => rpc_error(id, code, message),
        })
    }

    fn call(&self, name: &str, args: Value) -> Result<Value, CliError> {
        let definition = tool_definitions()
            .into_iter()
            .find(|tool| tool["name"] == name)
            .expect("known tool");
        let properties = definition["inputSchema"]["properties"]
            .as_object()
            .expect("tool properties");
        if args
            .as_object()
            .expect("object arguments")
            .keys()
            .any(|key| !properties.contains_key(key))
        {
            return Err(CliError::new(
                "invalid_arguments",
                "Tool arguments contain an unknown field",
                json!({"tool":name}),
            ));
        }
        if definition["inputSchema"]["required"]
            .as_array()
            .expect("required fields")
            .iter()
            .any(|field| args.get(field.as_str().unwrap()).is_none())
        {
            return Err(CliError::new(
                "invalid_arguments",
                "Required tool arguments are missing",
                json!({"tool":name,"required":definition["inputSchema"]["required"]}),
            ));
        }
        let text = |field: &str| {
            args.get(field)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| {
                    CliError::new(
                        "invalid_arguments",
                        format!("{field} must be a string"),
                        json!({}),
                    )
                })
        };
        match name {
            "engine_change" => self
                .project
                .change(crate::changes::ChangeRequest::from_json(
                    &serde_json::to_vec(&args["request"]).map_err(crate::serialization_error)?,
                )?),
            "engine_discover" => {
                self.project
                    .discover(crate::discovery::DiscoveryRequest::from_json(
                        &serde_json::to_vec(&args["request"])
                            .map_err(crate::serialization_error)?,
                    )?)
            }
            "engine_query" => self.project.query(crate::query::QueryRequest::from_json(
                &serde_json::to_vec(&args["request"]).map_err(crate::serialization_error)?,
            )?),
            "engine_native_authoring" => self.project.native_authoring(
                crate::toolchain::native_authoring::NativeAuthoringRequest::from_json(
                    &serde_json::to_vec(&args["request"]).map_err(crate::serialization_error)?,
                )?,
            ),
            "engine_doctor" => self.project.doctor(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_ui_layout_batch" => self.project.ui_layout_batch(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_ui_layout" => self.project.ui_layout(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_transact" => self.project.transaction(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_world" => self.project.world(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_tiles" => self.project.tiles(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_asset_pipeline" => self.project.asset_pipeline(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_progress" => self.project.progress(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_platform" => self.project.platform(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_audio" => self.project.audio(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_behavior" => self.project.behavior(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_sequence" => self.project.sequence(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_sprites" => self.project.sprites(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_effects" => self.project.effects(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_trails" => self.project.trails(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_material" => self.project.material(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_collider" => self.project.collider(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_navigation" => self.project.navigation(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_navigation2d" => self.project.navigation2d(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            "engine_character" => self.project.character(
                serde_json::from_value(args["request"].clone())
                    .map_err(crate::serialization_error)?,
            ),
            name if name.starts_with("engine_prefab_") => self
                .project
                .prefab_operation(name.trim_start_matches("engine_prefab_"), args),
            "engine_debug" => {
                self.project
                    .debug(
                        serde_json::from_value(args["request"].clone()).map_err(|e| {
                            CliError::new("invalid_debug_request", e.to_string(), json!({}))
                        })?,
                    )
            }
            "engine_project" => self.project.describe(),
            "engine_schema" => self.project.schema(),
            "engine_build" => {
                let request: crate::toolchain::BuildRequest =
                    serde_json::from_value(args).map_err(crate::serialization_error)?;
                crate::toolchain::build_with_profile(self.project.root(), request.profile)
            }
            "engine_build_status" => crate::toolchain::status(self.project.root()),
            "engine_test" => crate::toolchain::test_project_with_options(
                self.project.root(),
                crate::toolchain::TestOptions::from_args(&args)?,
            ),
            "engine_inspect" => {
                let source_only = args
                    .get("source_only")
                    .cloned()
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                if source_only {
                    self.project.inspect_source(&text("path")?)
                } else {
                    self.project.inspect(&text("path")?)
                }
            }
            "engine_apply" => self.project.apply(
                &text("path")?,
                serde_json::from_value(args.get("request").cloned().ok_or_else(|| {
                    CliError::new("invalid_arguments", "request is required", json!({}))
                })?)
                .map_err(|e| CliError::new("invalid_arguments", e.to_string(), json!({})))?,
            ),
            "engine_undo" => self.project.undo(
                &text("path")?,
                &text("transaction_id")?,
                text("request_id")?,
            ),
            "engine_scene_create" => self
                .project
                .create_scene(&text("path")?, &text("template")?),
            "engine_assets" => Ok(json!({"assets":self.project.assets()?})),
            "engine_asset_import" => self.project.import_asset_path(&text("path")?),
            "engine_feedback_batch" => self.project.feedback_batch(
                serde_json::from_value(args.get("request").cloned().unwrap_or(Value::Null))
                    .map_err(|error| {
                        CliError::new("invalid_arguments", error.to_string(), json!({}))
                    })?,
            ),
            "engine_feedback" => self.project.feedback(
                serde_json::from_value(args.get("request").cloned().unwrap_or(Value::Null))
                    .map_err(|error| {
                        CliError::new("invalid_arguments", error.to_string(), json!({}))
                    })?,
            ),
            "engine_scenario" => self.project.scenario(
                serde_json::from_value(args.get("request").cloned().unwrap_or(Value::Null))
                    .map_err(|error| {
                        CliError::new("invalid_arguments", error.to_string(), json!({}))
                    })?,
            ),
            "engine_profile" => self.project.profile(
                serde_json::from_value(args.get("request").cloned().unwrap_or(Value::Null))
                    .map_err(|error| {
                        CliError::new("invalid_arguments", error.to_string(), json!({}))
                    })?,
            ),
            "engine_simulate" => {
                let ticks = args
                    .get("ticks")
                    .and_then(Value::as_u64)
                    .filter(|ticks| *ticks <= 100000)
                    .ok_or_else(|| {
                        CliError::new(
                            "invalid_arguments",
                            "ticks must be an integer between 0 and 100000",
                            json!({}),
                        )
                    })? as u32;
                let seed = args
                    .get("seed")
                    .map(|seed| {
                        seed.as_u64().ok_or_else(|| {
                            CliError::new(
                                "invalid_arguments",
                                "seed must be an unsigned integer",
                                json!({}),
                            )
                        })
                    })
                    .transpose()?
                    .unwrap_or(1);
                let inputs = serde_json::from_value(
                    args.get("inputs").cloned().unwrap_or_else(|| json!([])),
                )
                .map_err(|e| CliError::new("invalid_arguments", e.to_string(), json!({})))?;
                self.project.simulate(&text("path")?, ticks, seed, inputs)
            }
            "engine_export" => {
                let output = confined_path(self.project.root(), &text("output")?, true)?;
                let mut options = args.clone();
                options
                    .as_object_mut()
                    .expect("MCP arguments are an object")
                    .remove("path");
                options
                    .as_object_mut()
                    .expect("MCP arguments are an object")
                    .remove("output");
                let mut options: crate::export::ExportOptions =
                    serde_json::from_value(options).map_err(crate::serialization_error)?;
                if let Some(icon) = &options.icon {
                    options.icon = Some(confined_path(
                        self.project.root(),
                        &icon.to_string_lossy(),
                        false,
                    )?);
                }
                self.project
                    .export_with_options(&text("path")?, &self.web, &output, options)
            }
            _ => Err(CliError::new("unknown_tool", "Unknown tool", json!({}))),
        }
    }
}

pub fn tool_definitions() -> Vec<Value> {
    let path = json!({"type":"string","description":"Project-relative path; no absolute, parent, hidden, or symlink paths"});
    let definitions = [
        (
            "engine_build",
            "Compile matching native and Wasm profiles; dev favors iteration, release is required for export. Retain last good build on failure",
            json!({"profile":{"type":"string","enum":["dev","release"],"default":"release"}}),
            vec![],
            false,
        ),
        (
            "engine_build_status",
            "Inspect source identity, selected application build and structured Cargo diagnostics",
            json!({}),
            vec![],
            true,
        ),
        (
            "engine_test",
            "Run Rust tests and every declared scenario. Request compact evidence to omit full snapshots",
            json!({"compact":{"type":"boolean","default":false}}),
            vec![],
            false,
        ),
        (
            "engine_project",
            "Discover scene identities, current revisions, assets, and capabilities",
            json!({}),
            vec![],
            true,
        ),
        (
            "engine_discover",
            "Discover bounded capability summaries or exact selected component, resource, action, system, recipe and authoring contracts from the current application. Read-only: never builds, writes or runs game startup. Use returned identities for discovery consistency; obtain original authoring guards with inspect/query before editing.",
            json!({"request":crate::discovery::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_schema",
            "Discover component schemas and complete guarded authoring request schema",
            json!({}),
            vec![],
            true,
        ),
        (
            "engine_native_authoring",
            "Compile only the native dev application, then discover contracts, inspect source scenes, resolve guarded UI layout batches or apply guarded single-scene edits in a supervised worker. Never selects a paired publication or runs game startup. Preserve the original native context and document/catalog guards for apply and UI batches. Writes Cargo artifacts; apply writes scenes. Native authoring is not acceptance evidence.",
            json!({"request":crate::toolchain::native_authoring::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "engine_change",
            "Prepare immutable guarded scene changes and evaluate fixed baseline/candidate scenarios in isolated pinned workers. prepare_prefab_rebase derives all linked scene instances from one observed prefab source, preserves explicit overrides and rejects the whole preparation on conflicts. Use job_start for durable background work, job_status for current progress, and generation-guarded job_cancel/job_resume controls; progress does not advance the control generation. Inspect evidence and publish exactly the passing tested candidate. New preparation/publication require a current selected application; retained evaluation/jobs/status/bundles and exact retries remain available after source changes. Never builds. Original observations and complete guards reject stale publication. Writes candidate/evaluation/job records; publish writes scenes.",
            json!({"request":crate::changes::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "engine_query",
            "Query bounded authored entities or declared asset consumers across scenes and prefab sources, or verify a pinned project observation. Current application required for manifest projects; never builds, writes, recovers or runs startup. Entity predicates and fields use entity-relative JSON pointers.",
            json!({"request":crate::query::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_inspect",
            "Inspect a scene before editing; returns document_revision and complete content. source_only:true refuses build/recovery and never runs startup.",
            json!({"path":path,"source_only":{"type":"boolean","default":false}}),
            vec!["path"],
            true,
        ),
        (
            "engine_apply",
            "Persist an atomic guarded scene authoring transaction; stale revisions and invalid final scenes fail without mutation",
            json!({"path":path,"request":apply_request_schema()}),
            vec!["path", "request"],
            false,
        ),
        (
            "engine_undo",
            "Guardedly undo a transaction only if the scene is still at its committed revision",
            json!({"path":path,"transaction_id":{"type":"string","format":"uuid"},"request_id":{"type":"string"}}),
            vec!["path", "transaction_id", "request_id"],
            false,
        ),
        (
            "engine_scene_create",
            "Create a new persistent empty or arena scene; existing paths are never overwritten",
            json!({"path":path,"template":{"enum":["empty","arena"]}}),
            vec!["path", "template"],
            false,
        ),
        (
            "engine_tiles",
            "Inspect named tile maps, prepare bounded paint/fill/rectangle/stamp edits, or preview fixed-tick tile animation in isolation. Returns original guards, complete visual/collision projection and exact apply operations; sampled preview frames are never source projections. Current application required; never builds, writes or runs startup. Persist all returned operations together with guarded apply/transact.",
            json!({"request":crate::tiles::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_asset_pipeline",
            "Inspect asset dependencies, prepare tracked-source imports and three-way reimports, or atomically publish a reviewed plan with original guards. Immutable runtime assets; explicit merge conflicts; fresh build required. Undo/status use engine_transact.",
            json!({"request":crate::asset_pipeline::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "engine_progress",
            "Inspect a durable progress save, preview guarded schema migrations, capture isolated play, or verify fresh-entry reconstruction. Requires a fresh selected build; never builds, writes saves or changes a live game.",
            json!({"request":crate::progress::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_platform",
            "Platform-services agent surface: catalog (contract, manifest, bindings per target, provider support, packaging), schema (paged contract schemas), inspect (platform tables of a restored world), validate_event, bindings_template, journal (read a host journal, compare with a save) and simulate (mock device faults in memory). Requires a fresh selected build and an application that installs engine_platform; never builds. Only simulate runs, and it runs in memory and writes nothing.",
            json!({"request":crate::platform::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_audio",
            "Inspect audio mixer buses, named cues and adaptive music, or preview bounded fixed-tick cue, mix and music decisions in isolation. Requires original document/catalog guards and a current application; never builds, writes or runs game startup. Returns complete validated candidate and guarded apply operations.",
            json!({"request":crate::audio::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_sprites",
            "Prepare a static sprite from an imported texture and pixel rectangle, inspect clips, or run an isolated preview without game startup. Returns original guards and candidate operations/state. Persist through guarded apply/transact.",
            json!({"request":crate::sprites::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_behavior",
            "Inspect authored state machines and registered command/condition contracts, or prepare a complete validated replacement using original document/catalog guards. Requires a current application; never builds, writes, executes commands or runs game startup. Publish exact returned operations through guarded apply/transact; runtime transition decisions are available in debugger snapshots.",
            json!({"request":crate::behavior::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_sequence",
            "Discover typed animation targets and ownership diagnostics, prepare guarded multi-entity sequences, or describe an isolated browser preview. Requires a current application, never builds, writes, steps a live game or runs game startup. Preview descriptors are not executed evidence. Publish exact returned operations using the original document/catalog guards.",
            json!({"request":crate::sequence::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_effects",
            "Inspect authored particle emitters or run a bounded isolated preview. Returns original scene/catalog guards and deterministic state, render instances and saturation counters. Requires a current application; never starts gameplay, builds or writes. Persist candidate components with guarded apply/transact.",
            json!({"request":crate::effects::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_trails",
            "Inspect bounded trail contracts, prepare complete guarded candidates, or preview Rust-driven motion and immutable ribbons. Requires current application and original scene/catalog guards for prepare/preview; never builds, writes, starts gameplay or steps a live game. Publish exact returned operations through guarded apply/transact.",
            json!({"request":crate::trails::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_material",
            "Inspect an immutable material program, prepare a guarded surface binding or describe an isolated preview. Pure WGSL validation returns source-located diagnostics; preview descriptors are not GPU execution evidence. Requires a current application, never builds, writes or runs game startup. Publish assets through import and scene changes through guarded apply/transact.",
            json!({"request":crate::material::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_collider",
            "Inspect imported static GLB geometry or prepare bounded convex/compound/triangle collision. Read-only, current application required; original destination guards are mandatory for preparation. Publish returned exact operations through guarded apply/transact.",
            json!({"request":crate::collider::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_navigation",
            "Inspect, prepare or route on static 3D navigation. Current application required; never builds, recovers, writes scenes or executes startup. Preparation returns an observed guarded candidate; route reports projection and search failures explicitly.",
            json!({"request":crate::navigation::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_navigation2d",
            "Inspect explicit XY grids, prepare complete grid/frame candidates, or query conservative clearance-aware routes. Current application required; preparation and route queries retain original document/catalog guards. Read-only, no startup or live physics. Publish exact prepared operations through guarded apply/transact.",
            json!({"request":crate::navigation2d::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_character",
            "Inspect character skeletons/clips/materials; prepare or retarget asset fragments, or prepare_controllable/validate_controllable, prepare_interaction/validate_interaction and prepare_game_flow/validate_game_flow for opt-in local 2D recipes. Recipe preparation requires a current application, returns original guards and complete scene operations, validates wiring without startup, and never writes a scene. Publish with guarded engine_apply.",
            json!({"request":crate::character::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_doctor",
            "Read-only authored-scene and target prerequisite checks. Reuses the current game's validators; never builds, runs startup, exports or repairs. Inspect result.passed and coverage, not only transport ok.",
            json!({"request":crate::doctor::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_ui_layout_batch",
            "Resolve 1..16 authored UI queries with one observation guard, reusing scene admission. Optional original scene/catalog guards reject stale observations. No startup or writes; no partial results on failure. Maximum request 64 KiB and results 8 MiB.",
            json!({"request":crate::ui::batch_request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_ui_layout",
            "Resolve authored UI at a viewport without executing startup: rectangles, clipping, scroll limits, focus order and bounded diagnostics. Optionally map virtual-control samples; does not write scenes or advance simulation.",
            json!({"request":crate::ui::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_world",
            "Validate a world's declared scene graph or return a pinned bundle; coordinated authored graph edits use engine_transact",
            json!({"request":crate::world::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_transact",
            "Apply or undo a guarded group of scene/world/prefab-instance edits with one durable decision, recover interrupted publication, or inspect a retry receipt. Supply observed read-set revisions; uncertain retries reuse the exact request ID and payload.",
            json!({"request":crate::transaction::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "engine_assets",
            "List imported content-addressed GLB, PNG, JPEG and WAV assets",
            json!({}),
            vec![],
            true,
        ),
        (
            "engine_asset_import",
            "Import a project-local GLB, PNG, JPEG or WAV into immutable storage. Use result.asset_id (not id) as the component asset reference; repeated identical bytes return the same receipt.",
            json!({"path":path}),
            vec!["path"],
            false,
        ),
        (
            "engine_debug",
            "Create isolated paused game experiments, step with guards, query bounded state, inspect event provenance, replay, restore checkpoints, and export evidence. Game callbacks execute in deadline-supervised processes.",
            json!({"request":crate::debug::schema::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "engine_feedback_batch",
            "Compile native dev once, pin 1–50 named scenarios and run each in a fresh runtime under one worker deadline. Rechecks all sources before returning. Native feedback only; not full verification or device evidence.",
            json!({"request":crate::toolchain::feedback::batch_schema()}),
            vec!["request"],
            false,
        ),
        (
            "engine_feedback",
            "Compile only the native dev application and run a deadline-supervised scenario with save continuation and optional native GPU captures at input boundaries. Never selects or publishes a native/Wasm bundle. Check passed; this is not full verification.",
            json!({"request":crate::toolchain::feedback::request_schema()}),
            vec!["request"],
            false,
        ),
        (
            "engine_scenario",
            "Run named actions in scene or session mode and evaluate complete state assertions; failed assertions return passed:false",
            json!({"request":crate::scenario::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_profile",
            "Measure native monotonic elapsed time around systems and phases (including preemption and callback blocking) for a pinned scene/session scenario on the fresh selected build; no rebuild or selection, exact unprofiled replay comparison, bounded report, check passed",
            json!({"request":crate::profile::request_schema()}),
            vec!["request"],
            true,
        ),
        (
            "engine_simulate",
            "Run a bounded native simulation and return structured state and a checkpoint",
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
            "engine_export",
            "Export a scene or complete world into a fresh project-relative directory. Web is the default; macOS and Windows apps require their matching host OS and an explicit stable app_id. Desktop uses the same offline web player in a Rust app window.",
            crate::export::mcp_properties(path.clone()),
            vec!["path", "output"],
            false,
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
            "name": format!("engine_prefab_{operation}"),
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

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

pub fn run_stdio(project: &Path, web: &Path) -> Result<(), CliError> {
    let mut adapter = McpAdapter::new(project, web)?;
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    loop {
        let mut bytes = Vec::new();
        let count = Read::by_ref(&mut input)
            .take(MAX_DOCUMENT_BYTES + 1)
            .read_until(b'\n', &mut bytes)
            .map_err(|e| CliError::new("stdio_read", e.to_string(), json!({})))?;
        if count == 0 {
            return Ok(());
        }
        if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
            return Err(CliError::new(
                "size_limit",
                "MCP request line exceeds 16 MiB",
                json!({}),
            ));
        }
        // Check the original wire text before objects can discard duplicate
        // guards or action fields. Embedded save_json is validated separately.
        let message = std::str::from_utf8(&bytes)
            .map_err(|error| error.to_string())
            .and_then(|source| {
                engine_model::parse_unique_json(source, MAX_DOCUMENT_BYTES as usize)
            });
        let response = match message {
            Ok(message) => adapter.handle(message),
            Err(_) => Some(rpc_error(Value::Null, -32700, "Invalid JSON")),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut output, &response).map_err(crate::serialization_error)?;
            output
                .write_all(b"\n")
                .and_then(|_| output.flush())
                .map_err(|e| CliError::new("stdio_write", e.to_string(), json!({})))?;
        }
    }
}
