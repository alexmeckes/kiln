//! Backwards-compatible re-export facade over [`engine_cli_sim::why`] plus the
//! `Project`-scoped [`execute_project`] entrypoint.

pub use engine_cli_sim::why::*;

use crate::{
    CliError,
    debug::{process, types::*},
    project::Project,
    scenario::ScenarioRequest,
    store::{MAX_DOCUMENT_BYTES, read_bounded},
};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

impl Project {
    /// Retroactively explain why a snapshot pointer holds its value at a target tick.
    pub fn why(&self, request: WhyRequest) -> Result<Value, CliError> {
        execute_project(self, request)
    }
}

/// Execute `kiln why` against a project (using a built game executable when available,
/// or running directly in-process for stock/scripted scenes).
pub fn execute_project(project: &Project, request: WhyRequest) -> Result<Value, CliError> {
    validate_explain_params(&request.pointer, request.lookback, request.depth)?;
    if !(100..=30_000).contains(&request.timeout_ms) {
        return Err(CliError::new(
            "invalid_why_options",
            "timeout_ms must be within 100..=30000",
            json!({ "timeout_ms": request.timeout_ms }),
        ));
    }

    let (scene_rel, seed, tick, actions, device_inputs) = if let Some(scenario_rel) =
        request.scenario.as_deref()
    {
        let full = crate::project::confined_path(project.root(), scenario_rel, false)?;
        let bytes = read_bounded(&full, MAX_DOCUMENT_BYTES)?;
        let scenario: ScenarioRequest =
            serde_json::from_slice(&bytes).map_err(crate::serialization_error)?;
        let scene_path = request.scene.clone().unwrap_or(scenario.path);
        let seed = request.seed.unwrap_or(scenario.seed);
        let tick = request.tick.unwrap_or(u64::from(scenario.ticks));
        (
            scene_path,
            seed,
            tick,
            scenario.actions,
            scenario.device_inputs,
        )
    } else {
        let scene_path = resolve_scene_path(project.root(), request.scene.as_deref())?;
        let tick = request.tick.ok_or_else(|| {
            CliError::new(
                "invalid_why_options",
                "tick is required when --scenario is not provided",
                json!({ "hint": "Pass --tick <N> (for example --tick 30) or pass --scenario <path>." }),
            )
        })?;
        let seed = request.seed.unwrap_or(1);
        (scene_path, seed, tick, Vec::new(), None)
    };

    if tick > MAX_TICKS as u64 {
        return Err(CliError::new(
            "invalid_why_options",
            format!("tick must be <= {MAX_TICKS}"),
            json!({ "tick": tick, "max_tick": MAX_TICKS }),
        ));
    }

    let scene_full = project.scene_path(&scene_rel)?;
    let scene_bytes = read_bounded(&scene_full, MAX_DOCUMENT_BYTES)?;
    let scene_value: Value =
        serde_json::from_slice(&scene_bytes).map_err(crate::serialization_error)?;

    if crate::toolchain::has_manifest(project.root())
        && let Ok(build) = crate::toolchain::observe_current_build(project.root())
        && let Some(native_str) = build.get("native").and_then(Value::as_str)
    {
        let executable = PathBuf::from(native_str);
        if executable.is_file() {
            let exe_bytes = fs::read(&executable).map_err(|e| CliError::io(&executable, e))?;
            let exe_hash = crate::store::digest(&exe_bytes);
            let work = WorkerRequest {
                pin_world: None,
                mode: DebugMode::Scene,
                world: None,
                session_save: None,
                scene: scene_value,
                seed,
                checkpoint: None,
                actions: actions.clone(),
                device_inputs: device_inputs.clone(),
                ticks: 0,
                assertions: Vec::new(),
                watch: Vec::new(),
                system_watch: None,
                replay_hashes: None,
                baseline_hash: None,
                explain: Some(ExplainWorkerRequest {
                    tick,
                    pointer: request.pointer.clone(),
                    lookback: request.lookback,
                    depth: request.depth,
                }),
            };
            let output = process::invoke(&executable, &exe_hash, &work, request.timeout_ms)?;
            if let Some(mut report) = output.explain {
                report["source"] = json!({
                    "scene": scene_rel,
                    "scenario": request.scenario,
                    "seed": seed,
                    "execution": "project_build",
                });
                return Ok(report);
            }
        }
    }

    let scene_text = String::from_utf8(scene_bytes).map_err(|e| {
        CliError::new(
            "invalid_scene",
            format!("Scene is not valid UTF-8: {e}"),
            json!({ "scene": scene_rel }),
        )
    })?;
    let scene = parse_scene_for_why(&scene_text)?;
    let mut report = explain_scene_in_process(
        &scene,
        seed,
        &actions,
        device_inputs.as_deref(),
        engine_cli_sim::why::ExplainQuery {
            target_tick: tick,
            pointer: &request.pointer,
            lookback: request.lookback,
            depth: request.depth,
        },
    )?;
    report["source"] = json!({
        "scene": scene_rel,
        "scenario": request.scenario,
        "seed": seed,
        "execution": "in_process",
    });
    Ok(report)
}
