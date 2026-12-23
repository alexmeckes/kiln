//! Loopback HTTP adapter. Project semantics live in Project/SceneStore.
use crate::CliError;
use crate::project::{MAX_ASSET_BYTES, Project, confined_path};
use crate::store::{ApplyRequest, MAX_DOCUMENT_BYTES, read_bounded};
use crate::toolchain::operation_session::OperationSession;
use engine_runtime::InputFrame;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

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
                let selected_web = if crate::toolchain::has_manifest(self.project.root()) {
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
                    read_bounded(&file, 128 * 1024 * 1024)?,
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

pub(crate) fn validate_loopback_origin(
    request: &Request,
    address: SocketAddr,
) -> Result<(), CliError> {
    let port = address.port();
    let mut host: Option<&str> = None;
    let mut origin: Option<&str> = None;
    for header in request.headers() {
        if header.field.equiv("Host") {
            if host.is_some() {
                return Err(CliError::new(
                    "forbidden_host",
                    "Host must identify this loopback service",
                    json!({}),
                ));
            }
            host = Some(header.value.as_str());
        } else if header.field.equiv("Origin") {
            if origin.is_some() {
                return Err(CliError::new(
                    "forbidden_origin",
                    "Browser requests must come from this service's exact origin",
                    json!({}),
                ));
            }
            origin = Some(header.value.as_str());
        }
    }
    let Some(host) = host else {
        return Err(CliError::new(
            "forbidden_host",
            "Host must identify this loopback service",
            json!({}),
        ));
    };
    let valid_host = host
        .strip_prefix("127.0.0.1:")
        .or_else(|| host.strip_prefix("localhost:"))
        .is_some_and(|p| {
            (port == 0 && p == "0")
                || (!p.starts_with('0')
                    && !p.starts_with('+')
                    && p.parse::<u16>().ok() == Some(port))
        });
    if !valid_host {
        return Err(CliError::new(
            "forbidden_host",
            "Host must identify this loopback service",
            json!({}),
        ));
    }
    if origin.is_some_and(|value| value.strip_prefix("http://") != Some(host)) {
        return Err(CliError::new(
            "forbidden_origin",
            "Browser requests must come from this service's exact origin",
            json!({}),
        ));
    }
    Ok(())
}

enum Reply {
    Json(Value),
    Bytes(&'static str, Vec<u8>),
}
fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("static header")
}
fn read_body(request: &mut Request, maximum: u64) -> Result<Vec<u8>, CliError> {
    let length = request.body_length().ok_or_else(|| {
        CliError::new(
            "length_required",
            "Request bodies require Content-Length",
            json!({}),
        )
    })?;
    if length as u64 > maximum {
        return Err(CliError::new(
            "size_limit",
            "Request body exceeds its limit",
            json!({"maximum":maximum}),
        ));
    }
    let mut bytes = Vec::with_capacity(length.min(maximum as usize));
    request
        .as_reader()
        .take(maximum + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| CliError::new("request_body", e.to_string(), json!({})))?;
    if bytes.len() != length || bytes.len() as u64 > maximum {
        return Err(CliError::new(
            "request_body",
            "Request body length is incomplete or exceeds its bound",
            json!({}),
        ));
    }
    Ok(bytes)
}
fn read_json<T: serde::de::DeserializeOwned>(request: &mut Request) -> Result<T, CliError> {
    read_json_bounded(request, MAX_DOCUMENT_BYTES)
}
pub(crate) fn read_json_bounded<T: serde::de::DeserializeOwned>(
    request: &mut Request,
    maximum: u64,
) -> Result<T, CliError> {
    let bytes = read_json_body(request, maximum)?;
    let source = std::str::from_utf8(&bytes)
        .map_err(|e| CliError::new("invalid_request", e.to_string(), json!({})))?;
    let value = engine_model::parse_unique_json(source, maximum as usize)
        .map_err(|e| CliError::new("invalid_request", e, json!({})))?;
    serde_json::from_value(value)
        .map_err(|e| CliError::new("invalid_request", e.to_string(), json!({})))
}
fn read_json_body(request: &mut Request, maximum: u64) -> Result<Vec<u8>, CliError> {
    let content_type = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Content-Type"))
        .map(|h| h.value.as_str())
        .unwrap_or("");
    if content_type.split(';').next() != Some("application/json") {
        return Err(CliError::new(
            "invalid_content_type",
            "JSON requests require application/json",
            json!({}),
        ));
    }
    read_body(request, maximum)
}
fn query_bool(query: &str, name: &str) -> Result<Option<bool>, CliError> {
    let mut values = form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value);
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_none() {
        match first.as_ref() {
            "true" => return Ok(Some(true)),
            "false" => return Ok(Some(false)),
            _ => {}
        }
    }
    Err(CliError::new(
        "invalid_query",
        format!("{name} requires one true/false value"),
        json!({}),
    ))
}
fn query_optional_filter(query: &str, name: &str) -> Result<Option<String>, CliError> {
    let mut values = form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned());
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(CliError::new(
            "invalid_query",
            format!("{name} may be supplied at most once"),
            json!({}),
        ));
    }
    if first.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(first))
}
fn query_optional_string(query: &str, name: &str) -> Result<Option<String>, CliError> {
    let mut values = form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned());
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() || first.trim().is_empty() {
        return Err(CliError::new(
            "invalid_query",
            format!("{name} requires one non-empty value"),
            json!({}),
        ));
    }
    Ok(Some(first))
}
fn query_optional_usize(query: &str, name: &str) -> Result<Option<usize>, CliError> {
    let mut values = form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value);
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_none()
        && let Ok(parsed) = first.parse::<usize>()
    {
        return Ok(Some(parsed));
    }
    Err(CliError::new(
        "invalid_query",
        format!("{name} requires one unsigned integer value"),
        json!({}),
    ))
}
fn query_path(query: &str) -> Result<String, CliError> {
    let paths: Vec<_> = form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key == "path")
        .map(|(_, value)| value.into_owned())
        .collect();
    if paths.len() != 1 {
        Err(CliError::new(
            "invalid_query",
            "Supply exactly one path query parameter",
            json!({}),
        ))
    } else {
        Ok(paths[0].clone())
    }
}
fn query_entity_ids(query: &str) -> Result<Vec<String>, CliError> {
    let mut ids = Vec::new();
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        if key == "entity_ids" || key == "entity_id" {
            for part in value.split(',').filter(|s| !s.is_empty()) {
                ids.push(part.to_owned());
            }
        }
    }
    if ids.len() > 256 {
        return Err(CliError::new(
            "invalid_query",
            "entity_ids may list at most 256 entities",
            json!({"maximum": 256, "actual": ids.len()}),
        ));
    }
    Ok(ids)
}
pub(crate) fn mime_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "wasm" => "application/wasm",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    fn post_json(
        service: &ProjectService,
        path: &str,
        body: &str,
        origin: Option<&str>,
    ) -> (u16, Value) {
        let addr = service.address();
        let req_path = path.to_owned();
        let req_body = body.as_bytes().to_vec();
        let req_origin = origin
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("http://{addr}"));

        let client = std::thread::spawn(move || {
            let mut stream = TcpStream::connect(addr).expect("connect loopback service");
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let raw = format!(
                "POST {req_path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: {req_origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                req_body.len()
            );
            stream.write_all(raw.as_bytes()).unwrap();
            stream.write_all(&req_body).unwrap();
            let mut response = Vec::new();
            stream.read_to_end(&mut response).unwrap();
            response
        });

        assert!(
            service
                .serve_one(Duration::from_secs(3))
                .expect("serve HTTP request"),
            "expected service to handle one request"
        );
        let raw = client.join().expect("client thread");
        let text = String::from_utf8(raw).expect("UTF-8 HTTP response");
        let (head, body_str) = text.split_once("\r\n\r\n").expect("HTTP response split");
        let status = head
            .lines()
            .next()
            .expect("status line")
            .split_ascii_whitespace()
            .nth(1)
            .expect("status code")
            .parse::<u16>()
            .expect("numeric status code");
        let json_body: Value = serde_json::from_str(body_str).expect("JSON response body");
        (status, json_body)
    }

    fn create_test_service() -> (tempfile::TempDir, ProjectService) {
        let dir = tempfile::tempdir().unwrap();
        let project_root = dir.path().join("project");
        let scenes_dir = project_root.join("scenes");
        let web_dir = dir.path().join("web");
        std::fs::create_dir_all(&scenes_dir).unwrap();
        std::fs::create_dir_all(&web_dir).unwrap();
        std::fs::write(web_dir.join("index.html"), "<!doctype html>").unwrap();

        let scene = json!({
            "schema_version": 1,
            "id": "11111111-1111-4111-8111-111111111111",
            "label": "HTTP Script Check Scene",
            "entities": {
                "22222222-2222-4222-8222-222222222222": {
                    "label": "Beacon",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.script@1": {
                            "enabled": true,
                            "fuel_limit": 1024,
                            "source": "emit_signal(\"pulse\"); emit_event(\"beat\", tick()); play_cue(\"hum\");"
                        }
                    }
                }
            }
        });
        std::fs::write(
            scenes_dir.join("sample.scene.json"),
            serde_json::to_string_pretty(&scene).unwrap(),
        )
        .unwrap();

        let service = ProjectService::bind(&project_root, &web_dir, 0).unwrap();
        (dir, service)
    }

    #[test]
    fn http_script_check_valid_source_syntax_error_and_fuel_exhaustion() {
        let (_dir, service) = create_test_service();

        // 1. Valid inline source dry-run returns ScriptDryRunReport fields + envelope.
        let valid_body = serde_json::to_string(&json!({
            "source": "emit_event(\"ping\", tick()); emit_signal(\"ready\"); play_cue(\"chime\"); translate(0.5, 0.0, 0.0);",
            "dry_run_ticks": 5,
            "fuel_limit": 2048
        }))
        .unwrap();
        let (status, resp) = post_json(&service, "/api/script-check", &valid_body, None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        let result = &resp["result"];
        assert_eq!(result["valid"], true);
        assert_eq!(result["passed"], true);
        assert_eq!(result["mode"], "source");
        assert_eq!(result["ticks_run"], 5);
        assert!(result["max_tick_fuel"].as_u64().unwrap() > 0);
        assert_eq!(result["events"].as_array().unwrap().len(), 5);
        assert_eq!(result["signals"].as_array().unwrap().len(), 5);
        assert_eq!(result["cues"].as_array().unwrap().len(), 5);
        assert_eq!(result["report"]["valid"], true);

        // 2. Syntax error returns structured line/col diagnostics (`ok: true`, `valid: false`).
        let syntax_body = serde_json::to_string(&json!({
            "source": "let x = 1 +\n;"
        }))
        .unwrap();
        let (status, resp) = post_json(&service, "/api/script-check", &syntax_body, None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["valid"], false);
        assert_eq!(resp["result"]["passed"], false);
        let diag = resp["result"]["diagnostics"][0].as_str().unwrap_or("");
        assert!(
            diag.contains("2:1"),
            "expected line:col diagnostic (2:1), got: {diag}"
        );

        // 3. Fuel limit exhaustion produces a clean runtime diagnostic.
        let fuel_body = serde_json::to_string(&json!({
            "source": "while true { let x = 1; }",
            "dry_run_ticks": 1,
            "fuel_limit": 64
        }))
        .unwrap();
        let (status, resp) = post_json(&service, "/api/script-check", &fuel_body, None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["valid"], false);
        let fuel_diag = resp["result"]["diagnostics"][0].as_str().unwrap_or("");
        assert!(
            fuel_diag.to_ascii_lowercase().contains("fuel"),
            "expected fuel diagnostic, got: {fuel_diag}"
        );
    }

    #[test]
    fn http_script_check_validates_inputs_bounds_origin_and_scene_containment() {
        let (_dir, service) = create_test_service();

        // Missing source/scene_path -> 400.
        let (status, resp) = post_json(&service, "/api/script-check", "{}", None);
        assert_eq!(status, 400);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "invalid_arguments");

        // Unknown field -> 400.
        let (status, resp) = post_json(
            &service,
            "/api/script-check",
            r#"{"source":"let a = 1;","extra":true}"#,
            None,
        );
        assert_eq!(status, 400);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "invalid_request");

        // Out-of-bounds dry_run_ticks -> 400.
        let (status, resp) = post_json(
            &service,
            "/api/script-check",
            r#"{"source":"let a = 1;","dry_run_ticks":999}"#,
            None,
        );
        assert_eq!(status, 400);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "invalid_script_check_options");

        // Oversized payload (> 64 KiB) -> 413 size_limit.
        let huge = serde_json::to_string(&json!({
            "source": "a".repeat((MAX_SCRIPT_CHECK_REQUEST_BYTES as usize) + 1024)
        }))
        .unwrap();
        let (status, resp) = post_json(&service, "/api/script-check", &huge, None);
        assert_eq!(status, 413);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "size_limit");

        // Valid scene_path inside project -> 200 OK with scene script summary.
        let scene_body = serde_json::to_string(&json!({
            "scene_path": "scenes/sample.scene.json",
            "dry_run_ticks": 4
        }))
        .unwrap();
        let (status, resp) = post_json(&service, "/api/script-check", &scene_body, None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["valid"], true);
        assert_eq!(resp["result"]["mode"], "scene");
        assert_eq!(resp["result"]["scripts_checked"], 1);
        assert_eq!(resp["result"]["scripts"].as_array().unwrap().len(), 1);

        // Path traversal in scene_path -> 403 path_outside_project.
        let traversal = serde_json::to_string(&json!({
            "scene_path": "../web/index.html"
        }))
        .unwrap();
        let (status, resp) = post_json(&service, "/api/script-check", &traversal, None);
        assert_eq!(status, 403);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "path_outside_project");

        // Cross-origin request -> 403 forbidden_origin.
        let (status, resp) = post_json(
            &service,
            "/api/script-check",
            r#"{"source":"let a = 1;"}"#,
            Some("http://evil.example"),
        );
        assert_eq!(status, 403);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "forbidden_origin");

        // Whole-project all_scenes -> 200 OK with aggregated scene results.
        let (status, resp) = post_json(
            &service,
            "/api/script-check",
            r#"{"all_scenes":true,"dry_run_ticks":5}"#,
            None,
        );
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["mode"], "all_scenes");
        assert_eq!(resp["result"]["ok"], true);
        assert_eq!(resp["result"]["valid"], true);
        assert_eq!(resp["result"]["scenes_checked"], 1);
        assert_eq!(resp["result"]["total_scripts"], 1);
        assert_eq!(resp["result"]["passed_scripts"], 1);
        assert_eq!(resp["result"]["failed_scripts"], 0);

        // Conflicting all_scenes + source or scene/scene_path -> 400 invalid_arguments.
        for conflict_body in [
            r#"{"all_scenes":true,"source":"let a = 1;"}"#,
            r#"{"all_scenes":true,"scene":"scenes/sample.scene.json"}"#,
            r#"{"all_scenes":true,"scene_path":"scenes/sample.scene.json"}"#,
        ] {
            let (status, resp) = post_json(&service, "/api/script-check", conflict_body, None);
            assert_eq!(status, 400);
            assert_eq!(resp["ok"], false);
            assert_eq!(resp["error"]["code"], "invalid_arguments");
        }
    }

    fn get_json(service: &ProjectService, path: &str, origin: Option<&str>) -> (u16, Value) {
        let addr = service.address();
        let req_path = path.to_owned();
        let origin_header = origin
            .map(|o| format!("Origin: {o}\r\n"))
            .unwrap_or_default();

        let client = std::thread::spawn(move || {
            let mut stream = TcpStream::connect(addr).expect("connect loopback service");
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let raw = format!(
                "GET {req_path} HTTP/1.1\r\nHost: {addr}\r\n{origin_header}Connection: close\r\n\r\n"
            );
            stream.write_all(raw.as_bytes()).unwrap();
            let mut response = Vec::new();
            stream.read_to_end(&mut response).unwrap();
            response
        });

        assert!(
            service
                .serve_one(Duration::from_secs(3))
                .expect("serve_one")
        );
        let raw = client.join().expect("client thread");
        let text = String::from_utf8(raw).expect("utf8 http response");
        let (head, body) = text.split_once("\r\n\r\n").expect("http header/body split");
        let status: u16 = head
            .lines()
            .next()
            .expect("status line")
            .split_whitespace()
            .nth(1)
            .expect("status code")
            .parse()
            .expect("u16 status");
        let decoded_body = if head
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
        {
            let mut out = String::new();
            let mut rest = body;
            while let Some((size_line, after_size)) = rest.split_once("\r\n") {
                let hex = size_line.split(';').next().unwrap_or("").trim();
                let len = usize::from_str_radix(hex, 16).expect("chunk size");
                if len == 0 {
                    break;
                }
                out.push_str(&after_size[..len]);
                rest = &after_size[len + 2..];
            }
            out
        } else {
            body.to_owned()
        };
        let json: Value = serde_json::from_str(&decoded_body).expect("json body");
        (status, json)
    }

    #[test]
    fn http_perf_audit_reports_optimal_suboptimal_and_rejects_cross_origin() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        let service = ProjectService::bind(dir.path(), &web, 0).unwrap();

        // 1. Suboptimal project (no Cargo.toml or engine.toml) -> 200 OK with 3 advisories.
        let (status, resp) = get_json(&service, "/api/perf-audit", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["status"], "advisory");
        assert_eq!(resp["result"]["advisory_count"], 3);
        let ids: Vec<&str> = resp["result"]["checks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            vec![
                "desktop_release_profile",
                "wasm_release_profile",
                "physics_solver_stripping"
            ]
        );

        // 2. Optimal Cargo.toml & engine.toml -> 200 OK with status "ok" and 0 advisories.
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = []\n\n[profile.release]\nopt-level = 3\nlto = \"thin\"\ncodegen-units = 1\nstrip = \"debuginfo\"\n\n[profile.wasm-release]\ninherits = \"release\"\nopt-level = \"s\"\nlto = true\ncodegen-units = 1\nstrip = \"symbols\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"Optimal\"\nentry_scene = \"main.scene.json\"\ngame_crate = \"game\"\nengine_path = \".\"\n\n[build]\nphysics2d = false\nphysics3d = true\n",
        )
        .unwrap();
        let (status, resp) = get_json(&service, "/api/perf-audit", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["status"], "ok");
        assert_eq!(resp["result"]["advisory_count"], 0);

        // 3. Cross-origin Origin header -> 403 forbidden_origin.
        let (status, resp) = get_json(&service, "/api/perf-audit", Some("http://evil.example"));
        assert_eq!(status, 403);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "forbidden_origin");
    }

    #[test]
    fn http_context_supports_default_max_entities_scene_override_and_rejects_bad_requests() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::create_dir_all(dir.path().join("scenes")).unwrap();
        std::fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"HttpContext\"\nentry_scene = \"scenes/main.scene.json\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("scenes/main.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "e1": { "label": "One", "components": { "engine.transform3d@1": {} } },
                    "e2": { "label": "Two", "components": { "engine.script@1": { "source": "tick();" } } },
                    "e3": { "label": "Three", "components": { "engine.transform3d@1": {} } }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("scenes/alt.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "a1": { "label": "AltOne", "components": { "engine.script@1": { "source": "tick();" } } },
                    "a2": { "label": "AltTwo", "components": { "engine.transform3d@1": {} } }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let service = ProjectService::bind(dir.path(), &web, 0).unwrap();

        // 1. Default entry scene.
        let (status, resp) = get_json(&service, "/api/context", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["project"]["name"], "HttpContext");
        assert_eq!(
            resp["result"]["project"]["scenes"],
            json!(["scenes/alt.scene.json", "scenes/main.scene.json"])
        );
        assert_eq!(resp["result"]["project"]["scenes_truncated"], false);
        assert_eq!(
            resp["result"]["entry_scene"]["path"],
            "scenes/main.scene.json"
        );
        assert_eq!(resp["result"]["entry_scene"]["entity_count"], 3);
        assert_eq!(resp["result"]["entry_scene"]["script_entity_count"], 1);
        assert_eq!(resp["result"]["entry_scene"]["truncated"], false);

        // 2. Bounded via ?max_entities=2.
        let (status, resp) = get_json(&service, "/api/context?max_entities=2", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["entry_scene"]["truncated"], true);
        assert_eq!(
            resp["result"]["entry_scene"]["entities"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        // 3. Valid percent-encoded ?scene= override with ?max_entities=1.
        let (status, resp) = get_json(
            &service,
            "/api/context?scene=scenes%2Falt.scene.json&max_entities=1",
            None,
        );
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(
            resp["result"]["entry_scene"]["path"],
            "scenes/alt.scene.json"
        );
        assert_eq!(resp["result"]["entry_scene"]["entity_count"], 2);
        assert_eq!(resp["result"]["entry_scene"]["truncated"], true);
        assert_eq!(resp["result"]["entry_scene"]["entities"][0]["id"], "a1");

        // 4. Traversal rejection -> 403 path_outside_project.
        let (status, resp) = get_json(&service, "/api/context?scene=..%2Foutside.scene.json", None);
        assert_eq!(status, 403);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "path_outside_project");

        // 5. Missing scene -> 404 context_scene_not_found.
        let (status, resp) = get_json(
            &service,
            "/api/context?scene=scenes%2Fmissing.scene.json",
            None,
        );
        assert_eq!(status, 404);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "context_scene_not_found");

        // 6. Invalid max_entities bounds & syntax -> 400.
        let (status, resp) = get_json(&service, "/api/context?max_entities=0", None);
        assert_eq!(status, 400);
        assert_eq!(resp["error"]["code"], "invalid_context_options");

        let (status, resp) = get_json(&service, "/api/context?max_entities=abc", None);
        assert_eq!(status, 400);
        assert_eq!(resp["error"]["code"], "invalid_query");

        // 7. Cross-origin Origin header -> 403 forbidden_origin.
        let (status, resp) = get_json(&service, "/api/context", Some("http://evil.example"));
        assert_eq!(status, 403);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "forbidden_origin");
    }

    #[test]
    fn http_find_searches_across_scenes_and_enforces_bounds_and_confinement() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::create_dir_all(dir.path().join("scenes")).unwrap();
        std::fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"HttpFind\"\nentry_scene = \"scenes/main.scene.json\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("scenes/main.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "e1": { "label": "Alpha Guard", "components": { "engine.script@1": { "source": "tick();" } } },
                    "e2": { "label": "Main Floor", "components": { "engine.transform3d@1": {} } }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("scenes/boss.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "b1": { "label": "Boss Guard", "components": { "engine.script@1": { "source": "tick();" }, "engine.light@1": {} } }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let service = ProjectService::bind(dir.path(), &web, 0).unwrap();

        // 1. Component filter across scenes (`engine.script%401`).
        let (status, resp) = get_json(&service, "/api/find?component=engine.script%401", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["scenes_scanned"], 2);
        assert_eq!(resp["result"]["total_matches"], 2);
        assert_eq!(resp["result"]["truncated"], false);
        assert_eq!(resp["result"]["matches"][0]["id"], "b1");
        assert_eq!(resp["result"]["matches"][1]["id"], "e1");

        // 2. Label filter + limit=1 truncation.
        let (status, resp) = get_json(&service, "/api/find?label=guard&limit=1", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["total_matches"], 2);
        assert_eq!(resp["result"]["truncated"], true);
        assert_eq!(resp["result"]["matches"].as_array().unwrap().len(), 1);

        // 3. Traversal -> 403 path_outside_project.
        let (status, resp) = get_json(&service, "/api/find?scene=..%2Foutside.scene.json", None);
        assert_eq!(status, 403);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "path_outside_project");

        // 4. Missing scene -> 404 find_scene_not_found.
        let (status, resp) = get_json(
            &service,
            "/api/find?scene=scenes%2Fmissing.scene.json",
            None,
        );
        assert_eq!(status, 404);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "find_scene_not_found");

        // 5. Invalid limit -> 400.
        let (status, resp) = get_json(&service, "/api/find?limit=0", None);
        assert_eq!(status, 400);
        assert_eq!(resp["error"]["code"], "invalid_find_options");

        let (status, resp) = get_json(&service, "/api/find?limit=abc", None);
        assert_eq!(status, 400);
        assert_eq!(resp["error"]["code"], "invalid_query");

        // 6. Cross-origin Origin header -> 403 forbidden_origin.
        let (status, resp) = get_json(&service, "/api/find", Some("http://evil.example"));
        assert_eq!(status, 403);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "forbidden_origin");
    }

    #[test]
    fn http_asset_audit_reports_sizes_missing_orphans_and_rejects_bad_requests() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::create_dir_all(dir.path().join("scenes")).unwrap();
        std::fs::create_dir_all(dir.path().join("assets")).unwrap();

        let id_used = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let id_orphan = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let id_missing = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

        std::fs::write(
            dir.path().join(format!("assets/{id_used}.glb")),
            vec![0u8; 300],
        )
        .unwrap();
        std::fs::write(
            dir.path().join(format!("assets/{id_orphan}.wav")),
            vec![1u8; 100],
        )
        .unwrap();
        std::fs::write(
            dir.path().join("scenes/main.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "e1": { "label": "Mesh", "components": { "engine.mesh@1": { "asset": id_used } } },
                    "e2": { "label": "Missing", "components": { "engine.mesh@1": { "asset": id_missing } } }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let service = ProjectService::bind(dir.path(), &web, 0).unwrap();

        // 1. Default GET /api/asset-audit.
        let (status, resp) = get_json(&service, "/api/asset-audit", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["status"], "missing_assets");
        assert_eq!(resp["result"]["assets_scanned"], 2);
        assert_eq!(resp["result"]["total_asset_bytes"], 400);
        assert_eq!(resp["result"]["missing_count"], 1);
        assert_eq!(resp["result"]["orphan_count"], 1);
        assert_eq!(resp["result"]["orphan_bytes"], 100);

        // 2. Bounded via ?top=1.
        let (status, resp) = get_json(&service, "/api/asset-audit?top=1", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(
            resp["result"]["largest_assets"].as_array().unwrap().len(),
            1
        );
        assert_eq!(resp["result"]["largest_assets"][0]["bytes"], 300);

        // 3. Invalid ?top=0 and non-integer ?top=abc -> 400.
        let (status, resp) = get_json(&service, "/api/asset-audit?top=0", None);
        assert_eq!(status, 400);
        assert_eq!(resp["error"]["code"], "invalid_asset_audit_options");

        let (status, resp) = get_json(&service, "/api/asset-audit?top=abc", None);
        assert_eq!(status, 400);
        assert_eq!(resp["error"]["code"], "invalid_query");

        // 4. Cross-origin Origin header -> 403 forbidden_origin.
        let (status, resp) = get_json(&service, "/api/asset-audit", Some("http://evil.example"));
        assert_eq!(status, 403);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "forbidden_origin");
    }

    #[test]
    fn http_health_returns_unified_verdict_and_rejects_bad_requests() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::create_dir_all(dir.path().join("scenes")).unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = []\n\n[profile.release]\nopt-level = 3\nlto = \"thin\"\ncodegen-units = 1\nstrip = \"debuginfo\"\n\n[profile.wasm-release]\ninherits = \"release\"\nopt-level = \"s\"\nlto = true\ncodegen-units = 1\nstrip = \"symbols\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"HttpHealth\"\nentry_scene = \"scenes/main.scene.json\"\ngame_crate = \"game\"\nengine_path = \".\"\n\n[build]\nphysics2d = false\nphysics3d = true\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("scenes/main.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "id": "d4100000-0000-4000-8000-000000000001",
                "label": "Main",
                "entities": {
                    "d4100000-0000-4000-8000-000000000002": {
                        "label": "Tick",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": {"translation":[0.0,0.0,0.0],"rotation":[0.0,0.0,0.0,1.0],"scale":[1.0,1.0,1.0]},
                            "engine.script@1": { "enabled": true, "source": "let t = tick();", "fuel_limit": 256 }
                        }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let service = ProjectService::bind(dir.path(), &web, 0).unwrap();

        // 1. Default GET /api/health -> 200 OK with status "ok".
        let (status, resp) = get_json(&service, "/api/health", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["passed"], true);
        assert_eq!(resp["result"]["status"], "ok");
        assert_eq!(resp["result"]["scripts"]["dry_run_ticks"], 10);
        assert_eq!(resp["result"]["scripts"]["total_scripts"], 1);

        // 2. Explicit ?dry_run_ticks=5 -> 200 OK.
        let (status, resp) = get_json(&service, "/api/health?dry_run_ticks=5", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["scripts"]["dry_run_ticks"], 5);

        // 3. Out-of-bounds ?dry_run_ticks=999 -> 400 invalid_health_options.
        let (status, resp) = get_json(&service, "/api/health?dry_run_ticks=999", None);
        assert_eq!(status, 400);
        assert_eq!(resp["error"]["code"], "invalid_health_options");

        // 4. Non-integer ?dry_run_ticks=abc -> 400 invalid_query.
        let (status, resp) = get_json(&service, "/api/health?dry_run_ticks=abc", None);
        assert_eq!(status, 400);
        assert_eq!(resp["error"]["code"], "invalid_query");

        // 5. Cross-origin Origin header -> 403 forbidden_origin.
        let (status, resp) = get_json(&service, "/api/health", Some("http://evil.example"));
        assert_eq!(status, 403);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "forbidden_origin");
    }

    #[test]
    fn http_scene_tree_returns_hierarchy_and_enforces_bounds_and_confinement() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::create_dir_all(dir.path().join("scenes")).unwrap();
        std::fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"HttpTree\"\nentry_scene = \"scenes/main.scene.json\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("scenes/main.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "e1": { "label": "Root", "parent": null, "components": { "engine.rig@1": {} } },
                    "e2": { "label": "Child", "parent": "e1", "components": { "engine.joint@1": {} } },
                    "e3": { "label": "Leaf", "parent": "e2", "components": { "engine.light@1": {} } }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let service = ProjectService::bind(dir.path(), &web, 0).unwrap();

        // 1. Default GET /api/scene-tree.
        let (status, resp) = get_json(&service, "/api/scene-tree", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["scene"], "scenes/main.scene.json");
        assert_eq!(resp["result"]["entity_count"], 3);
        assert_eq!(resp["result"]["root_count"], 1);
        assert_eq!(resp["result"]["max_depth_seen"], 3);
        assert_eq!(resp["result"]["truncated"], false);
        assert_eq!(resp["result"]["summary"]["lights"], 1);

        // 2. Bounded via ?scene=...&max_depth=2&max_nodes=5.
        let (status, resp) = get_json(
            &service,
            "/api/scene-tree?scene=scenes%2Fmain.scene.json&max_depth=2&max_nodes=5",
            None,
        );
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["truncated"], true);
        assert_eq!(
            resp["result"]["roots"][0]["children"][0]["children"],
            json!([])
        );

        // 3. Traversal -> 403 path_outside_project.
        let (status, resp) = get_json(
            &service,
            "/api/scene-tree?scene=..%2Foutside.scene.json",
            None,
        );
        assert_eq!(status, 403);
        assert_eq!(resp["error"]["code"], "path_outside_project");

        // 4. Missing scene -> 404 scene_tree_not_found.
        let (status, resp) = get_json(
            &service,
            "/api/scene-tree?scene=scenes%2Fmissing.scene.json",
            None,
        );
        assert_eq!(status, 404);
        assert_eq!(resp["error"]["code"], "scene_tree_not_found");

        // 5. Invalid bounds -> 400.
        let (status, resp) = get_json(&service, "/api/scene-tree?max_depth=0", None);
        assert_eq!(status, 400);
        assert_eq!(resp["error"]["code"], "invalid_scene_tree_options");

        let (status, resp) = get_json(&service, "/api/scene-tree?max_nodes=abc", None);
        assert_eq!(status, 400);
        assert_eq!(resp["error"]["code"], "invalid_query");

        // 6. Cross-origin Origin header -> 403 forbidden_origin.
        let (status, resp) = get_json(&service, "/api/scene-tree", Some("http://evil.example"));
        assert_eq!(status, 403);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "forbidden_origin");
    }

    #[test]
    fn http_budget_audits_scenes_and_enforces_confinement_and_origin() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::create_dir_all(dir.path().join("scenes")).unwrap();
        std::fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"HttpBudget\"\nentry_scene = \"scenes/main.scene.json\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("scenes/main.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "e1": { "label": "Lamp", "components": { "engine.light@1": { "kind": "spot", "cast_shadows": true } } }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("scenes/heavy.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "p1": { "label": "P1", "components": { "engine.light@1": { "kind": "point", "cast_shadows": true } } },
                    "p2": { "label": "P2", "components": { "engine.light@1": { "kind": "point", "cast_shadows": true } } },
                    "p3": { "label": "P3", "components": { "engine.light@1": { "kind": "point", "cast_shadows": true } } }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let service = ProjectService::bind(dir.path(), &web, 0).unwrap();

        // 1. Whole-project GET /api/budget -> 200 OK with exceeded status from heavy.scene.json.
        let (status, resp) = get_json(&service, "/api/budget", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["scenes_scanned"], 2);
        assert_eq!(resp["result"]["passed"], false);
        assert_eq!(resp["result"]["status"], "exceeded");
        assert_eq!(resp["result"]["exceeded_count"], 1);

        // 2. Single-scene ?scene=scenes%2Fmain.scene.json -> status "ok".
        let (status, resp) = get_json(&service, "/api/budget?scene=scenes%2Fmain.scene.json", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["passed"], true);
        assert_eq!(resp["result"]["status"], "ok");

        // 3. Traversal -> 403 path_outside_project.
        let (status, resp) = get_json(&service, "/api/budget?scene=..%2Foutside.scene.json", None);
        assert_eq!(status, 403);
        assert_eq!(resp["error"]["code"], "path_outside_project");

        // 4. Missing scene -> 404 budget_scene_not_found.
        let (status, resp) = get_json(
            &service,
            "/api/budget?scene=scenes%2Fmissing.scene.json",
            None,
        );
        assert_eq!(status, 404);
        assert_eq!(resp["error"]["code"], "budget_scene_not_found");

        // 5. Cross-origin Origin header -> 403 forbidden_origin.
        let (status, resp) = get_json(&service, "/api/budget", Some("http://evil.example"));
        assert_eq!(status, 403);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "forbidden_origin");
    }

    #[test]
    fn http_schema_lists_filters_looks_up_suggests_404_and_enforces_origin() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        let service = ProjectService::bind(dir.path(), &web, 0).unwrap();

        // 1. Bare GET /api/schema -> 200 OK with component catalog + legacy Studio fields preserved.
        let (status, resp) = get_json(&service, "/api/schema", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["mode"], "list");
        let components = resp["result"]["components"].as_array().unwrap();
        assert!(components.iter().any(|c| c["kind"] == "engine.material@1"));
        assert!(components.iter().any(|c| c["kind"] == "engine.script@1"));
        assert!(resp["result"]["authoring"]["operations"].is_array());
        assert!(resp["result"]["schema"]["components"].is_object());

        // 2. Filtered GET /api/schema?filter=light -> 200 OK.
        let (status, resp) = get_json(&service, "/api/schema?filter=light", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["mode"], "list");
        assert_eq!(resp["result"]["filter"], "light");
        let filtered = resp["result"]["components"].as_array().unwrap();
        assert!(filtered.iter().any(|c| c["kind"] == "engine.light@1"));
        assert!(!filtered.iter().any(|c| c["kind"] == "engine.material@1"));

        // 3. Exact lookup GET /api/schema?component=engine.material%401 -> 200 OK with live fields.
        let (status, resp) = get_json(&service, "/api/schema?component=engine.material%401", None);
        assert_eq!(status, 200);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["mode"], "component");
        assert_eq!(resp["result"]["kind"], "engine.material@1");
        let fields = resp["result"]["schema"]["fields"].as_object().unwrap();
        assert!(fields.contains_key("clearcoat"));
        assert!(fields.contains_key("sheen"));
        assert!(fields.contains_key("rim"));

        // 4. Unknown component typo -> 404 unknown_component_schema with suggestions.
        let (status, resp) = get_json(&service, "/api/schema?component=engine.materail%401", None);
        assert_eq!(status, 404);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "unknown_component_schema");
        assert_eq!(
            resp["error"]["details"]["suggestions"][0],
            "engine.material@1"
        );

        // 5. Invalid query parameters -> 400.
        let (status, resp) = get_json(&service, "/api/schema?component=", None);
        assert_eq!(status, 400);
        assert_eq!(resp["error"]["code"], "invalid_query");

        let (status, resp) = get_json(&service, "/api/schema?unknown=1", None);
        assert_eq!(status, 400);
        assert_eq!(resp["error"]["code"], "invalid_query");

        let (status, resp) = get_json(
            &service,
            "/api/schema?component=engine.light%401&filter=light",
            None,
        );
        assert_eq!(status, 400);
        assert_eq!(resp["error"]["code"], "invalid_schema_query");

        // 6. Cross-origin Origin header -> 403 forbidden_origin.
        let (status, resp) = get_json(&service, "/api/schema", Some("http://evil.example"));
        assert_eq!(status, 403);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "forbidden_origin");
    }

    #[test]
    fn http_perf_fix_previews_applies_is_idempotent_and_enforces_origin() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        let original =
            "# Custom comment\n[workspace]\nmembers = []\n\n[profile.release]\nopt-level = \"s\"\n";
        std::fs::write(dir.path().join("Cargo.toml"), original).unwrap();
        std::fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"HttpPerfFix\"\nentry_scene = \"scenes/main.scene.json\"\n\n[build]\nphysics2d = false\nphysics3d = true\n",
        )
        .unwrap();
        let service = ProjectService::bind(dir.path(), &web, 0).unwrap();

        // 1. Dry-run previews changes without mutating Cargo.toml on disk.
        let (status, dry) = post_json(&service, "/api/perf-fix", r#"{"dry_run":true}"#, None);
        assert_eq!(status, 200);
        assert_eq!(dry["ok"], true);
        assert_eq!(dry["result"]["dry_run"], true);
        assert_eq!(dry["result"]["changed"], true);
        assert_eq!(dry["result"]["after"]["advisory_count"], 0);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("Cargo.toml")).unwrap(),
            original
        );

        // 2. Apply with default empty object writes Cargo.toml and clears advisories.
        let (status, applied) = post_json(&service, "/api/perf-fix", "{}", None);
        assert_eq!(status, 200);
        assert_eq!(applied["ok"], true);
        assert_eq!(applied["result"]["dry_run"], false);
        assert_eq!(applied["result"]["changed"], true);
        assert_eq!(applied["result"]["after"]["advisory_count"], 0);
        let disk = std::fs::read_to_string(dir.path().join("Cargo.toml")).unwrap();
        assert!(disk.contains("# Custom comment"));
        assert!(disk.contains("[profile.wasm-release]"));

        // 3. Second apply is idempotent (changed == false).
        let (status, second) = post_json(&service, "/api/perf-fix", r#"{"dry_run":false}"#, None);
        assert_eq!(status, 200);
        assert_eq!(second["result"]["changed"], false);

        // 4. Unknown body field -> 400.
        let (status, bad) = post_json(&service, "/api/perf-fix", r#"{"bogus":1}"#, None);
        assert_eq!(status, 400);
        assert_eq!(bad["ok"], false);

        // 5. Cross-origin Origin header -> 403 forbidden_origin.
        let (status, cross) = post_json(
            &service,
            "/api/perf-fix",
            r#"{"dry_run":true}"#,
            Some("http://evil.example"),
        );
        assert_eq!(status, 403);
        assert_eq!(cross["ok"], false);
        assert_eq!(cross["error"]["code"], "forbidden_origin");
    }
}
