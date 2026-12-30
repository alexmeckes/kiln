//! Loopback HTTP adapter. Project semantics live in Project/SceneStore.
mod http;
#[cfg(test)]
mod tests;

use crate::CliError;
use crate::project::{MAX_ASSET_BYTES, Project, confined_path};
use crate::store::{ApplyRequest, MAX_DOCUMENT_BYTES, read_bounded};
use crate::toolchain::operation_session::OperationSession;
use engine_runtime::InputFrame;
use http::{
    Reply, header, query_bool, query_entity_ids, query_optional_filter, query_optional_string,
    query_optional_usize, query_path, read_body, read_json, read_json_body,
};
pub(crate) use http::{mime_type, read_json_bounded, validate_loopback_origin};
use serde::Deserialize;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tiny_http::{Method, Request, Response, Server, StatusCode};

pub struct ProjectService {
    project: Project,
    reload: crate::toolchain::ReloadStatus,
    session: Arc<OperationSession>,
    web: PathBuf,
    server: Server,
    address: SocketAddr,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyBody {
    path: String,
    request: ApplyRequest,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UndoBody {
    path: String,
    transaction_id: String,
    request_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateBody {
    path: String,
    template: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SimulateBody {
    path: String,
    ticks: u32,
    #[serde(default = "default_seed")]
    seed: u64,
    #[serde(default)]
    inputs: Vec<InputFrame>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DebugFrameBody {
    session_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportBody {
    path: String,
    output: String,
    #[serde(flatten)]
    options: crate::export::ExportOptions,
}
/// Largest file served from the selected web build. A dev-profile game's Wasm is unoptimised
/// and passes 128 MiB (the action game's is 149 MiB), so this matches the dev bound of
/// `desktop::executable_limit`.
const MAX_STATIC_BYTES: u64 = 256 * 1024 * 1024;
const MAX_SCRIPT_CHECK_REQUEST_BYTES: u64 = 64 * 1024;
const DEFAULT_HTTP_SCRIPT_CHECK_TICKS: u32 = 60;
const DEFAULT_HTTP_SCRIPT_CHECK_FUEL: u32 = 2_048;

fn default_script_check_ticks() -> u32 {
    DEFAULT_HTTP_SCRIPT_CHECK_TICKS
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptCheckBody {
    #[serde(default)]
    source: Option<String>,
    #[serde(default, alias = "scene")]
    scene_path: Option<String>,
    #[serde(default)]
    all_scenes: bool,
    #[serde(default = "default_script_check_ticks")]
    dry_run_ticks: u32,
    #[serde(default)]
    fuel_limit: Option<u32>,
    #[serde(default)]
    params: std::collections::BTreeMap<String, engine_features::script_vm::ScriptValue>,
}

fn default_seed() -> u64 {
    1
}

impl ProjectService {
    pub fn bind(project: &Path, web: &Path, port: u16) -> Result<Self, CliError> {
        let project = Project::open(project)?;
        let web = std::fs::canonicalize(web).map_err(|e| CliError::io(web, e))?;
        if !web.is_dir() {
            return Err(CliError::new(
                "invalid_web_root",
                "Web root must be a directory",
                json!({"path":web}),
            ));
        }
        let server = Server::http(("127.0.0.1", port))
            .map_err(|e| CliError::new("server_bind", e.to_string(), json!({"port":port})))?;
        let address = server
            .server_addr()
            .to_ip()
            .ok_or_else(|| CliError::new("server_bind", "Expected a TCP listener", json!({})))?;
        Ok(Self {
            project,
            reload: Default::default(),
            session: OperationSession::new(),
            web,
            server,
            address,
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn run(&self) -> Result<Value, CliError> {
        eprintln!(
            "{}",
            json!({"event":"server_ready","url":format!("http://{}",self.address),"project":self.project.root(),"web":self.web})
        );
        loop {
            self.serve_one(Duration::from_secs(1))?;
        }
    }

    pub fn serve_one(&self, timeout: Duration) -> Result<bool, CliError> {
        let Some(mut request) = self
            .server
            .recv_timeout(timeout)
            .map_err(|e| CliError::new("server_receive", e.to_string(), json!({})))?
        else {
            return Ok(false);
        };
        let result = self.session.with_active(|| self.route(&mut request));
        let (status, content_type, bytes) = match result {
            Ok(Reply::Json(value)) => {
                #[derive(serde::Serialize)]
                struct OkReply<'a> {
                    ok: bool,
                    result: &'a Value,
                }
                (
                    200,
                    "application/json; charset=utf-8",
                    serde_json::to_vec(&OkReply {
                        ok: true,
                        result: &value,
                    })
                    .expect("response JSON"),
                )
            }
            Ok(Reply::Bytes(content_type, bytes)) => (200, content_type, bytes),
            Err(error) => {
                #[derive(serde::Serialize)]
                struct ErrReply<'a> {
                    ok: bool,
                    error: &'a CliError,
                }
                let status = match error.code.as_str() {
                    "forbidden_origin"
                    | "forbidden_host"
                    | "path_outside_project"
                    | "reserved_path" => 403,
                    "route_not_found"
                    | "change_not_found"
                    | "change_job_not_found"
                    | "discovery_not_found"
                    | "script_check_missing_file"
                    | "context_scene_not_found"
                    | "find_scene_not_found"
                    | "scene_tree_not_found"
                    | "budget_scene_not_found"
                    | "unknown_component_schema"
                    | "perf_fix_missing_cargo_toml" => 404,
                    "revision_conflict"
                    | "stale_repair"
                    | "watch_active"
                    | "loop_runtime_conflict"
                    | "test_suite_conflict"
                    | "playtest_source_conflict"
                    | "stale_query_observation"
                    | "stale_query_cursor"
                    | "stale_discovery_cursor"
                    | "stale_discovery_catalog"
                    | "native_authoring_context_conflict"
                    | "character_recipe_conflict"
                    | "game_flow_recipe_conflict"
                    | "interaction_recipe_conflict"
                    | "change_build_conflict"
                    | "change_suite_conflict"
                    | "change_job_conflict"
                    | "change_candidate_mismatch"
                    | "change_evaluation_mismatch"
                    | "change_tests_failed"
                    | "change_prefab_conflict"
                    | "world_revision_conflict"
                    | "catalog_conflict"
                    | "document_identity_conflict"
                    | "value_conflict"
                    | "undo_conflict"
                    | "request_id_conflict"
                    | "request_id_reused"
                    | "reconciliation_required"
                    | "transaction_pending"
                    | "pending_recovery"
                    | "output_exists" => 409,
                    "size_limit"
                    | "script_check_file_too_large"
                    | "tick_limit"
                    | "transaction_limit"
                    | "query_limit"
                    | "discovery_limit"
                    | "change_limit"
                    | "change_case_limit"
                    | "change_suite_limit"
                    | "change_job_limit"
                    | "change_tick_limit"
                    | "change_evidence_limit"
                    | "change_storage_limit" => 413,
                    _ => 400,
                };
                (
                    status,
                    "application/json; charset=utf-8",
                    serde_json::to_vec(&ErrReply {
                        ok: false,
                        error: &error,
                    })
                    .expect("error JSON"),
                )
            }
        };
        let response = Response::from_data(bytes)
            .with_status_code(StatusCode(status))
            .with_header(header("Content-Type", content_type))
            .with_header(header("Cache-Control", "no-store"))
            .with_header(header("X-Content-Type-Options", "nosniff"));
        if let Err(error) = request.respond(response) {
            eprintln!(
                "{}",
                json!({"event":"response_disconnected","message":error.to_string()})
            );
        }
        Ok(true)
    }

    fn route(&self, request: &mut Request) -> Result<Reply, CliError> {
        self.validate_origin(request)?;
        let url = request.url().to_owned();
        let (raw_path, query) = url.split_once('?').unwrap_or((&url, ""));
        let path = percent_encoding::percent_decode_str(raw_path)
            .decode_utf8()
            .map_err(|_| {
                CliError::new("invalid_path", "URL path must be valid UTF-8", json!({}))
            })?;
        let method = request.method().clone();
        match (method.as_str(), path.as_ref()) {
            ("GET", "/api/project") => {
                let summary = query_bool(query, "summary")?.unwrap_or(false);
                let mut value = if summary {
                    self.project.describe_summary()?
                } else {
                    self.project.describe()?
                };
                value["transport_limits"] = json!({"simulation_ticks":10000,"json_body_bytes":MAX_DOCUMENT_BYTES,"glb_body_bytes":MAX_ASSET_BYTES});
                Ok(Reply::Json(value))
            }
            ("GET", "/api/test-suite") => Ok(Reply::Json(self.project.verification_suite()?)),
            ("GET", "/api/perf-audit") => {
                let audit = crate::doctor::performance::audit(self.project.root());
                Ok(Reply::Json(
                    serde_json::to_value(audit).map_err(crate::serialization_error)?,
                ))
            }
            ("POST", "/api/perf-fix") => {
                #[derive(Default, serde::Deserialize)]
                #[serde(default, deny_unknown_fields)]
                struct PerfFixBody {
                    dry_run: bool,
                }
                let raw = read_json_body(request, 8 * 1024)?;
                let body: PerfFixBody = if raw.iter().all(|b| b.is_ascii_whitespace()) {
                    PerfFixBody::default()
                } else {
                    serde_json::from_slice(&raw).map_err(crate::serialization_error)?
                };
                Ok(Reply::Json(crate::perf_fix::apply_perf_fix(
                    self.project.root(),
                    body.dry_run,
                )?))
            }
            ("GET", "/api/context") => {
                let max_entities = query_optional_usize(query, "max_entities")?
                    .unwrap_or(crate::context::DEFAULT_MAX_ENTITIES);
                let scene = query_optional_string(query, "scene")?;
                let value = crate::context::build_project_context_with_options(
                    self.project.root(),
                    scene.as_deref(),
                    max_entities,
                )?;
                Ok(Reply::Json(value))
            }
            ("GET", "/api/find") => {
                let label = query_optional_filter(query, "label")?;
                let component = query_optional_filter(query, "component")?;
                let scene = query_optional_string(query, "scene")?;
                let limit = query_optional_usize(query, "limit")?
                    .unwrap_or(crate::find::DEFAULT_FIND_LIMIT);
                let value = crate::find::find_project_entities(
                    self.project.root(),
                    &crate::find::FindOptions {
                        label: label.as_deref(),
                        component: component.as_deref(),
                        scene: scene.as_deref(),
                        limit,
                    },
                )?;
                Ok(Reply::Json(value))
            }
            ("GET", "/api/asset-audit") => {
                let top = query_optional_usize(query, "top")?
                    .unwrap_or(crate::asset_audit::DEFAULT_TOP_LARGEST);
                let value = crate::asset_audit::audit_project_assets(self.project.root(), top)?;
                Ok(Reply::Json(value))
            }
            ("GET", "/api/health") => {
                let dry_run_ticks = match query_optional_usize(query, "dry_run_ticks")? {
                    Some(ticks) => u32::try_from(ticks).map_err(|_| {
                        CliError::new(
                            "invalid_health_options",
                            format!("dry_run_ticks {ticks} exceeds maximum"),
                            json!({ "dry_run_ticks": ticks }),
                        )
                    })?,
                    None => crate::health::DEFAULT_HEALTH_TICKS,
                };
                let value =
                    crate::health::build_project_health(self.project.root(), dry_run_ticks)?;
                Ok(Reply::Json(value))
            }
            ("GET", "/api/scene-tree") => {
                let scene = query_optional_string(query, "scene")?;
                let max_depth = query_optional_usize(query, "max_depth")?
                    .unwrap_or(crate::scene_tree::DEFAULT_MAX_DEPTH);
                let max_nodes = query_optional_usize(query, "max_nodes")?
                    .unwrap_or(crate::scene_tree::DEFAULT_MAX_NODES);
                let value = crate::scene_tree::build_scene_tree(
                    self.project.root(),
                    scene.as_deref(),
                    max_depth,
                    max_nodes,
                )?;
                Ok(Reply::Json(value))
            }
            ("GET", "/api/budget") => {
                let scene = query_optional_string(query, "scene")?;
                let value =
                    crate::budget::audit_project_budget(self.project.root(), scene.as_deref())?;
                Ok(Reply::Json(value))
            }
            ("POST", "/api/debug/frame") => {
                let body: DebugFrameBody = read_json(request)?;
                Ok(Reply::Json(crate::debug::browser_frame(
                    &self.project,
                    &body.session_id,
                )?))
            }
            ("POST", "/api/change") => Ok(Reply::Json(self.project.change(
                crate::changes::ChangeRequest::from_json(&read_json_body(
                    request,
                    crate::changes::MAX_REQUEST_BYTES as u64,
                )?)?,
            )?)),
            ("POST", "/api/doctor") => Ok(Reply::Json(self.project.doctor(read_json(request)?)?)),
            ("POST", "/api/discover") => Ok(Reply::Json(self.project.discover(
                crate::discovery::DiscoveryRequest::from_json(&read_json_body(
                    request,
                    crate::discovery::MAX_REQUEST_BYTES as u64,
                )?)?,
            )?)),
            ("POST", "/api/query") => Ok(Reply::Json(self.project.query(
                crate::query::QueryRequest::from_json(&read_json_body(
                    request,
                    crate::query::MAX_REQUEST_BYTES as u64,
                )?)?,
            )?)),
            ("POST", "/api/native-authoring") => Ok(Reply::Json(self.project.native_authoring(
                crate::toolchain::native_authoring::NativeAuthoringRequest::from_json(
                    &read_json_body(
                        request,
                        crate::toolchain::native_authoring::MAX_REQUEST_BYTES as u64,
                    )?,
                )?,
            )?)),
            ("POST", "/api/debug") => Ok(Reply::Json(self.project.debug(read_json(request)?)?)),
            ("POST", "/api/transact") => {
                Ok(Reply::Json(self.project.transaction(read_json(request)?)?))
            }
            ("GET", "/api/schema") => {
                for (key, _) in form_urlencoded::parse(query.as_bytes()) {
                    if key != "component" && key != "filter" {
                        return Err(CliError::new(
                            "invalid_query",
                            format!("Unknown query parameter '{key}'"),
                            json!({}),
                        ));
                    }
                }
                let component = query_optional_string(query, "component")?;
                let filter = query_optional_filter(query, "filter")?;
                if component.is_some() || filter.is_some() {
                    return Ok(Reply::Json(crate::schema::query_component_schema(
                        component.as_deref(),
                        filter.as_deref(),
                    )?));
                }
                let mut full = self.project.schema()?;
                let catalog = crate::schema::query_component_schema(None, None)?;
                if let (Some(full_obj), Some(cat_obj)) = (full.as_object_mut(), catalog.as_object())
                {
                    for (key, value) in cat_obj {
                        full_obj.entry(key.clone()).or_insert_with(|| value.clone());
                    }
                }
                Ok(Reply::Json(full))
            }
            ("GET", "/api/build/status") => {
                Ok(Reply::Json(crate::toolchain::status(self.project.root())?))
            }
            ("GET", "/api/reload") => Ok(Reply::Json(self.reload.poll(self.project.root())?)),
            ("POST", "/api/build") => {
                let body: crate::toolchain::BuildRequest = read_json(request)?;
                Ok(Reply::Json(crate::toolchain::build_request(
                    self.project.root(),
                    body,
                )?))
            }
            ("POST", "/api/test") => Ok(Reply::Json(crate::toolchain::test_project_request(
                self.project.root(),
                &read_json(request)?,
            )?)),
            ("POST", "/api/replay-release") => {
                #[derive(Default, serde::Deserialize)]
                #[serde(default, deny_unknown_fields)]
                struct ReplayRequest {
                    output: Option<String>,
                    gzip_snapshots: bool,
                }
                let body: ReplayRequest = read_json(request)?;
                let output = body
                    .output
                    .as_deref()
                    .map(|rel| crate::resolve_replay_evidence_path(self.project.root(), rel))
                    .transpose()?;
                Ok(Reply::Json(crate::run_replay_release(
                    self.project.root(),
                    output.as_deref(),
                    body.gzip_snapshots,
                    "node",
                )?))
            }
            ("GET", "/api/prefabs") => Ok(Reply::Json(
                self.project.prefab_operation("list", json!({}))?,
            )),
            ("POST", route) if route.starts_with("/api/prefabs/") => {
                let operation = route.trim_start_matches("/api/prefabs/");
                if ![
                    "inspect",
                    "prepare",
                    "preview",
                    "put",
                    "capture",
                    "instantiate",
                    "rebase",
                    "set_parameters",
                ]
                .contains(&operation)
                {
                    return Err(CliError::new(
                        "route_not_found",
                        "Unknown prefab operation",
                        json!({"operation": operation}),
                    ));
                }
                Ok(Reply::Json(
                    self.project
                        .prefab_operation(operation, read_json(request)?)?,
                ))
            }
            ("GET", "/api/scene") => {
                let path = query_path(query)?;
                let source_only = query_bool(query, "source_only")?.unwrap_or(false);
                let runtime = query_bool(query, "include_runtime")?;
                let summary = query_bool(query, "summary")?.unwrap_or(false);
                let entity_ids = query_entity_ids(query)?;
                if source_only && runtime == Some(true) {
                    return Err(CliError::new(
                        "invalid_query",
                        "Source-only inspection cannot include runtime startup",
                        json!({}),
                    ));
                }
                if source_only && summary {
                    return Ok(Reply::Json(self.project.inspect_filtered(
                        &path,
                        true,
                        true,
                        &entity_ids,
                    )?));
                }
                let result = if source_only {
                    self.project.inspect_source(&path)?
                } else {
                    self.project
                        .inspect_with_runtime(&path, runtime.unwrap_or(true))?
                };
                Ok(Reply::Json(crate::project::project_inspection(
                    result,
                    summary,
                    &entity_ids,
                )))
            }
            ("GET", "/api/assets") => Ok(Reply::Json(json!(self.project.assets()?))),
            ("POST", "/api/tiles") => Ok(Reply::Json(self.project.tiles(read_json(request)?)?)),
            ("POST", "/api/audio") => Ok(Reply::Json(self.project.audio(read_json(request)?)?)),
            ("POST", "/api/behavior") => {
                Ok(Reply::Json(self.project.behavior(read_json(request)?)?))
            }
            ("POST", "/api/sequence") => {
                Ok(Reply::Json(self.project.sequence(read_json(request)?)?))
            }
            ("POST", "/api/sprites") => Ok(Reply::Json(self.project.sprites(read_json(request)?)?)),
            ("POST", "/api/effects") => Ok(Reply::Json(self.project.effects(read_json(request)?)?)),
            ("POST", "/api/trails") => Ok(Reply::Json(self.project.trails(read_json(request)?)?)),
            ("POST", "/api/material") => {
                Ok(Reply::Json(self.project.material(read_json(request)?)?))
            }
            ("POST", "/api/collider") => {
                Ok(Reply::Json(self.project.collider(read_json(request)?)?))
            }
            ("POST", "/api/navigation") => {
                Ok(Reply::Json(self.project.navigation(read_json(request)?)?))
            }
            ("POST", "/api/navigation2d") => {
                Ok(Reply::Json(self.project.navigation2d(read_json(request)?)?))
            }
            ("POST", "/api/character") => {
                Ok(Reply::Json(self.project.character(read_json(request)?)?))
            }
            ("POST", "/api/world") => Ok(Reply::Json(self.project.world(read_json(request)?)?)),
            ("POST", "/api/ui-layout-batch") => Ok(Reply::Json(
                self.project.ui_layout_batch(read_json(request)?)?,
            )),
            ("POST", "/api/ui-layout") => {
                Ok(Reply::Json(self.project.ui_layout(read_json(request)?)?))
            }
            ("POST", "/api/apply") => {
                let body: ApplyBody = read_json(request)?;
                Ok(Reply::Json(self.project.apply(&body.path, body.request)?))
            }
            ("POST", "/api/undo") => {
                let body: UndoBody = read_json(request)?;
                Ok(Reply::Json(self.project.undo(
                    &body.path,
                    &body.transaction_id,
                    body.request_id,
                )?))
            }
            ("POST", "/api/scene/create") => {
                let body: CreateBody = read_json(request)?;
                Ok(Reply::Json(
                    self.project.create_scene(&body.path, &body.template)?,
                ))
            }
            ("POST", "/api/feedback/batch") => {
                let body: crate::toolchain::feedback::FeedbackBatchRequest = read_json(request)?;
                body.validate()?;
                if body.total_ticks() > 10000 {
                    return Err(CliError::new(
                        "invalid_ticks",
                        "HTTP feedback batches are limited to 10000 total ticks",
                        json!({}),
                    ));
                }
                Ok(Reply::Json(self.project.feedback_batch(body)?))
            }
            ("POST", "/api/feedback") => {
                let body: crate::toolchain::feedback::FeedbackRequest = read_json(request)?;
                if body.scenario.ticks > 10000 {
                    return Err(CliError::new(
                        "invalid_ticks",
                        "HTTP feedback is limited to 10000 ticks",
                        json!({}),
                    ));
                }
                Ok(Reply::Json(self.project.feedback(body)?))
            }
            ("POST", "/api/why") => Ok(Reply::Json(
                self.project
                    .explain_recording(read_json_bounded(request, 8 * 1024 * 1024)?)?,
            )),
            ("POST", "/api/branch") => {
                let body: crate::branch::BranchRequest =
                    read_json_bounded(request, crate::branch::MAX_REQUEST_BYTES)?;
                body.validate(10_000)?;
                Ok(Reply::Json(self.project.branch(body)?))
            }
            ("POST", "/api/test-changed") => {
                #[derive(serde::Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Empty {}
                let _: Empty = read_json(request)?;
                Ok(Reply::Json(self.project.test_changed()?))
            }
            ("POST", "/api/loop") => Ok(Reply::Json(
                self.project.gameplay_loop(read_json(request)?)?,
            )),
            ("POST", "/api/explore") => Ok(Reply::Json(self.project.explore(read_json(request)?)?)),
            ("POST", "/api/scenario") => {
                let body: crate::scenario::ScenarioRequest = read_json(request)?;
                if body.ticks > 10000 {
                    return Err(CliError::new(
                        "tick_limit",
                        "HTTP scenarios are limited to 10000 ticks",
                        json!({"maximum":10000}),
                    ));
                }
                Ok(Reply::Json(self.project.scenario(body)?))
            }
            ("POST", "/api/asset-pipeline") => {
                let body: crate::asset_pipeline::AssetRequest =
                    read_json_bounded(request, crate::asset_pipeline::MAX_REQUEST_BYTES as u64)?;
                Ok(Reply::Json(self.project.asset_pipeline(body)?))
            }
            ("POST", "/api/platform") => {
                let body: crate::platform::PlatformRequest =
                    read_json_bounded(request, crate::platform::MAX_REQUEST_BYTES as u64)
                        .map_err(crate::platform::oversize)?;
                Ok(Reply::Json(self.project.platform(body)?))
            }
            ("POST", "/api/progress") => {
                let body: crate::progress::ProgressRequest =
                    read_json_bounded(request, crate::progress::MAX_REQUEST_BYTES as u64)?;
                if let crate::progress::ProgressRequest::Capture { ticks, .. }
                | crate::progress::ProgressRequest::Verify { ticks, .. } = &body
                    && *ticks > 10000
                {
                    return Err(CliError::new(
                        "tick_limit",
                        "HTTP progress experiments are limited to 10000 ticks",
                        json!({"maximum":10000}),
                    ));
                }
                Ok(Reply::Json(self.project.progress(body)?))
            }
            ("POST", "/api/profile") => {
                let body = read_json(request)?;
                Ok(Reply::Json(self.project.profile_input(body)?))
            }
            ("POST", "/api/script-check") => {
                let body: ScriptCheckBody =
                    read_json_bounded(request, MAX_SCRIPT_CHECK_REQUEST_BYTES)?;
                let effective_fuel = if body.source.is_some() {
                    Some(body.fuel_limit.unwrap_or(DEFAULT_HTTP_SCRIPT_CHECK_FUEL))
                } else {
                    body.fuel_limit
                };
                let mut checked = crate::script_check::check_project_script_with_all_scenes(
                    &self.project,
                    crate::script_check::ProjectScriptCheck {
                        file: None,
                        source: body.source.as_deref(),
                        scene: body.scene_path.as_deref(),
                        all_scenes: body.all_scenes,
                        dry_run_ticks: body.dry_run_ticks,
                        fuel_limit: effective_fuel,
                        params: body.params,
                    },
                )?;
                if let Some(obj) = checked.as_object_mut() {
                    if let Some(report_obj) = obj.get("report").and_then(Value::as_object).cloned()
                    {
                        for (key, val) in report_obj {
                            obj.entry(key).or_insert(val);
                        }
                    } else if let Some(passed) = obj.get("passed").cloned() {
                        obj.entry("valid".to_owned()).or_insert(passed);
                    }
                }
                Ok(Reply::Json(checked))
            }
            ("POST", "/api/simulate") => {
                let body: SimulateBody = read_json(request)?;
                if body.ticks > 10000 {
                    return Err(CliError::new(
                        "tick_limit",
                        "HTTP simulation is limited to 10000 ticks per request",
                        json!({"maximum":10000}),
                    ));
                }
                Ok(Reply::Json(self.project.simulate(
                    &body.path,
                    body.ticks,
                    body.seed,
                    body.inputs,
                )?))
            }
            ("POST", "/api/export") => {
                let mut body: ExportBody = read_json(request)?;
                let output = confined_path(self.project.root(), &body.output, true)?;
                if let Some(icon) = &body.options.icon {
                    body.options.icon = Some(confined_path(
                        self.project.root(),
                        &icon.to_string_lossy(),
                        false,
                    )?);
                }
                Ok(Reply::Json(self.project.export_with_options(
                    &body.path,
                    &self.web,
                    &output,
                    body.options,
                )?))
            }
            ("POST", "/api/assets/import") => {
                let content_type = request
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("Content-Type"))
                    .map(|h| h.value.as_str())
                    .unwrap_or("")
                    .split(';')
                    .next()
                    .unwrap_or("");
                if !matches!(
                    content_type,
                    "model/gltf-binary"
                        | "application/octet-stream"
                        | "image/png"
                        | "image/jpeg"
                        | "audio/wav"
                        | "audio/flac"
                        | "audio/mpeg"
                        | "audio/aac"
                        | "audio/ogg"
                        | "audio/opus"
                        | "audio/x-wav"
                        | "application/json"
                ) {
                    return Err(CliError::new(
                        "invalid_content_type",
                        "Asset import requires a supported GLB, image, WAV, material JSON, or octet-stream content type",
                        json!({}),
                    ));
                }
                let bytes = read_body(request, MAX_ASSET_BYTES)?;
                Ok(Reply::Json(self.project.import_asset(&bytes)?))
            }
            _ if method == Method::Get && path.starts_with("/api/visual-review/") => {
                let id = path.strip_prefix("/api/visual-review/").unwrap_or_default();
                Ok(Reply::Json(self.project.visual_review(id)?))
            }
            _ if method == Method::Get && path.starts_with("/api/visual/") => {
                let id = path.strip_prefix("/api/visual/").unwrap_or_default();
                Ok(Reply::Bytes("image/png", self.project.visual_frame(id)?))
            }
            _ if method == Method::Get && path.starts_with("/assets/") => {
                let name = path.strip_prefix("/assets/").unwrap_or("");
                let id = name.split_once('.').map(|(id, _)| id).unwrap_or(name);
                let (bytes, _, mime) = self.project.asset_bytes_with_format(id)?;
                Ok(Reply::Bytes(mime, bytes))
            }
            _ if method == Method::Get && !path.starts_with("/api/") => {
                let relative = if path == "/" {
                    "index.html"
                } else {
                    path.strip_prefix('/').unwrap_or(&path)
                };
                let selected_web = if crate::toolchain::has_manifest(self.project.root())
                    && !crate::scripted_runtime::is_scripted_project(self.project.root())
                {
                    crate::toolchain::selected_web(self.project.root())
                        .unwrap_or_else(|| self.web.clone())
                } else {
                    self.web.clone()
                };
                let file = confined_path(&selected_web, relative, false)?;
                if !file.is_file() {
                    return Err(CliError::new(
                        "route_not_found",
                        "Static file does not exist",
                        json!({}),
                    ));
                }
                Ok(Reply::Bytes(
                    mime_type(&file),
                    read_bounded(&file, MAX_STATIC_BYTES)?,
                ))
            }
            _ => Err(CliError::new(
                "route_not_found",
                "No route matches this method and path",
                json!({"method":method.as_str(),"path":path}),
            )),
        }
    }

    fn validate_origin(&self, request: &Request) -> Result<(), CliError> {
        validate_loopback_origin(request, self.address)
    }
}
