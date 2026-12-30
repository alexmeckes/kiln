//! Backwards-compatible re-export facade over [`engine_cli_sim::why`] plus the
//! `Project`-scoped [`execute_project`] entrypoint.

use engine_cli_core::fs::InputScope;
pub use engine_cli_sim::why::*;

use crate::{
    CliError,
    debug::{process, types::*},
    project::Project,
    scenario::{ScenarioMode, ScenarioRequest},
    store::{MAX_DOCUMENT_BYTES, read_bounded},
};
use serde_json::{Value, json};
use std::path::PathBuf;

pub fn request_schema() -> Value {
    json!({
        "type":"object","additionalProperties":false,"required":["pointer"],
        "description":"Trace a snapshot value to its last writer. For a scenario, before_input.boundary locates the preceding checkpoint for branch.",
        "properties":{
            "scene":{"type":"string"},
            "scenario":{"type":"string"},
            "tick":{"type":"integer","minimum":0,"maximum":MAX_TICKS},
            "pointer":{"type":"string"},
            "seed":{"type":"integer","minimum":0},
            "lookback":{"type":"integer","minimum":0,"maximum":MAX_LOOKBACK,"default":DEFAULT_LOOKBACK},
            "depth":{"type":"integer","minimum":1,"maximum":MAX_DEPTH,"default":DEFAULT_DEPTH},
            "timeout_ms":{"type":"integer","minimum":100,"maximum":30000,"default":DEFAULT_TIMEOUT_MS}
        }
    })
}

/// The Studio transport admits only exact recordings, never a local file path
/// or a script supplied outside the saved project.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordingQuery {
    scenario: ScenarioRequest,
    pointer: String,
    boundary: u32,
    document_revision: String,
}

impl Project {
    pub(crate) fn explain_recording(&self, query: RecordingQuery) -> Result<Value, CliError> {
        if query
            .scenario
            .playtest
            .as_ref()
            .and_then(|p| p.hashes.as_ref())
            .is_none()
            || query.scenario.platform.is_some()
        {
            return Err(CliError::new(
                "invalid_playtest",
                "Studio needs a recording with resolved inputs and a hash at every boundary.",
                json!({}),
            ));
        }
        let request = WhyRequest {
            scene: None,
            scenario: None,
            tick: Some(u64::from(query.boundary)),
            pointer: query.pointer,
            seed: None,
            lookback: DEFAULT_LOOKBACK,
            depth: DEFAULT_DEPTH,
            timeout_ms: DEFAULT_TIMEOUT_MS,
        };
        explain(
            self,
            request,
            Some((query.scenario, query.document_revision)),
            InputScope::Project,
        )
    }

    /// Retroactively explain why a snapshot pointer holds its value at a target tick.
    pub fn why(&self, request: WhyRequest) -> Result<Value, CliError> {
        execute_project(self, request)
    }
}

/// Execute `kiln why` against a project (using a built game executable when available,
/// or running directly in-process for stock/scripted scenes).
pub fn execute_project(project: &Project, request: WhyRequest) -> Result<Value, CliError> {
    explain(project, request, None, InputScope::Project)
}

pub(crate) fn explain(
    project: &Project,
    request: WhyRequest,
    recording: Option<(ScenarioRequest, String)>,
    inputs: InputScope,
) -> Result<Value, CliError> {
    validate_explain_params(&request.pointer, request.lookback, request.depth)?;
    if !(100..=30_000).contains(&request.timeout_ms) {
        return Err(CliError::new(
            "invalid_why_options",
            "timeout_ms must be within 100..=30000",
            json!({ "timeout_ms": request.timeout_ms }),
        ));
    }

    if let Some(tick) = request.tick
        && tick > MAX_TICKS as u64
    {
        return Err(CliError::new(
            "invalid_why_options",
            format!("tick must be <= {MAX_TICKS}"),
            json!({"tick":tick,"max_tick":MAX_TICKS}),
        ));
    }
    let manifest_revision = {
        let _guard = project.observation_guard()?;
        project.manifest_revision()?
    };
    let mut expected_document = None;
    let (mut scenario, scenario_revision) = if let Some((scenario, revision)) = recording {
        expected_document = Some(revision);
        (scenario, None)
    } else if let Some(relative) = &request.scenario {
        let full = inputs.resolve(project.root(), relative)?;
        let bytes = read_bounded(&full, MAX_DOCUMENT_BYTES)?;
        let scenario: ScenarioRequest =
            serde_json::from_slice(&bytes).map_err(crate::serialization_error)?;
        (scenario, Some(crate::store::digest(&bytes)))
    } else {
        let path = resolve_scene_path(project.root(), request.scene.as_deref())?;
        let tick = request.tick.ok_or_else(|| {
            CliError::new(
                "invalid_why_options",
                "tick is required when --scenario is not provided",
                json!({"hint":"Pass --tick <N> or --scenario <path>."}),
            )
        })?;
        let scenario = serde_json::from_value(json!({"path":path, "ticks":tick,
            "seed":request.seed.unwrap_or(1),"assertions":[]}))
        .map_err(crate::serialization_error)?;
        (scenario, None)
    };
    if scenario.mode == ScenarioMode::Session {
        return Err(CliError::new(
            "why_session_unsupported",
            "Causal tracing requires a single scene. Use scenario or feedback to replay this world session.",
            json!({"path":scenario.path,"mode":scenario.mode}),
        ));
    }
    crate::scenario::validate_replay_inputs(&scenario)?;
    let tick = request.tick.unwrap_or(u64::from(scenario.ticks));
    if scenario.playtest.is_some()
        && (request.scene.as_ref().is_some_and(|s| s != &scenario.path)
            || request.seed.is_some_and(|seed| seed != scenario.seed)
            || tick > u64::from(scenario.ticks))
    {
        return Err(CliError::new(
            "invalid_playtest",
            "A recording requires its original scene, seed and a boundary within the tape",
            json!({"path":scenario.path,"seed":scenario.seed,"ticks":scenario.ticks}),
        ));
    }
    if let Some(scene) = &request.scene {
        scenario.path = scene.clone();
    }
    if let Some(seed) = request.seed {
        scenario.seed = seed;
    }
    if tick > MAX_TICKS as u64 {
        return Err(CliError::new(
            "invalid_why_options",
            format!("tick must be <= {MAX_TICKS}"),
            json!({ "tick": tick, "max_tick": MAX_TICKS }),
        ));
    }
    let selected = if manifest_revision.is_some()
        && !crate::scripted_runtime::is_scripted_project(project.root())
        && !engine_runtime::has_application()
    {
        Some(crate::toolchain::observe_current_native_build(
            project.root(),
        )?)
    } else {
        None
    };

    let mut assets = std::collections::BTreeSet::new();
    let loaded = {
        let _guard = project.observation_guard()?;
        let path = project.scene_path(&scenario.path)?;
        let store = crate::store::SceneStore::open_for_observation(&path)?;
        let mut loaded = store.read_source_scene_model()?;
        project.observe_rigs_locked(&mut loaded.model, &mut assets)?;
        loaded
    };
    if expected_document
        .as_ref()
        .is_some_and(|revision| revision != &loaded.document_revision)
    {
        return Err(CliError::new(
            "why_source_conflict",
            "Refresh the saved scene before explaining this recording.",
            json!({"path":scenario.path}),
        ));
    }

    // The mock host owns its response channel. Use the same resolved actions as
    // scenario/feedback, never the incomplete tape of commands sent to the mock.
    let mut platform_digest = Value::Null;
    if scenario.platform.is_some() {
        if tick > u64::from(scenario.ticks) || scenario.ticks as usize > MAX_TICKS {
            return Err(CliError::new(
                "invalid_why_options",
                "Platform traces must fit the debugger input limit and stay within the resolved tape",
                json!({"ticks":scenario.ticks}),
            ));
        }
        scenario.response = None;
        let result = if let Some(result) = crate::toolchain::dispatch_read_only(
            project.root(),
            "scenario",
            serde_json::to_value(&scenario).map_err(crate::serialization_error)?,
        ) {
            result?
        } else {
            crate::scenario::PreparedScenario::observe(project, scenario)?.execute()?
        };
        if !result["fault"].is_null() || !result["resolved_request"].is_object() {
            return Err(CliError::new(
                "why_platform_unresolved",
                "Platform host did not produce a verified input tape",
                json!({"fault":result["fault"]}),
            ));
        }
        platform_digest = result["resolved_request_sha256"].clone();
        scenario = serde_json::from_value(result["resolved_request"].clone())
            .map_err(crate::serialization_error)?;
    }
    let explain = ExplainWorkerRequest {
        tick,
        pointer: request.pointer,
        lookback: request.lookback,
        depth: request.depth,
        playtest: scenario.playtest,
    };
    let mut report = if let Some(build) = &selected {
        let executable = build["native"].as_str().map(PathBuf::from).ok_or_else(|| {
            CliError::new(
                "build_missing",
                "Native application is unavailable",
                json!({}),
            )
        })?;
        let exe_hash = crate::store::file_digest(&executable)?;
        let work = WorkerRequest {
            pin_world: None,
            mode: DebugMode::Scene,
            world: None,
            session_save: None,
            scene: serde_json::to_value(&loaded.model).map_err(crate::serialization_error)?,
            seed: scenario.seed,
            checkpoint: None,
            actions: scenario.actions,
            device_inputs: scenario.device_inputs,
            ticks: 0,
            assertions: Vec::new(),
            watch: Vec::new(),
            system_watch: None,
            replay_hashes: None,
            baseline_hash: None,
            explain: Some(explain),
        };
        let output = process::invoke_with_timeout_limit(
            &executable,
            &exe_hash,
            &work,
            request.timeout_ms,
            30_000,
        )
        .map_err(|error| {
            if error.code == "debug_worker_rejected"
                && error.details["code"] == "playtest_divergence"
            {
                CliError::new(
                    "playtest_divergence",
                    "The recorded state first differs at this input boundary",
                    error.details["details"].clone(),
                )
            } else {
                error
            }
        })?;
        let current = crate::toolchain::observe_current_native_build(project.root())?;
        if current["build_id"] != build["build_id"] {
            return Err(CliError::new(
                "why_build_changed",
                "Selected application changed during causal replay",
                json!({}),
            ));
        }
        output.explain.ok_or_else(|| {
            CliError::new(
                "debug_worker_protocol",
                "Worker omitted the causal explanation",
                json!({}),
            )
        })?
    } else {
        explain_recorded_scene(
            &loaded.model,
            scenario.seed,
            &scenario.actions,
            scenario.device_inputs.as_deref(),
            explain.playtest.as_ref(),
            ExplainQuery {
                target_tick: tick,
                pointer: &explain.pointer,
                lookback: explain.lookback,
                depth: explain.depth,
            },
        )?
    };
    let _guard = project.observation_guard()?;
    let current =
        crate::store::SceneStore::open_for_observation(&project.scene_path(&scenario.path)?)?
            .read_revision()?;
    let mut changed =
        current != loaded.document_revision || project.manifest_revision()? != manifest_revision;
    if let (Some(relative), Some(revision)) = (&request.scenario, &scenario_revision) {
        let path = inputs.resolve(project.root(), relative)?;
        changed |= crate::store::bounded_file_digest(&path, MAX_DOCUMENT_BYTES)?.0 != *revision;
    }
    if changed {
        return Err(CliError::new(
            "why_source_conflict",
            "The scene, manifest or recording changed during causal replay",
            json!({"path":scenario.path}),
        ));
    }
    for id in &assets {
        project.verify_asset_unchanged(id)?;
    }
    report["source"] = json!({
        "scene":scenario.path, "document_revision":loaded.document_revision,
        "manifest_revision":manifest_revision,
        "scenario":request.scenario, "scenario_revision":scenario_revision,
        "seed":scenario.seed, "platform_request_sha256":platform_digest,
        "execution":if selected.is_some() { "project_build" } else { "in_process" },
        "build_id":selected.map(|b| b["build_id"].clone()),
    });
    Ok(report)
}

#[cfg(test)]
mod replay_tests {
    use super::*;
    use crate::scenario::PreparedScenario;
    use std::fs;

    fn query(tick: Option<u64>) -> WhyRequest {
        WhyRequest {
            scene: None,
            scenario: Some("recording.scenario.json".into()),
            tick,
            seed: None,
            pointer: "/tick".into(),
            lookback: 120,
            depth: 2,
            timeout_ms: 5000,
        }
    }

    #[test]
    fn why_checks_scene_recording_controls_and_every_visited_hash() {
        // Install the pause-aware factory on an isolated thread, as a worker would.
        std::thread::spawn(check_paused_recordings).join().unwrap();
    }

    fn check_paused_recordings() {
        fn game() -> Result<engine_core::EngineBuilder, String> {
            let mut builder = engine_core::EngineBuilder::new();
            builder.add_plugin(engine_features::FeaturesPlugin)?;
            builder.enable_player_controls("pause")?;
            Ok(builder)
        }
        engine_runtime::install_application(game).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let project = Project::open(tmp.path()).unwrap();
        let scene =
            json!({"schema_version":1,"id":uuid::Uuid::new_v4(),"label":"Recording","entities":{}});
        fs::write(tmp.path().join("scene.json"), scene.to_string()).unwrap();
        let path = tmp.path().join("recording.scenario.json");
        let mut tape = json!({
            "path":"scene.json","ticks":3,"seed":7,"checkpoint_at":1,
            "actions":[{"actions":{},"hold":3}],
            "assertions":[{"op":"eq","path":"/tick","value":2}],
            "playtest":{"pauses":[{"at":1,"paused":true},{"at":2,"paused":false}]}
        });
        for start in [0, 4] {
            if start > 0 {
                let mut sim = engine_runtime::Simulation::new(
                    serde_json::from_value(scene.clone()).unwrap(),
                    7,
                )
                .unwrap();
                for _ in 0..start {
                    sim.engine_mut().step(Default::default()).unwrap();
                }
                tape["playtest"]["checkpoint"] = json!(sim.engine().checkpoint().unwrap());
                tape["assertions"][0]["value"] = json!(start + 2);
                tape["playtest"].as_object_mut().unwrap().remove("hashes");
            }
            let prepared =
                PreparedScenario::observe(&project, serde_json::from_value(tape.clone()).unwrap())
                    .unwrap();
            let mut hashes = Vec::new();
            let result = prepared
                .execute_selected_observed(&mut |_, runtime| {
                    hashes.push(runtime.state_hash().unwrap());
                    Ok(())
                })
                .unwrap();
            assert_eq!(result["passed"], true);
            tape["playtest"]["hashes"] = json!(hashes);
            fs::write(&path, tape.to_string()).unwrap();
            for (at, relative_tick) in [0, 1, 1, 2].into_iter().enumerate() {
                let why = project.why(query(Some(at as u64))).unwrap();
                assert_eq!(why["initial_tick"], start);
                assert_eq!(why["requested_boundary"], at);
                assert_eq!(why["requested_tick"], start + relative_tick);
                assert_eq!(why["after"], start + relative_tick);
                if at == 2 {
                    assert_eq!(why["changed_at_boundary"], 1);
                    assert_eq!(why["changed_at_tick"], start + 1);
                }
            }
            let inline = |revision: Value| -> RecordingQuery {
                serde_json::from_value(json!({"scenario":tape, "pointer":"/tick",
                        "boundary":2,"document_revision":revision}))
                .unwrap()
            };
            let revision = project.why(query(None)).unwrap()["source"]["document_revision"].clone();
            let report = project.explain_recording(inline(revision)).unwrap();
            assert_eq!(report["changed_at_boundary"], 1);
            assert_eq!(report["requested_tick"], start + 1);
            assert_eq!(
                project
                    .explain_recording(inline(json!("old")))
                    .unwrap_err()
                    .code,
                "why_source_conflict"
            );
            let mut changed_seed = query(None);
            changed_seed.seed = Some(8);
            assert_eq!(
                project.why(changed_seed).unwrap_err().code,
                "invalid_playtest"
            );
            assert_eq!(
                project.why(query(Some(4))).unwrap_err().code,
                "invalid_playtest"
            );
            tape["playtest"]["hashes"][2] = json!("0".repeat(64));
            fs::write(&path, tape.to_string()).unwrap();
            let error = project.why(query(None)).unwrap_err();
            assert_eq!(error.code, "playtest_divergence");
            assert_eq!(error.details["input_boundary"], 2);
            assert_eq!(error.details["tick"], start + 1);
        }
    }

    #[test]
    fn never_explain_a_session_as_a_single_scene() {
        let tmp = tempfile::tempdir().unwrap();
        let project = Project::open(tmp.path()).unwrap();
        let tape = json!({"mode":"session","path":"world.json","ticks":2,"assertions":[]});
        fs::write(tmp.path().join("recording.scenario.json"), tape.to_string()).unwrap();
        assert_eq!(
            project.why(query(None)).unwrap_err().code,
            "why_session_unsupported"
        );
    }
}
