use super::args::{CacheAction, Cli, Command};
use super::dispatch_scene::execute_scene;
use super::replay_release::run_replay_release;
use super::support::{
    read_request_bytes, read_request_bytes_for_project, request_deserialization_error, suggest_why,
};
use crate::{
    CliError, asset_audit, asset_cook, asset_pipeline, bitmap_font, budget, changes,
    cloud_progress, collab, context, debug, discovery, export, find, health, image_diff, mcp,
    network, perf_fix, platform, play, profile, progress, project, query, scenario, scene_diff,
    scene_tree, schema, script_check, serialization_error, service,
    store::{self, MAX_DOCUMENT_BYTES, catalog_revision},
    texture_cli, toolchain, transaction, validate_scenes, verification, verify_package, world,
};
use serde_json::{Value, json};
use std::path::Path;

fn select_evidence(request: &mut scenario::ScenarioRequest, compact: bool) {
    if compact {
        request
            .response
            .get_or_insert(scenario::ScenarioResponse::Compact { paths: vec![] });
    }
}

pub fn execute(cli: Cli) -> Result<Value, CliError> {
    // Inspect can route through an inferred project, an explicit one or a loose
    // file. Enforce the same bound before choosing the route.
    if let Command::Inspect { entity_ids, .. } = &cli.command
        && entity_ids.len() > 256
    {
        return Err(CliError::new(
            "invalid_arguments",
            "entity-id may list at most 256 entities",
            json!({"maximum": 256, "actual": entity_ids.len()}),
        ));
    }
    if let Some(result) = toolchain::dispatch_cli(&cli) {
        return result;
    }
    match cli.command {
        Command::UiBitmapFont(args) => bitmap_font::prepare(args),
        Command::AssetImport { project, path } => {
            project::Project::open(&project)?.import_asset_path(&path)
        }
        Command::Assets { project, action } => match action {
            None => Ok(json!({"assets": project::Project::open(&project)?.assets()?})),
            Some(asset_cook::AssetsAction::Cook(mut args)) => {
                if args.project == Path::new(".") && project != Path::new(".") {
                    args.project = project;
                }
                asset_cook::cook_project(&args)
            }
        },
        Command::Texture { action } => texture_cli::run(action),
        Command::Cache { action } => match action {
            CacheAction::Status {
                project,
                include_sdk_target,
                compact: _,
            } => toolchain::cache_gc::status(&toolchain::cache_gc::CacheStatusOptions {
                project,
                include_sdk_target,
            }),
            CacheAction::Prune {
                project,
                days,
                keep_builds,
                keep_evidence,
                max_gb,
                shared,
                include_sdk_target,
                dry_run,
                compact: _,
            } => toolchain::cache_gc::prune(&toolchain::cache_gc::CachePruneOptions {
                project,
                days,
                keep_builds,
                keep_evidence,
                max_gb,
                shared,
                include_sdk_target,
                dry_run,
            }),
            CacheAction::Clean {
                project,
                shared,
                evidence,
                all,
                sdk_target,
                dry_run,
                compact: _,
            } => {
                let explicit_only_other = !all && (shared || evidence || sdk_target);
                toolchain::cache_gc::clean(&toolchain::cache_gc::CacheCleanOptions {
                    project,
                    project_caches: all || !explicit_only_other,
                    shared: all || shared,
                    evidence: all || evidence,
                    sdk_target,
                    dry_run,
                })
            }
        },
        Command::Verify(args) => verification::run(args),
        Command::ReplayRelease(args) => run_replay_release(
            &args.project,
            args.output.as_deref(),
            args.gzip_snapshots,
            &args.node,
        ),
        Command::VerifyPackage(args) => verify_package::verify_with_options(
            &args.package,
            args.expect_channel,
            args.target,
            verify_package::SteamVerifyOptions {
                require_steam: args.require_steam,
                expected_app_id: args.steam_appid,
            },
        ),
        Command::AndroidGradleWarmup => export::android_gradle_warmup(),
        Command::Doctor { project, options } => project::Project::open(&project)?.doctor(options),
        Command::TestSuite {
            project,
            with_build,
            compact: _,
        } => {
            let project = project::Project::open(&project)?;
            let mut suite = project.verification_suite()?;
            if with_build {
                suite["build"] = toolchain::status(project.root())?;
            }
            Ok(suite)
        }
        Command::Change { project, request } => project::Project::open(&project)?.change(
            changes::ChangeRequest::from_json(&read_request_bytes_for_project(
                &project,
                &request,
                changes::MAX_REQUEST_BYTES as u64,
            )?)?,
        ),
        Command::Discover {
            project,
            request,
            kind,
            search,
            name,
            ..
        } => {
            let query = if let Some(file) = request {
                discovery::DiscoveryRequest::from_json(&read_request_bytes_for_project(
                    &project,
                    &file,
                    discovery::MAX_REQUEST_BYTES as u64,
                )?)?
            } else if let Some(name) = name {
                discovery::DiscoveryRequest::Get {
                    kind: kind.unwrap_or(discovery::DiscoveryKind::Operation),
                    name,
                    pointer: String::new(),
                    catalog_revision: None,
                    include_metadata: Some(false),
                }
            } else {
                discovery::DiscoveryRequest::List {
                    kind,
                    search,
                    limit: 25,
                    cursor: None,
                    include_metadata: Some(false),
                }
            };
            project::Project::open(&project)?.discover(query)
        }
        Command::NativeAuthoring { project, request } => project::Project::open(&project)?
            .native_authoring(
                toolchain::native_authoring::NativeAuthoringRequest::from_json(
                    &read_request_bytes(
                        &request,
                        toolchain::native_authoring::MAX_REQUEST_BYTES as u64,
                    )?,
                )?,
            ),
        Command::NativeAuthoringWorker { .. } => Err(CliError::new(
            "native_authoring_protocol",
            "Native authoring workers require a supervised parent-watch channel",
            json!({}),
        )),
        Command::Query { project, request } => {
            project::Project::open(&project)?.query(query::QueryRequest::from_json(
                &read_request_bytes(&request, query::MAX_REQUEST_BYTES as u64)?,
            )?)
        }
        Command::Transact { project, request } => {
            let request =
                serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                    .map_err(|error| {
                        request_deserialization_error(
                            "invalid_transaction_request",
                            "transact",
                            error,
                        )
                    })?;
            project::Project::open(&project)?.transaction(request)
        }
        Command::Debug { project, request } => {
            let request =
                serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                    .map_err(|e| {
                        request_deserialization_error("invalid_debug_request", "debug", e)
                    })?;
            project::Project::open(&project)?.debug(request)
        }
        Command::DebugWorker { parent_watch } => {
            if parent_watch {
                debug::worker::run_stdio_with_parent_watch()
            } else {
                debug::worker::run_stdio()
            }
        }
        Command::ChangeJobWorker {
            project,
            job_id,
            generation,
        } => changes::run_job_worker(&project, &job_id, generation),
        Command::UiLayout { project, request } => {
            let request =
                serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                    .map_err(|e| {
                        request_deserialization_error("invalid_ui_request", "ui-layout", e)
                    })?;
            project::Project::open(&project)?.ui_layout(request)
        }
        Command::UiLayoutBatch { project, request } => {
            let request = serde_json::from_slice(&read_request_bytes(&request, 64 * 1024)?)
                .map_err(|e| {
                    request_deserialization_error("invalid_ui_request", "ui-layout-batch", e)
                })?;
            project::Project::open(&project)?.ui_layout_batch(request)
        }
        Command::Schema {
            component,
            filter,
            full,
            compact: _,
        } => {
            if full {
                if component.is_some() || filter.is_some() {
                    return Err(CliError::new(
                        "invalid_schema_query",
                        "--full cannot be combined with --component or --filter",
                        json!({}),
                    ));
                }
                schema::full_schema()
            } else {
                schema::query_component_schema(component.as_deref(), filter.as_deref())
            }
        }
        Command::Capabilities => {
            let mut value = json!({
            "protocol_version": "1.0",
            "doctor":{"command":"engine doctor --project ROOT --target web","scope":"read-only static authored-scene and target prerequisite checks; no builds/startup/devices","success":"Inspect result.passed and coverage; not game acceptance"},
            "verification": verification::capabilities(),
            "asset_import": {"command":"engine asset-import --project ROOT --path sources/asset.png", "receipt_reference":"result.asset_id", "list_command":"engine assets --project ROOT"},
            "scope": "local_project",
            "transaction_scope": "guarded_project_scene_groups; legacy_apply_is_single_scene",
            "document_revision": "sha256_of_exact_file_bytes",
            "scene_revision": "canonical_model_revision",
            "max_simulation_ticks": 100_000,
            "max_seed": u32::MAX,
            "max_asset_bytes": project::MAX_ASSET_BYTES,
            "max_export_content_bytes": project::MAX_EXPORT_BYTES,
            "export_targets": export::targets(),
            "export_options_schema": export::options_schema(),
            "max_document_bytes": MAX_DOCUMENT_BYTES,
            "max_world_bytes": world::MAX_WORLD_BYTES,
            "max_operations": store::MAX_OPERATIONS,
            "debug_limits": debug::schema::limits(),
            "profile_limits": profile::limits(),
            "progress_limits": progress::limits(),
            "progress_schema": progress::request_schema(),
            "platform_limits": platform::limits(),
            "platform_schema": platform::request_schema(),
            "native_authoring_schema": toolchain::native_authoring::request_schema(),
            "transaction_limits": transaction::limits(),
            "validation_catalog": catalog_revision(),
            "build_profiles": {
                "supported": ["dev", "release"],
                "build_default": "release",
                "dev_watcher": "dev",
                "production_export": "release",
                "profile_is_part_of_application_identity": true,
                "export_preserves_selected_preview": true
            },
            "authoring_operations": [
                "entity.create",
                "entity.delete",
                "entity.rename",
                "entity.reparent",
                "component.add",
                "component.remove",
                "component.set",
                "scene.replace"
            ],
            "limitations": [
                "Group transactions cover declared scenes and their prefab instances; Rust code, build files and prefab source archives are outside scope",
                "No runtime hot application",
                "Group isolation requires cooperating Project operations and their project lock; raw filesystem readers can observe partial publication"
            ],
            });
            value["operations"] = json!([
                "schema",
                "discover",
                "native_authoring.discover",
                "native_authoring.inspect",
                "native_authoring.apply",
                "native_authoring.ui_layout_batch",
                "debug",
                "new",
                "project",
                "check",
                "inspect",
                "ui_layout",
                "ui_layout_batch",
                "simulate",
                "project.apply",
                "project.undo",
                "transaction.get",
                "project.transaction.apply",
                "project.transaction.undo",
                "project.transaction.status",
                "project.transaction.recover",
                "scene.create",
                "assets.import",
                "assets.list",
                "tiles.inspect",
                "tiles.prepare",
                "tiles.preview",
                "progress.catalog",
                "progress.inspect",
                "progress.prepare",
                "progress.verify",
                "progress.capture",
                "platform.catalog",
                "platform.schema",
                "platform.inspect",
                "platform.validate_event",
                "platform.bindings_template",
                "platform.journal",
                "platform.simulate",
                "audio.inspect",
                "audio.preview",
                "sequence.inspect",
                "behavior.inspect",
                "behavior.prepare",
                "sequence.prepare",
                "sequence.preview",
                "sprites.inspect",
                "sprites.pack",
                "sprites.preview",
                "effects.inspect",
                "effects.preview",
                "trails.inspect",
                "trails.prepare",
                "trails.preview",
                "material.inspect",
                "material.prepare",
                "material.preview",
                "collider.inspect",
                "collider.prepare",
                "navigation.inspect",
                "navigation.prepare",
                "navigation.prepare_triangles",
                "navigation.prepare_asset",
                "navigation.route",
                "navigation2d.inspect",
                "navigation2d.prepare",
                "navigation2d.route",
                "character.inspect",
                "character.prepare",
                "character.retarget",
                "character.map_rig",
                "world.inspect",
                "world.bundle",
                "scenario.session",
                "feedback.native_scenario",
                "feedback.native_batch",
                "feedback.native_captures",
                "export",
                "scenario",
                "playtest",
                "why",
                "branch",
                "loop",
                "explore",
                "test.changed",
                "profile",
                "build",
                "build.status",
                "dev",
                "test",
                "test.suite",
                "prefab.list",
                "prefab.inspect",
                "prefab.prepare",
                "prefab.preview",
                "prefab.set_parameters",
                "prefab.put",
                "prefab.capture",
                "prefab.instantiate",
                "prefab.rebase"
            ]);
            value["discovery_schema"] = discovery::request_schema();
            value["discovery_limits"] = discovery::limits();
            value["change_schema"] = changes::request_schema();
            value["change_limits"] = changes::limits();
            value["query_schema"] = query::request_schema();
            value["query_limits"] = query::limits();
            value["asset_pipeline_schema"] = asset_pipeline::request_schema();
            value["asset_pipeline_limits"] = asset_pipeline::limits();
            value["operations"]
                .as_array_mut()
                .expect("capability operations")
                .extend([
                    json!("change.suite"),
                    json!("change.prepare"),
                    json!("change.status"),
                    json!("change.evaluate"),
                    json!("change.job_start"),
                    json!("change.job_status"),
                    json!("change.job_cancel"),
                    json!("change.job_resume"),
                    json!("change.bundle"),
                    json!("change.publish"),
                    json!("query.entities"),
                    json!("query.asset_consumers"),
                    json!("query.guards"),
                    json!("asset_pipeline.inspect"),
                    json!("asset_pipeline.prepare"),
                    json!("asset_pipeline.apply"),
                ]);
            Ok(value)
        }
        Command::Branch {
            project,
            request,
            scenario,
            at,
            moves,
            ticks,
            observe,
            replay,
            expected_state_hash,
            ..
        } => {
            use engine_cli_core::fs::InputScope;
            let inputs = if request.is_some() {
                InputScope::Project
            } else {
                InputScope::LocalArgument
            };
            let request = if let Some(path) = request {
                crate::branch::decode(&read_request_bytes_for_project(
                    &project,
                    &path,
                    crate::branch::MAX_REQUEST_BYTES,
                )?)?
            } else {
                let candidates = moves
                    .into_iter()
                    .map(|id| crate::branch::Candidate {
                        actions: if id == "idle" {
                            Default::default()
                        } else {
                            [(id.clone(), 1.0)].into()
                        },
                        id,
                        ticks: ticks.unwrap_or(1),
                        then: Vec::new(),
                    })
                    .collect();
                crate::branch::BranchRequest {
                    scenario: scenario.expect("required by clap"),
                    at: at.expect("required by clap"),
                    candidates,
                    observe,
                    replay,
                    expected_state_hash,
                }
            };
            project::Project::open(&project)?.branch_with_inputs(request, inputs)
        }
        Command::Loop {
            project,
            request,
            polls,
            ..
        } => {
            use verification::gameplay::{self, Request};
            let bytes = read_request_bytes_for_project(&project, &request, MAX_DOCUMENT_BYTES)?;
            let source = std::str::from_utf8(&bytes)
                .map_err(|e| CliError::new("invalid_request", e.to_string(), json!({})))?;
            let value = engine_model::parse_unique_json(source, MAX_DOCUMENT_BYTES as usize)
                .map_err(|e| CliError::new("invalid_request", e, json!({})))?;
            let request: Request = serde_json::from_value(value)
                .map_err(|e| request_deserialization_error("invalid_request", "loop", e))?;
            let project = project::Project::open(&project)?;
            request.validate()?;
            match request {
                Request::Watch(options) => gameplay::foreground(&project, options, polls),
                _ if polls.is_some() => Err(CliError::new(
                    "invalid_arguments",
                    "--polls requires watch",
                    json!({}),
                )),
                Request::Status {} | Request::Stop {} => Err(CliError::new(
                    "invalid_arguments",
                    "Status and stop address a live MCP or HTTP session. A CLI watch runs in the foreground.",
                    json!({}),
                )),
                _ => project.gameplay_loop(request),
            }
        }
        Command::Explore {
            project, request, ..
        } => {
            let request = serde_json::from_slice(&read_request_bytes_for_project(
                &project,
                &request,
                MAX_DOCUMENT_BYTES,
            )?)
            .map_err(|e| request_deserialization_error("invalid_request", "explore", e))?;
            project::Project::open(&project)?.explore(request)
        }
        Command::Scenario {
            project,
            request,
            compact,
        } => {
            let mut scenario = serde_json::from_slice(&read_request_bytes_for_project(
                &project,
                &request,
                MAX_DOCUMENT_BYTES,
            )?)
            .map_err(|error| request_deserialization_error("invalid_request", "scenario", error))?;
            select_evidence(&mut scenario, compact);
            let mut result = project::Project::open(&project)?.scenario(scenario)?;
            if compact {
                suggest_why(&mut result, &project, Some(&request));
            }
            Ok(result)
        }
        Command::Feedback {
            project,
            request,
            timeout_ms,
            batch,
            captures,
            capture_ui,
            validation,
            compact,
        } => {
            let validation = validation
                .map(|text| {
                    engine_core::ValidationPolicy::parse(&text)
                        .map_err(|error| CliError::new("invalid_request", error, json!({})))
                })
                .transpose()?;
            let bytes = read_request_bytes_for_project(&project, &request, MAX_DOCUMENT_BYTES)?;
            if batch {
                if captures.is_some() {
                    return Err(CliError::new(
                        "invalid_feedback_capture",
                        "Frame captures require a single feedback scenario",
                        json!({}),
                    ));
                }
                let mut request: toolchain::feedback::FeedbackBatchRequest =
                    serde_json::from_slice(&bytes).map_err(|error| {
                        request_deserialization_error("invalid_request", "feedback-batch", error)
                    })?;
                request.timeout_ms = timeout_ms.unwrap_or(request.timeout_ms);
                request.validation = validation.unwrap_or(request.validation);
                for case in &mut request.cases {
                    select_evidence(&mut case.scenario, compact);
                }
                return project::Project::open(&project)?.feedback_batch(request);
            }
            let mut scenario: scenario::ScenarioRequest =
                serde_json::from_slice(&bytes).map_err(|error| {
                    request_deserialization_error("invalid_request", "feedback", error)
                })?;
            select_evidence(&mut scenario, compact);
            let captures = if let Some(directory) = capture_ui {
                toolchain::feedback::FeedbackCapture::for_ui(&scenario.ui_observations, &directory)?
            } else if let Some(path) = captures {
                serde_json::from_slice(&read_request_bytes_for_project(
                    &project,
                    &path,
                    MAX_DOCUMENT_BYTES,
                )?)
                .map_err(|error| CliError::new("invalid_request", error.to_string(), json!({})))?
            } else {
                Vec::new()
            };
            let timeout_ms = timeout_ms.unwrap_or_else(|| {
                toolchain::feedback::default_timeout_for_ticks(u64::from(scenario.ticks))
            });
            let mut result = project::Project::open(&project)?.feedback(
                toolchain::feedback::FeedbackRequest {
                    scenario,
                    captures,
                    timeout_ms,
                    validation: validation.unwrap_or_default(),
                },
            )?;
            if compact {
                suggest_why(&mut result, &project, Some(&request));
            }
            Ok(result)
        }
        Command::FeedbackSession { project } => toolchain::feedback::session::run(&project),
        Command::FeedbackSessionWorker { .. } | Command::FeedbackWorker { .. } => {
            Err(CliError::new(
                "feedback_protocol",
                "Feedback workers require a supervised parent-watch channel",
                json!({}),
            ))
        }
        Command::Profile { project, request } => {
            let request =
                serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                    .map_err(|error| {
                        CliError::new(
                            "invalid_profile_request",
                            error.to_string(),
                            json!({
                                "operation": "profile",
                                "discover": {"operation": "get", "kind": "operation", "name": "profile"},
                                "hint": "scenario.actions contains complete input frames, not bare action maps",
                                "example": {"scenario": {"path": "scenes/main.scene.json", "ticks": 1, "actions": [{"actions": {"move_x": 1.0}}]}}
                            }),
                        )
                    })?;
            project::Project::open(&project)?.profile_input(request)
        }
        Command::Project {
            project,
            summary,
            compact: _,
        } => {
            let project = project::Project::open(&project)?;
            if summary {
                project.describe_summary()
            } else {
                project.describe()
            }
        }
        Command::AssetPipeline { project, request } => project::Project::open(&project)?
            .asset_pipeline(asset_pipeline::AssetRequest::from_json(
                &read_request_bytes(&request, asset_pipeline::MAX_REQUEST_BYTES as u64)?,
            )?),
        Command::Progress { project, request } => {
            project::Project::open(&project)?.progress(progress::ProgressRequest::from_json(
                &read_request_bytes(&request, progress::MAX_REQUEST_BYTES as u64)?,
            )?)
        }
        Command::Platform { project, request } => {
            project::Project::open(&project)?.platform(platform::PlatformRequest::from_json(
                &read_request_bytes(&request, platform::MAX_REQUEST_BYTES as u64)
                    .map_err(platform::oversize)?,
            )?)
        }
        Command::Audio { project, request } => project::Project::open(&project)?.audio(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "audio", e))?,
        ),
        Command::Behavior { project, request } => project::Project::open(&project)?.behavior(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "behavior", e))?,
        ),
        Command::Sequence { project, request } => project::Project::open(&project)?.sequence(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "sequence", e))?,
        ),
        Command::Tiles { project, request } => project::Project::open(&project)?.tiles(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "tiles", e))?,
        ),
        Command::Sprites { project, request } => project::Project::open(&project)?.sprites(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "sprites", e))?,
        ),
        Command::Effects { project, request } => project::Project::open(&project)?.effects(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "effects", e))?,
        ),
        Command::Trails { project, request } => project::Project::open(&project)?.trails(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "trails", e))?,
        ),
        Command::Material { project, request } => project::Project::open(&project)?.material(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "material", e))?,
        ),
        Command::Collider { project, request } => project::Project::open(&project)?.collider(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "collider", e))?,
        ),
        Command::Navigation { project, request } => project::Project::open(&project)?.navigation(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?).map_err(
                |e| request_deserialization_error("serialization_error", "navigation", e),
            )?,
        ),
        Command::Navigation2d { project, request } => project::Project::open(&project)?
            .navigation2d(
                serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                    .map_err(|e| {
                        request_deserialization_error("serialization_error", "navigation2d", e)
                    })?,
            ),
        Command::Character { project, request } => project::Project::open(&project)?.character(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?).map_err(
                |e| request_deserialization_error("serialization_error", "character", e),
            )?,
        ),
        Command::World { project, request } => project::Project::open(&project)?.world(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "world", e))?,
        ),
        Command::Mcp(args) => {
            mcp::run_stdio_with_surface(
                &args.project,
                &args.web,
                !args.full_schemas,
                args.all_tools || args.full_schemas,
            )?;
            Ok(Value::Null)
        }
        Command::NetworkServe(args) => {
            network::serve_project_with_all_transports(network::NetworkServeConfig {
                root: &args.project,
                scene: &args.scene,
                web: &args.web,
                port: args.port,
                tickets: &args.tickets,
                view: args.view.as_deref(),
                proxy: args.proxy.as_deref(),
                native_bind: args.native_bind.as_deref(),
                udp_bind: args.udp_bind.as_deref(),
                ws_bind: args.ws_bind.as_deref(),
                hot_reload: args.hot_reload,
                hot_reload_poll_ms: args.hot_reload_poll_ms,
            })
        }
        Command::Collab(args) => collab::run(*args),
        Command::CloudProgressServe(args) => cloud_progress::serve(
            &args.store,
            &args.credentials,
            args.port,
            args.proxy.as_deref(),
        ),
        Command::Serve {
            project,
            port,
            web,
            parent_watch: _,
        } => {
            if toolchain::has_manifest(&project)
                && !crate::scripted_runtime::is_scripted_project(&project)
                && !engine_runtime::has_application()
            {
                return toolchain::serve_project(&project, port);
            }
            service::ProjectService::bind(&project, &web, port)?.run()
        }
        Command::Export {
            project,
            scene,
            web,
            output,
            cook,
            cook_profile,
            compress_textures,
            texture_format,
            max_texture_dim,
            options,
        } => {
            if cook_profile.is_some() && !cook {
                return Err(CliError::new(
                    "invalid_export_options",
                    "--cook-profile requires --cook",
                    json!({ "cook_profile": cook_profile }),
                ));
            }
            if (texture_format.is_some() || max_texture_dim.is_some())
                && !compress_textures
                && !cook
            {
                return Err(CliError::new(
                    "invalid_export_options",
                    "--texture-format and --max-texture-dim require --compress-textures or --cook",
                    json!({
                        "texture_format": texture_format,
                        "max_texture_dim": max_texture_dim,
                    }),
                ));
            }
            let opened = project::Project::open(&project)?;
            let resolved_scene = export::resolve_export_scene(opened.root(), scene.as_deref())?;
            let resolved_output =
                export::resolve_export_output(opened.root(), output.as_deref(), &options);
            let resolved_web = export::resolve_export_web(opened.root(), web.as_deref(), &options);
            if cook {
                let profile = cook_profile.unwrap_or(match options.target {
                    export::ExportTarget::Web => asset_cook::CookProfile::Web,
                    export::ExportTarget::Android | export::ExportTarget::Ios => {
                        asset_cook::CookProfile::Mobile
                    }
                    export::ExportTarget::Macos
                    | export::ExportTarget::Windows
                    | export::ExportTarget::Linux => asset_cook::CookProfile::Desktop,
                });
                let tex_opts = asset_cook::ExportTextureCookOptions {
                    compress_textures: compress_textures
                        || matches!(
                            profile,
                            asset_cook::CookProfile::Web | asset_cook::CookProfile::Mobile
                        ),
                    texture_format: texture_format.unwrap_or_default(),
                    max_texture_dim,
                    texture_min_dim: None,
                };
                opened.export_with_cook_options(
                    &resolved_scene,
                    &resolved_web,
                    &resolved_output,
                    options,
                    profile,
                    tex_opts,
                )
            } else if compress_textures {
                let tex_opts = asset_cook::ExportTextureCookOptions {
                    compress_textures: true,
                    texture_format: texture_format.unwrap_or_default(),
                    max_texture_dim,
                    texture_min_dim: Some(0),
                };
                opened.export_with_compressed_textures(
                    &resolved_scene,
                    &resolved_web,
                    &resolved_output,
                    options,
                    tex_opts,
                )
            } else {
                opened.export_with_options(
                    &resolved_scene,
                    &resolved_web,
                    &resolved_output,
                    options,
                )
            }
        }
        Command::Prefab {
            operation,
            project,
            request,
        } => {
            let args = match request {
                Some(path) => {
                    serde_json::from_slice(&read_request_bytes(&path, MAX_DOCUMENT_BYTES)?)
                        .map_err(serialization_error)?
                }
                None => json!({}),
            };
            project::Project::open(&project)?.prefab_operation(&operation, args)
        }
        Command::Build {
            project,
            profile,
            native_only,
        } => {
            if native_only {
                toolchain::build_native_only(&project, profile)
            } else {
                toolchain::build_with_profile(&project, profile)
            }
        }
        Command::BuildStatus {
            project,
            compact: _,
        } => toolchain::status(&project),
        Command::SceneDiff {
            from,
            to,
            max_changes,
            compact: _,
        } => scene_diff::diff_files(&from, &to, scene_diff::SceneDiffOptions { max_changes }),
        Command::ImageDiff(args) => image_diff::diff_files(
            &args.from,
            &args.to,
            image_diff::ImageDiffOptions {
                channel_tolerance: args.channel_tolerance,
                max_diff_percent: args.max_diff_percent,
                heatmap: args.heatmap,
            },
        ),
        Command::ScriptCheck {
            project,
            file,
            source,
            scene,
            all_scenes,
            dry_run_ticks,
            fuel_limit,
            compact: _,
        } => script_check::run_script_check(script_check::ScriptCheckOptions {
            project,
            file,
            source,
            scene,
            all_scenes,
            dry_run_ticks,
            fuel_limit,
            params: std::collections::BTreeMap::new(),
        }),
        Command::Context {
            project,
            scene,
            max_entities,
            compact: _,
        } => context::build_project_context_with_options(&project, scene.as_deref(), max_entities),
        Command::Find {
            project,
            label,
            component,
            scene,
            limit,
            compact: _,
        } => find::find_project_entities(
            &project,
            &find::FindOptions {
                label: label.as_deref(),
                component: component.as_deref(),
                scene: scene.as_deref(),
                limit,
            },
        ),
        Command::AssetAudit {
            project,
            top,
            compact: _,
        } => asset_audit::audit_project_assets(&project, top),
        Command::Health {
            project,
            dry_run_ticks,
            compact: _,
        } => health::build_project_health(&project, dry_run_ticks),
        Command::SceneTree {
            project,
            scene,
            max_depth,
            max_nodes,
            compact: _,
        } => scene_tree::build_scene_tree(&project, scene.as_deref(), max_depth, max_nodes),
        Command::Budget {
            project,
            scene,
            compact: _,
        } => budget::audit_project_budget(&project, scene.as_deref()),
        Command::PerfFix {
            project,
            dry_run,
            compact: _,
        } => perf_fix::apply_perf_fix(&project, dry_run),
        Command::ValidateScenes {
            project,
            scene,
            compact: _,
        } => validate_scenes::validate_project_scenes(&project, scene.as_deref()),
        Command::Dev { project, port } => toolchain::dev(&project, port),
        Command::Play(options) => play::run(options),
        Command::Test {
            project,
            changed,
            rust_only,
            rust_target,
            compact,
        } => {
            if changed {
                project::Project::open(&project)?.test_changed()
            } else if let Some(target) = rust_target {
                toolchain::test_rust_target(&project, &target)
            } else if rust_only {
                toolchain::test_rust_project(&project)
            } else {
                let mut result = toolchain::test_project_with_options(
                    &project,
                    toolchain::TestOptions { compact },
                )?;
                if compact {
                    suggest_why(&mut result, &project, None);
                }
                Ok(result)
            }
        }
        Command::ProjectOperation { project, operation } => {
            toolchain::execute_bridge(&project, &operation)
        }
        Command::ProjectOperationWorker { .. } => Err(CliError::new(
            "operation_session_protocol",
            "Project operation session workers require a supervised parent-watch channel",
            json!({}),
        )),
        other => execute_scene(other),
    }
}
