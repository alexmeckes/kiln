use super::args::Command;
use super::support::{
    inspect_scene, read_request_bytes, read_request_bytes_for_project, relative_scene_text,
};
use crate::{
    CliError, playtest, project, runtime_error, scenario, scripted_runtime, see,
    serialization_error, set, store,
    store::{MAX_DOCUMENT_BYTES, SceneStore, atomic_write_new, catalog_revision},
    toolchain, why,
};
use engine_legacy::sample_scene;
use engine_runtime::{InputFrame, Simulation};
use serde_json::{Value, json};
use std::fs;

pub(super) fn execute_scene(command: Command) -> Result<Value, CliError> {
    match command {
        Command::New {
            path,
            template,
            scripted_args,
            sdk_path,
            sdk_git,
            native_only,
            compact: _,
        } => {
            if scripted_args.scripted {
                return scripted_runtime::scaffold_scripted(&path, scripted_args.dim_3d);
            }
            if template.trim() != "scene" {
                let parsed = toolchain::ScaffoldTemplate::parse(&template)?;
                return toolchain::scaffold_with_options(
                    &path,
                    parsed,
                    toolchain::ScaffoldOptions {
                        sdk_path,
                        sdk_git,
                        native_only,
                    },
                );
            }
            // create_dir refuses an existing directory, so new never replaces user files.
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
            }
            fs::create_dir(&path).map_err(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    CliError::new(
                        "path_exists",
                        "Project path already exists; choose a new directory",
                        json!({ "path": path }),
                    )
                } else {
                    CliError::io(&path, error)
                }
            })?;
            let scene_path = path.join("scene.json");
            let contents = sample_scene()
                .to_pretty_json()
                .map_err(serialization_error)?;
            atomic_write_new(&scene_path, contents.as_bytes())?;
            let store = SceneStore::open(&scene_path)?;
            let scene = store.read_scene()?;
            Ok(json!({
                "project": fs::canonicalize(&path).map_err(|e| CliError::io(&path, e))?,
                "scene": store.scene_path(),
                "document_id": scene.document_id,
                "document_revision": scene.document_revision,
                "scene_revision": scene.model.revision(),
            }))
        }
        Command::Check { scene } => {
            let store = SceneStore::open(&scene)?;
            let loaded = store.read_scene()?;
            Ok(json!({
                "valid": true,
                "document_id": loaded.document_id,
                "document_revision": loaded.document_revision,
                "scene_revision": loaded.model.revision(),
                "validation_catalog": catalog_revision(),
                "diagnostics": [],
            }))
        }
        Command::Inspect {
            scene,
            project: Some(root),
            source_only,
            summary,
            entity_ids,
            compact: _,
        } => {
            if entity_ids.len() > 256 {
                return Err(CliError::new(
                    "invalid_arguments",
                    "entity-id may list at most 256 entities",
                    json!({"maximum": 256, "actual": entity_ids.len()}),
                ));
            }
            let project = project::Project::open(&root)?;
            let path = scene.to_str().ok_or_else(|| {
                CliError::new("invalid_path", "Scene path must be UTF-8", Value::Null)
            })?;
            project.inspect_filtered(path, source_only, summary, &entity_ids)
        }
        Command::Inspect {
            scene,
            project: None,
            source_only,
            summary,
            entity_ids,
            compact: _,
        } => {
            if entity_ids.len() > 256 {
                return Err(CliError::new(
                    "invalid_arguments",
                    "entity-id may list at most 256 entities",
                    json!({"maximum": 256, "actual": entity_ids.len()}),
                ));
            }
            let report = inspect_scene(&scene, !source_only)?;
            Ok(project::project_inspection(report, summary, &entity_ids))
        }
        Command::Simulate {
            scene,
            ticks,
            seed,
            inputs,
            output,
            paths,
            no_checkpoint,
        } => {
            if ticks > 100_000 {
                return Err(CliError::new(
                    "tick_limit",
                    "A run may advance at most 100000 ticks",
                    json!({ "requested": ticks, "maximum": 100_000 }),
                ));
            }
            if !paths.is_empty() {
                scenario::ScenarioResponse::Compact {
                    paths: paths.clone(),
                }
                .validate()?;
            }
            let (original_scene_path, loaded) = {
                let store = SceneStore::open(&scene)?;
                (store.scene_path().to_path_buf(), store.read_scene()?)
            };
            let frames: Vec<InputFrame> = match inputs {
                Some(path) => {
                    serde_json::from_slice(&read_request_bytes(&path, MAX_DOCUMENT_BYTES)?)
                        .map_err(|error| {
                            CliError::new(
                                "invalid_inputs",
                                error.to_string(),
                                json!({ "path": path }),
                            )
                        })?
                }
                None => Vec::new(),
            };
            if frames.len() > ticks as usize {
                return Err(CliError::new(
                    "unused_inputs",
                    "Input array has frames beyond the requested run",
                    json!({ "frames": frames.len(), "ticks": ticks }),
                ));
            }
            let scene_revision = loaded.model.revision();
            let document_revision = loaded.document_revision;
            let mut simulation = Simulation::new(loaded.model, seed).map_err(runtime_error)?;
            let mut frames = frames.into_iter();
            for _ in 0..ticks {
                simulation
                    .step(frames.next().unwrap_or_default())
                    .map_err(runtime_error)?;
            }
            let result = project::build_simulate_output(
                &simulation,
                document_revision,
                scene_revision,
                ticks,
                seed,
                &paths,
                no_checkpoint,
            )?;
            if let Some(path) = output {
                if fs::canonicalize(&path).ok().as_ref() == Some(&original_scene_path) {
                    return Err(CliError::new(
                        "output_conflict",
                        "Simulation output cannot replace its source scene",
                        json!({ "path": path }),
                    ));
                }
                if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                    fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
                }
                atomic_write_new(
                    &path,
                    &serde_json::to_vec_pretty(&result).map_err(serialization_error)?,
                )?;
            }
            Ok(result)
        }
        Command::See(args) => {
            let camera = see::parse_camera_arg(args.camera.as_deref())?;
            project::Project::open(&args.project)?.see(see::SeeRequest {
                scene: args.scene,
                tick: args.tick,
                seed: args.seed,
                width: args.width,
                height: args.height,
                out: args.out.map(|p| p.display().to_string()),
                software: args.software,
                camera,
            })
        }
        Command::Set(args) => {
            let parsed_value = set::parse_json_value(&args.value)?;
            project::Project::open(&args.project)?.set_field(set::SetRequest {
                scene: args.scene,
                entity: args.entity,
                component: args.component,
                pointer: args.pointer,
                value: parsed_value,
                dry_run: args.dry_run,
            })
        }
        Command::Playtest(args) => {
            let request = playtest::PlaytestRequest::from_cli_args(&args)?;
            let project = project::Project::open(&args.project)?;
            playtest::run_project_playtest(&project, request)
        }
        Command::Why(args) => project::Project::open(&args.project)?.why(why::WhyRequest {
            scene: args.scene,
            scenario: args.scenario,
            tick: args.tick,
            pointer: args.pointer,
            seed: args.seed,
            lookback: args.lookback,
            depth: args.depth,
            timeout_ms: args.timeout_ms,
        }),
        Command::Apply {
            scene,
            project,
            request,
            dry_run,
            compact: _,
        } => {
            let bytes = match project.as_deref() {
                Some(root) => read_request_bytes_for_project(root, &request, MAX_DOCUMENT_BYTES)?,
                None => read_request_bytes(&request, MAX_DOCUMENT_BYTES)?,
            };
            let mut request: store::ApplyRequest =
                serde_json::from_slice(&bytes).map_err(|error| {
                    CliError::new(
                        "invalid_request",
                        error.to_string(),
                        json!({
                            "path": request,
                            "operation": "apply",
                            "discover": {"operation": "get", "kind": "operation", "name": "apply"}
                        }),
                    )
                })?;
            if dry_run {
                request.params.dry_run = true;
            }
            match project {
                Some(root) => {
                    project::Project::open(&root)?.apply(relative_scene_text(&scene)?, request)
                }
                None if request.params.dry_run => {
                    SceneStore::open_for_observation(&scene)?.apply(request)
                }
                None => SceneStore::open(&scene)?.apply(request),
            }
        }
        Command::Undo {
            scene,
            project,
            transaction,
            request_id,
        } => {
            let request_id = request_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            match project {
                Some(root) => project::Project::open(&root)?.undo(
                    relative_scene_text(&scene)?,
                    &transaction,
                    request_id,
                ),
                None => SceneStore::open(&scene)?.undo(&transaction, request_id),
            }
        }
        Command::Transaction { scene, request_id } => {
            let store = SceneStore::open(&scene)?;
            store.transaction(&request_id)
        }
        _ => unreachable!("handled by execute"),
    }
}
