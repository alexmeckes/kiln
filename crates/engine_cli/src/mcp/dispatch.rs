//! MCP tool call dispatch mapping tool names to CLI/project-service handlers.
use super::*;

impl McpAdapter {
    pub(super) fn call(
        &self,
        name: &str,
        tool_index: usize,
        mut args: Value,
    ) -> Result<Value, CliError> {
        let reg = registry();
        let definition = &reg.definitions[tool_index];
        let canonical_name = definition["name"].as_str().expect("tool name");
        let args_map = args.as_object().expect("object arguments");
        crate::self_teach::validate_tool_arguments(
            name,
            canonical_name,
            definition,
            &reg.allowed_fields[tool_index],
            &reg.required_fields[tool_index],
            discover_operation_name(canonical_name),
            args_map,
        )?;
        fn text_ref<'a>(tool: &str, args: &'a Value, field: &str) -> Result<&'a str, CliError> {
            args.get(field).and_then(Value::as_str).ok_or_else(|| {
                CliError::new(
                    "invalid_arguments",
                    format!("{field} must be a string"),
                    json!({"tool": tool, "field": field}),
                )
            })
        }
        let text = |args: &Value, field: &str| text_ref(name, args, field).map(str::to_owned);
        let take_field =
            |args: &mut Value, field: &str| args.as_object_mut().and_then(|map| map.remove(field));
        let take_request = |args: &mut Value| take_field(args, "request").unwrap_or(Value::Null);
        let req_err = |code: &str, op: &str, err: serde_json::Error| {
            crate::request_deserialization_error_with_tool(code, op, Some(name), err)
        };
        match canonical_name {
            "kiln_change" => self
                .project
                .change(crate::changes::ChangeRequest::from_value(take_request(
                    &mut args,
                ))?),
            "kiln_discover" => {
                self.project
                    .discover(crate::discovery::DiscoveryRequest::from_value(
                        take_request(&mut args),
                    )?)
            }
            "kiln_query" => {
                self.project
                    .query(crate::query::QueryRequest::from_value(take_request(
                        &mut args,
                    ))?)
            }
            "kiln_native_authoring" => self.project.native_authoring(
                crate::toolchain::native_authoring::NativeAuthoringRequest::from_value(
                    take_request(&mut args),
                )?,
            ),
            "kiln_doctor" => self.project.doctor(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "doctor", e))?,
            ),
            "kiln_ui_layout_batch" => self.project.ui_layout_batch(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "ui-layout-batch", e))?,
            ),
            "kiln_ui_layout" => self.project.ui_layout(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "ui-layout", e))?,
            ),
            "kiln_transact" => self.project.transaction(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "transact", e))?,
            ),
            "kiln_world" => self.project.world(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "world", e))?,
            ),
            "kiln_tiles" => self.project.tiles(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "tiles", e))?,
            ),
            "kiln_asset_pipeline" => self.project.asset_pipeline(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "asset-pipeline", e))?,
            ),
            "kiln_progress" => self.project.progress(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "progress", e))?,
            ),
            "kiln_platform" => self.project.platform(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "platform", e))?,
            ),
            "kiln_audio" => self.project.audio(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "audio", e))?,
            ),
            "kiln_behavior" => self.project.behavior(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "behavior", e))?,
            ),
            "kiln_sequence" => self.project.sequence(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "sequence", e))?,
            ),
            "kiln_sprites" => self.project.sprites(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "sprites", e))?,
            ),
            "kiln_effects" => self.project.effects(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "effects", e))?,
            ),
            "kiln_trails" => self.project.trails(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "trails", e))?,
            ),
            "kiln_material" => self.project.material(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "material", e))?,
            ),
            "kiln_collider" => self.project.collider(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "collider", e))?,
            ),
            "kiln_navigation" => self.project.navigation(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "navigation", e))?,
            ),
            "kiln_navigation2d" => self.project.navigation2d(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "navigation2d", e))?,
            ),
            "kiln_character" => self.project.character(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("serialization_error", "character", e))?,
            ),
            prefab if prefab.starts_with("kiln_prefab_") => self
                .project
                .prefab_operation(prefab.trim_start_matches("kiln_prefab_"), args),
            "kiln_debug" => self.project.debug(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("invalid_debug_request", "debug", e))?,
            ),
            "kiln_project" => {
                let summary = take_field(&mut args, "summary")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                if summary {
                    self.project.describe_summary()
                } else {
                    self.project.describe()
                }
            }
            "kiln_test_changed" => self.project.test_changed(),
            "kiln_test_suite" => self.project.verification_suite(),
            "kiln_schema" => self.project.schema(),
            "kiln_build" => {
                let request: crate::toolchain::BuildRequest =
                    serde_json::from_value(args).map_err(crate::serialization_error)?;
                crate::toolchain::build_request(self.project.root(), request)
            }
            "kiln_build_status" => crate::toolchain::status(self.project.root()),
            "kiln_test" => crate::toolchain::test_project_request(self.project.root(), &args),
            "kiln_inspect" => {
                let path = text(&args, "path")?;
                let source_only = take_field(&mut args, "source_only")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                let summary = take_field(&mut args, "summary")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                let entity_ids: Vec<String> = take_field(&mut args, "entity_ids")
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or_default();
                if entity_ids.len() > 256 {
                    return Err(CliError::new(
                        "invalid_arguments",
                        "entity_ids may list at most 256 entities",
                        json!({"tool": name, "maximum": 256, "actual": entity_ids.len()}),
                    ));
                }
                self.project
                    .inspect_filtered(&path, source_only, summary, &entity_ids)
            }
            "kiln_scene_diff" => {
                let from = text(&args, "from")?;
                let to = text(&args, "to")?;
                let max_changes = take_field(&mut args, "max_changes")
                    .map(serde_json::from_value::<usize>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(crate::scene_diff::DEFAULT_MAX_CHANGES);
                crate::scene_diff::diff_project_scenes(
                    &self.project,
                    &from,
                    &to,
                    crate::scene_diff::SceneDiffOptions { max_changes },
                )
            }
            "kiln_image_diff" => {
                let from = text(&args, "from")?;
                let to = text(&args, "to")?;
                let channel_tolerance = take_field(&mut args, "channel_tolerance")
                    .map(serde_json::from_value::<u8>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(0);
                let max_diff_percent = take_field(&mut args, "max_diff_percent")
                    .map(serde_json::from_value::<f64>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let heatmap = take_field(&mut args, "heatmap")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                crate::image_diff::diff_project_images(
                    &self.project,
                    &from,
                    &to,
                    channel_tolerance,
                    max_diff_percent,
                    heatmap.as_deref(),
                )
            }
            "kiln_script_check" => {
                let file = take_field(&mut args, "file")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let source = take_field(&mut args, "source")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let scene = take_field(&mut args, "scene")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let all_scenes = take_field(&mut args, "all_scenes")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                let dry_run_ticks = take_field(&mut args, "dry_run_ticks")
                    .map(serde_json::from_value::<u32>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(0);
                let fuel_limit = take_field(&mut args, "fuel_limit")
                    .map(serde_json::from_value::<u32>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let params = take_field(&mut args, "params")
                    .map(
                        serde_json::from_value::<
                            std::collections::BTreeMap<
                                String,
                                engine_features::script_vm::ScriptValue,
                            >,
                        >,
                    )
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or_default();
                crate::script_check::check_project_script_with_all_scenes(
                    &self.project,
                    crate::script_check::ProjectScriptCheck {
                        file: file.as_deref(),
                        source: source.as_deref(),
                        scene: scene.as_deref(),
                        all_scenes,
                        dry_run_ticks,
                        fuel_limit,
                        params,
                    },
                )
            }
            "kiln_perf_audit" => {
                let audit = crate::doctor::performance::audit(self.project.root());
                serde_json::to_value(audit).map_err(crate::serialization_error)
            }
            "kiln_project_context" => {
                let scene_path = take_field(&mut args, "scene_path")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let max_entities = take_field(&mut args, "max_entities")
                    .map(serde_json::from_value::<usize>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(crate::context::DEFAULT_MAX_ENTITIES);
                crate::context::build_project_context_with_options(
                    self.project.root(),
                    scene_path.as_deref(),
                    max_entities,
                )
            }
            "kiln_find_entities" => {
                let label = take_field(&mut args, "label")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let component = take_field(&mut args, "component")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let scene_path = take_field(&mut args, "scene_path")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let limit = take_field(&mut args, "limit")
                    .map(serde_json::from_value::<usize>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(crate::find::DEFAULT_FIND_LIMIT);
                crate::find::find_project_entities(
                    self.project.root(),
                    &crate::find::FindOptions {
                        label: label.as_deref(),
                        component: component.as_deref(),
                        scene: scene_path.as_deref(),
                        limit,
                    },
                )
            }
            "kiln_asset_audit" => {
                let top_largest = take_field(&mut args, "top_largest")
                    .map(serde_json::from_value::<usize>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(crate::asset_audit::DEFAULT_TOP_LARGEST);
                crate::asset_audit::audit_project_assets(self.project.root(), top_largest)
            }
            "kiln_project_health" => {
                let dry_run_ticks = take_field(&mut args, "dry_run_ticks")
                    .map(serde_json::from_value::<u32>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(crate::health::DEFAULT_HEALTH_TICKS);
                crate::health::build_project_health(self.project.root(), dry_run_ticks)
            }
            "kiln_scene_tree" => {
                let scene_path = take_field(&mut args, "scene_path")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let max_depth = take_field(&mut args, "max_depth")
                    .map(serde_json::from_value::<usize>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(crate::scene_tree::DEFAULT_MAX_DEPTH);
                let max_nodes = take_field(&mut args, "max_nodes")
                    .map(serde_json::from_value::<usize>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(crate::scene_tree::DEFAULT_MAX_NODES);
                crate::scene_tree::build_scene_tree(
                    self.project.root(),
                    scene_path.as_deref(),
                    max_depth,
                    max_nodes,
                )
            }
            "kiln_scene_budget" => {
                let scene_path = take_field(&mut args, "scene_path")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                crate::budget::audit_project_budget(self.project.root(), scene_path.as_deref())
            }
            "kiln_perf_fix" => {
                let dry_run = take_field(&mut args, "dry_run")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                crate::perf_fix::apply_perf_fix(self.project.root(), dry_run)
            }
            "kiln_component_schema" => {
                let component = take_field(&mut args, "component")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let filter = take_field(&mut args, "filter")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                crate::schema::query_component_schema(component.as_deref(), filter.as_deref())
            }
            "kiln_validate_scenes" => {
                let scene_path = take_field(&mut args, "scene_path")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                crate::validate_scenes::validate_project_scenes(
                    self.project.root(),
                    scene_path.as_deref(),
                )
            }
            "kiln_see" => {
                let request: crate::see::SeeRequest =
                    serde_json::from_value(args).map_err(crate::serialization_error)?;
                self.project.see(request)
            }
            "kiln_set" => {
                let request: crate::set::SetRequest =
                    serde_json::from_value(args).map_err(crate::serialization_error)?;
                self.project.set_field(request)
            }
            "kiln_playtest" => {
                let request = crate::playtest::parse_mcp_request(args)?;
                crate::playtest::run_project_playtest(&self.project, request)
            }
            "kiln_why" => {
                let request: crate::why::WhyRequest =
                    serde_json::from_value(args).map_err(crate::serialization_error)?;
                self.project.why(request)
            }
            "kiln_apply" => {
                let path = text(&args, "path")?;
                let request = take_field(&mut args, "request").ok_or_else(|| {
                    CliError::new(
                        "invalid_arguments",
                        "request is required",
                        json!({"tool": name}),
                    )
                })?;
                self.project.apply(
                    &path,
                    serde_json::from_value(request)
                        .map_err(|e| req_err("invalid_arguments", "apply", e))?,
                )
            }
            "kiln_undo" => self.project.undo(
                text_ref(name, &args, "path")?,
                text_ref(name, &args, "transaction_id")?,
                text(&args, "request_id")?,
            ),
            "kiln_scene_create" => self.project.create_scene(
                text_ref(name, &args, "path")?,
                text_ref(name, &args, "template")?,
            ),
            "kiln_assets" => Ok(json!({"assets":self.project.assets()?})),
            "kiln_asset_import" => self
                .project
                .import_asset_path(text_ref(name, &args, "path")?),
            "kiln_feedback_batch" => self.project.feedback_batch(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("invalid_arguments", "feedback-batch", e))?,
            ),
            "kiln_feedback" => self.project.feedback(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("invalid_arguments", "feedback", e))?,
            ),
            "kiln_branch" => self.project.branch(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("invalid_arguments", "branch", e))?,
            ),
            "kiln_loop" => self.project.gameplay_loop(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("invalid_arguments", "loop", e))?,
            ),
            "kiln_explore" => self.project.explore(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("invalid_arguments", "explore", e))?,
            ),
            "kiln_scenario" => self.project.scenario(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("invalid_arguments", "scenario", e))?,
            ),
            "kiln_profile" => self.project.profile_input(
                serde_json::from_value(take_request(&mut args))
                    .map_err(|e| req_err("invalid_arguments", "profile", e))?,
            ),
            "kiln_simulate" => {
                let path = text(&args, "path")?;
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
                    take_field(&mut args, "inputs").unwrap_or_else(|| json!([])),
                )
                .map_err(|e| CliError::new("invalid_arguments", e.to_string(), json!({})))?;
                let paths: Vec<String> = take_field(&mut args, "paths")
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|e| CliError::new("invalid_arguments", e.to_string(), json!({})))?
                    .unwrap_or_default();
                let no_checkpoint = take_field(&mut args, "no_checkpoint")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(|e| CliError::new("invalid_arguments", e.to_string(), json!({})))?
                    .unwrap_or(false);
                self.project.simulate_with_options(
                    &path,
                    ticks,
                    seed,
                    inputs,
                    &paths,
                    no_checkpoint,
                )
            }
            "kiln_export" => {
                let path = text(&args, "path")?;
                let output = confined_path(self.project.root(), &text(&args, "output")?, true)?;
                if let Some(map) = args.as_object_mut() {
                    map.remove("path");
                    map.remove("output");
                }
                let mut options: crate::export::ExportOptions =
                    serde_json::from_value(args).map_err(crate::serialization_error)?;
                if let Some(icon) = &options.icon {
                    options.icon = Some(confined_path(
                        self.project.root(),
                        &icon.to_string_lossy(),
                        false,
                    )?);
                }
                self.project
                    .export_with_options(&path, &self.web, &output, options)
            }
            "kiln_replay_release" => {
                let output = take_field(&mut args, "output")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .map(|rel| crate::resolve_replay_evidence_path(self.project.root(), &rel))
                    .transpose()?;
                let gzip_snapshots = take_field(&mut args, "gzip_snapshots")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                let node = take_field(&mut args, "node")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or_else(|| "node".into());
                crate::run_replay_release(
                    self.project.root(),
                    output.as_deref(),
                    gzip_snapshots,
                    &node,
                )
            }
            "kiln_collab_status" => crate::collab::status(self.project.root()),
            "kiln_collab_claim" => {
                let scene = text(&args, "scene")?;
                let entities: Vec<String> = take_field(&mut args, "entities")
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or_default();
                let intent = text(&args, "intent")?;
                let area = take_field(&mut args, "area")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let ttl_secs = take_field(&mut args, "ttl_secs")
                    .map(serde_json::from_value::<u64>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                crate::collab::claim(
                    self.project.root(),
                    crate::collab::CollabClaimInput {
                        scene,
                        entities,
                        intent,
                        area,
                        ttl_secs,
                    },
                )
            }
            "kiln_collab_release" => {
                let claim_id = text(&args, "claim_id")?;
                crate::collab::release(self.project.root(), &claim_id)
            }
            "kiln_collab_apply" => {
                let path = text(&args, "path")?;
                let request_val = take_field(&mut args, "request").ok_or_else(|| {
                    CliError::new(
                        "invalid_arguments",
                        "request is required",
                        json!({"tool": name}),
                    )
                })?;
                let request: engine_cli_sim::store::ApplyRequest =
                    serde_json::from_value(request_val)
                        .map_err(|e| req_err("invalid_arguments", "apply", e))?;
                let summary = take_field(&mut args, "summary")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                crate::collab::apply_request(self.project.root(), &path, request, summary)
            }
            "kiln_collab_asset_job" => {
                let job_id = text(&args, "job_id")?;
                let scene = text(&args, "scene")?;
                let entity = text(&args, "entity")?;
                let component = text(&args, "component")?;
                let pointer = text(&args, "pointer")?;
                let kind = text(&args, "kind")?;
                let label = text(&args, "label")?;
                let status_val = take_field(&mut args, "status").ok_or_else(|| {
                    CliError::new(
                        "invalid_arguments",
                        "status is required",
                        json!({"tool": name}),
                    )
                })?;
                let status: engine_cli_sim::pending_assets::PendingAssetStatus =
                    serde_json::from_value(status_val).map_err(crate::serialization_error)?;
                let placeholder = take_field(&mut args, "placeholder")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let asset_file = take_field(&mut args, "asset_file")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .map(PathBuf::from);
                let asset_sha256 = take_field(&mut args, "asset_sha256")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let error = take_field(&mut args, "error")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let auto_swap = take_field(&mut args, "auto_swap")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                crate::collab::asset_job(
                    self.project.root(),
                    crate::collab::CollabAssetJobInput {
                        job_id,
                        scene,
                        entity,
                        component,
                        pointer,
                        kind,
                        label,
                        status,
                        placeholder,
                        asset_file,
                        asset_sha256,
                        error,
                        auto_swap,
                        confine_asset_file_to_project: true,
                    },
                )
            }
            "kiln_texture_compress" => {
                let input_rel = text(&args, "input")?;
                let input = confined_path(self.project.root(), &input_rel, false)?;
                let output = take_field(&mut args, "output")
                    .map(serde_json::from_value::<String>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .map(|rel| confined_path(self.project.root(), &rel, true))
                    .transpose()?;
                let format: crate::asset_cook::TextureFormatArg = take_field(&mut args, "format")
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or_default();
                let color_space: crate::texture_cli::TextureColorSpaceArg =
                    take_field(&mut args, "color_space")
                        .map(serde_json::from_value)
                        .transpose()
                        .map_err(crate::serialization_error)?
                        .unwrap_or_default();
                let normal_map = take_field(&mut args, "normal_map")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                let max_dim = take_field(&mut args, "max_dim")
                    .map(serde_json::from_value::<u32>)
                    .transpose()
                    .map_err(crate::serialization_error)?;
                let resize_to_block = take_field(&mut args, "resize_to_block")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(true);
                let power_of_two = take_field(&mut args, "power_of_two")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                let dry_run = take_field(&mut args, "dry_run")
                    .map(serde_json::from_value::<bool>)
                    .transpose()
                    .map_err(crate::serialization_error)?
                    .unwrap_or(false);
                crate::texture_cli::compress_texture_file(
                    &crate::texture_cli::TextureCompressArgs {
                        input,
                        output,
                        format,
                        color_space,
                        normal_map,
                        max_dim,
                        resize_to_block,
                        no_resize_to_block: !resize_to_block,
                        power_of_two,
                        dry_run,
                        compact: false,
                    },
                )
            }
            "kiln_texture_inspect" => {
                let file_rel = text(&args, "file")?;
                let file = confined_path(self.project.root(), &file_rel, false)?;
                crate::texture_cli::inspect_texture_file(&file)
            }
            _ => Err(CliError::new("unknown_tool", "Unknown tool", json!({}))),
        }
    }
}
