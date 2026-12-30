//! Backwards-compatible re-export facade over [`engine_cli_playtest`] plus the
//! `Project`-scoped [`run_project_playtest`] entrypoint.

pub use engine_cli_playtest::*;

use crate::project::Project;
use crate::store::{LoadedSceneModel, SceneStore, json_digest};
use crate::toolchain;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// JSON file form of playtest. MCP groups the less frequent fields in config.
pub fn request_schema() -> Value {
    let mut properties = mcp_properties();
    let extra = json!({
        "seeds":{"type":"array","items":{"type":"integer","minimum":0},"maxItems":MAX_PLAYTEST_RUNS},
        "cell_size":{"type":"number","exclusiveMinimum":0,"maximum":10000},
        "plane":{"type":"string","enum":["auto","xy","xz"]},
        "win_value":{},"loss_value":{},
        "goal_entities":{"type":"array","items":{"type":"string"}},
        "hazard_entities":{"type":"array","items":{"type":"string"}},
        "target_points":{"type":"array","items":{"type":"object","required":["label","position"],"additionalProperties":false,"properties":{
            "label":{"type":"string"},"position":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},"radius":{"type":"number"}
        }}},
        "reach_radius":{"type":"number","exclusiveMinimum":0},
        "compare_policies":{"type":"array","items":properties["replay_policy"]},
        "serial":{"type":"boolean"}
    });
    let fields = properties.as_object_mut().unwrap();
    fields.remove("config");
    fields.extend(extra.as_object().unwrap().clone());
    json!({"type":"object","additionalProperties":false,"properties":properties,
        "description":"Playtest deterministic bots over multiple seeds and replay a selected episode. Compare alternatives from a recorded scenario with branch."})
}

pub fn run_project_playtest(
    project: &Project,
    request: PlaytestRequest,
) -> Result<Value, CliError> {
    validate_request(&request)?;
    // An embedded caller has already supplied its factory. In the stock CLI
    // select the game's verified native worker before acquiring any source lock.
    if !engine_runtime::has_application()
        && let Some(result) = toolchain::dispatch_read_only(
            project.root(),
            "playtest",
            serde_json::to_value(&request).map_err(crate::serialization_error)?,
        )
    {
        return result;
    }
    run_local(project, request, None)
}

/// Entered only through the typed project-operation bridge. Do not redispatch
/// from the worker, including when the selected publication changes mid-batch.
pub(crate) fn run_selected(project: &Project, request: PlaytestRequest) -> Result<Value, CliError> {
    validate_request(&request)?;
    with_selected(project, |build| run_local(project, request, Some(build)))
}

pub(crate) fn selected_native_build(project: &Project) -> Result<Value, CliError> {
    let build = toolchain::observe_current_native_build(project.root())?;
    let executable = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|error| CliError::io(project.root(), error))?;
    if !engine_runtime::has_application()
        || build["native"]
            .as_str()
            .and_then(|p| std::fs::canonicalize(p).ok())
            .as_ref()
            != Some(&executable)
    {
        return Err(CliError::new(
            "playtest_build_mismatch",
            "Playtest requires the selected native application",
            json!({"build_id":build["build_id"]}),
        ));
    }
    Ok(build)
}

pub(crate) fn with_selected<T>(
    project: &Project,
    run: impl FnOnce(&Value) -> Result<T, CliError>,
) -> Result<T, CliError> {
    let build = selected_native_build(project)?;
    let report = run(&build)?;
    let current = toolchain::observe_current_native_build(project.root())?;
    if current["build_id"] != build["build_id"] {
        return Err(CliError::new(
            "playtest_build_mismatch",
            "Selected build changed during playtesting",
            json!({"expected":build["build_id"],"actual":current["build_id"]}),
        ));
    }
    Ok(report)
}

#[derive(serde::Deserialize)]
struct SourceRevisions {
    scene: String,
    manifest_revision: Option<String>,
    document_revision: String,
}

impl SourceRevisions {
    fn verify_locked(&self, project: &Project) -> Result<(), CliError> {
        let store = SceneStore::open_for_observation(&project.scene_path(&self.scene)?)?;
        if self.manifest_revision != project.manifest_revision()?
            || store.read_revision()? != self.document_revision
        {
            return Err(CliError::new(
                "playtest_source_conflict",
                "The scene or manifest changed during playtesting. Rerun the batch.",
                json!({"path":self.scene,"document_revision":self.document_revision}),
            ));
        }
        Ok(())
    }
}

pub(crate) struct BatchSource {
    revisions: SourceRevisions,
    pub(crate) assets: BTreeSet<String>,
    scripted: bool,
}

impl BatchSource {
    pub(crate) fn observe(
        project: &Project,
        scene: Option<&str>,
    ) -> Result<(Self, LoadedSceneModel), CliError> {
        let guard = project.observation_guard()?;
        let manifest = project.manifest_revision()?;
        let scripted = crate::scripted_runtime::is_scripted_project(project.root());
        if manifest.is_some() && !scripted && !engine_runtime::has_application() {
            return Err(CliError::new(
                "playtest_application_required",
                "A Rust project requires a selected native application. Build it before playtesting.",
                json!({}),
            ));
        }
        let path = resolve_scene_path(project.root(), scene)?;
        let bytes = SceneStore::open_for_observation(&project.scene_path(&path)?)?
            .read_raw_bytes_bounded(crate::store::MAX_DOCUMENT_BYTES)?;
        drop(guard);
        // Parsing and asset discovery may construct a game-supplied registry.
        // Run those callbacks unlocked. The captured bytes and content IDs
        // are immutable, and verify() checks for source edits after execution.
        let mut loaded = crate::store::load_scene_model(&bytes)?;
        let mut assets = project.observe_assets(&loaded.model)?;
        {
            let _guard = project.observation_guard()?;
            project.observe_rigs_locked(&mut loaded.model, &mut assets)?;
        }
        let document_revision = loaded.document_revision.clone();
        Ok((
            Self {
                revisions: SourceRevisions {
                    scene: path,
                    manifest_revision: manifest,
                    document_revision,
                },
                assets,
                scripted,
            },
            loaded,
        ))
    }

    pub(crate) fn metadata(&self, build: Option<&Value>) -> Result<Value, CliError> {
        let factory = engine_runtime::installed_application();
        let identities = serde_json::to_value(
            engine_runtime::application_identities().map_err(crate::runtime_error)?,
        )
        .map_err(crate::serialization_error)?;
        if let Some(build) = build
            && (identities["simulation"] != build["identities"]["simulation"]
                || identities["authoring"] != build["identities"]["authoring"])
        {
            return Err(CliError::new(
                "application_identity_mismatch",
                "The registered application does not match the selected build",
                json!({"actual":identities,"build_id":build["build_id"]}),
            ));
        }
        Ok(json!({
            "scene": self.revisions.scene,
            "document_revision": self.revisions.document_revision,
            "manifest_revision": self.revisions.manifest_revision,
            "assets_digest": json_digest(&self.assets)?,
            "runtime": if factory.is_some() { "rust" } else if self.scripted { "scripted" } else { "bundled" },
            "execution": if build.is_some() { "project_build" } else if factory.is_some() { "embedded" } else { "in_process" },
            "build_id": build.map(|value| &value["build_id"]),
            "identities": identities,
        }))
    }

    pub(crate) fn verify(&self, project: &Project) -> Result<(), CliError> {
        let _guard = project.observation_guard()?;
        self.revisions.verify_locked(project)?;
        for id in &self.assets {
            project.verify_asset_unchanged(id)?;
        }
        Ok(())
    }
}

fn run_local(
    project: &Project,
    request: PlaytestRequest,
    build: Option<&Value>,
) -> Result<Value, CliError> {
    let path = request.scene.clone();
    with_observed_scene(project, path.as_deref(), build, |path, loaded| {
        let mut report = run_scene_playtest_with_factory(
            path,
            &loaded.model,
            request,
            engine_runtime::installed_application(),
        )?;
        if let Some(replay) = report.get_mut("replay")
            && replay.get("scenario").is_some()
        {
            verify_replay(project, loaded, replay)?;
        }
        Ok(report)
    })
}

/// Capture source bytes under observation, then release the guard before any
/// application callbacks. Recheck source, build identities and asset IDs.
pub(crate) fn with_observed_scene(
    project: &Project,
    path: Option<&str>,
    build: Option<&Value>,
    run: impl FnOnce(&str, LoadedSceneModel) -> Result<Value, CliError>,
) -> Result<Value, CliError> {
    let (source, loaded) = BatchSource::observe(project, path)?;
    let metadata = source.metadata(build)?;
    let mut report = run(&source.revisions.scene, loaded)?;
    source.verify(project)?;
    report["source"] = metadata;
    Ok(report)
}

/// Replay through the normal scenario driver with a fresh simulation and no
/// bot. The final assertion pins the state from the parallel episode. Retain
/// the entire boundary trace so a later edit reports its first divergence.
fn verify_replay(
    project: &Project,
    loaded: LoadedSceneModel,
    replay: &mut Value,
) -> Result<(), CliError> {
    let request: crate::scenario::ScenarioRequest =
        serde_json::from_value(replay["scenario"].clone()).map_err(crate::serialization_error)?;
    if json_digest(&request.actions)? != replay["input_digest"] {
        return Err(CliError::new(
            "playtest_input_mismatch",
            "Recorded inputs changed during serialization",
            json!({}),
        ));
    }
    let prepared =
        crate::scenario::PreparedScenario::from_observed_scene(project, request, loaded)?;
    let checked = prepared.execute()?;
    if checked["passed"] != true
        || checked["continuation"]["passed"] != true
        || checked["state_hash"] != replay["final_state_hash"]
    {
        let fault = if checked["fault"].is_null() {
            &checked["continuation"]["fault"]
        } else {
            &checked["fault"]
        };
        return Err(CliError::new(
            "playtest_replay_diverged",
            "The recorded inputs did not reproduce the original state and save continuation.",
            json!({"fault":fault,"input_digest":replay["input_digest"],
                "seed":replay["seed"],"episode_index":replay["episode_index"],
                "expected":replay["final_state_hash"],"actual":checked["state_hash"],
                "continuation_passed":checked["continuation"]["passed"]}),
        ));
    }
    replay["verified"] = json!(true);
    Ok(())
}

/// File creation is a CLI-only choice. MCP and worker calls return data only.
pub(crate) fn run_cli(project: &Project, args: &PlaytestArgs) -> Result<Value, CliError> {
    let request = PlaytestRequest::from_cli_args(args)?;
    let Some(relative) = args.replay_out.as_deref() else {
        return run_project_playtest(project, request);
    };
    if !relative.ends_with(".scenario.json") || request.replay.is_none() {
        return Err(CliError::new(
            "invalid_playtest_request",
            "--replay-out needs a replay selector and a project-relative .scenario.json path.",
            json!({"path":relative}),
        ));
    }
    let destination = crate::project::confined_path(project.root(), relative, true)?;
    let report = run_project_playtest(project, request)?;
    publish_replay(project, relative, destination, report)
}

fn publish_replay(
    project: &Project,
    relative: &str,
    destination: std::path::PathBuf,
    mut report: Value,
) -> Result<Value, CliError> {
    let revisions: SourceRevisions =
        serde_json::from_value(report["source"].clone()).map_err(crate::serialization_error)?;
    let replay = &mut report["replay"];
    if replay["verified"] != true {
        return Err(CliError::new(
            "playtest_replay_unverified",
            "Only a verified episode can be saved as a scenario. Omit --replay-out to inspect the fault.",
            json!({"failure": replay["failure"]}),
        ));
    }
    let mut bytes =
        serde_json::to_vec_pretty(&replay["scenario"]).map_err(crate::serialization_error)?;
    bytes.push(b'\n');
    let _guard = project.observation_guard()?;
    // A writer can commit after the worker verified the run, while its
    // response is in transit. Recheck under the same guard as file creation.
    revisions.verify_locked(project)?;
    let checked = crate::project::confined_path(project.root(), relative, true)?;
    if checked != destination || destination.exists() {
        return Err(CliError::new(
            "playtest_output_exists",
            "Choose a new scenario file. Existing files are never replaced.",
            json!({"path":relative}),
        ));
    }
    crate::store::atomic_write_new(&destination, &bytes)?;
    replay
        .as_object_mut()
        .expect("verified replay")
        .remove("scenario");
    replay["path"] = json!(relative);
    replay["bytes"] = json!(bytes.len());
    replay["sha256"] = json!(crate::store::digest(&bytes));
    Ok(report)
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn cli_and_mcp_kiln_playtest_and_engine_alias_work_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let scenes_dir = dir.path().join("scenes");
        fs::create_dir_all(&scenes_dir).unwrap();
        fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"PlaytestFixture\"\nruntime = \"scripted\"\nentry_scene = \"scenes/main.scene.json\"\n",
        )
        .unwrap();
        let scene = engine_legacy::sample_scene();
        fs::write(
            scenes_dir.join("main.scene.json"),
            serde_json::to_vec_pretty(&scene).unwrap(),
        )
        .unwrap();

        let cli_val = crate::execute(crate::Cli {
            command: crate::Command::Playtest(Box::new(PlaytestArgs {
                project: dir.path().to_path_buf(),
                scene: None,
                request: None,
                policy: BotPolicyKind::Random,
                runs: 8,
                max_ticks: 20,
                seed: 5,
                hold_ticks: 4,
                cell_size: 2.0,
                plane: SpatialPlane::Auto,
                win_pointer: None,
                win_value: None,
                loss_pointer: None,
                loss_value: None,
                score_pointer: None,
                player_entity: None,
                actions: None,
                weights: None,
                replay: None,
                replay_policy: None,
                replay_out: None,
                serial: false,
                compact: true,
            })),
        })
        .unwrap();
        assert_eq!(cli_val["runs"], 8);
        assert_eq!(cli_val["policy"], "random");
        assert_eq!(cli_val["scene"], "scenes/main.scene.json");

        let mut adapter = crate::mcp::McpAdapter::new(dir.path(), dir.path()).unwrap();
        let _init = adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": { "name": "test", "version": "1.0" }
                }
            }))
            .unwrap();
        assert!(
            adapter
                .handle(json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/initialized"
                }))
                .is_none()
        );

        let kiln_resp = adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "kiln_playtest",
                    "arguments": {
                        "policy": "compare",
                        "runs": 4,
                        "max_ticks": 15,
                        "seed": 11,
                        "replay": "first",
                        "replay_policy": "goal_seek"
                    }
                }
            }))
            .unwrap();
        assert_eq!(kiln_resp["result"]["structuredContent"]["ok"], true);
        let kiln_body = &kiln_resp["result"]["structuredContent"]["result"];
        assert_eq!(kiln_body["policy"], "compare");
        assert_eq!(kiln_body["runs_per_policy"], 4);
        assert!(kiln_body["policies"]["goal_seek"].is_object());
        assert!(kiln_body["skill_spread"].is_object());
        assert_eq!(kiln_body["replay"]["verified"], true);
        assert_eq!(kiln_body["replay"]["policy"], "goal_seek");
        assert!(kiln_body["replay"]["scenario"]["playtest"]["hashes"].is_array());
        assert!(cli_val.get("replay").is_none());

        let alias_resp = adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "engine_playtest",
                    "arguments": {
                        "policy": "compare",
                        "runs": 4,
                        "max_ticks": 15,
                        "seed": 11,
                        "replay": "first",
                        "replay_policy": "goal_seek"
                    }
                }
            }))
            .unwrap();
        assert_eq!(
            kiln_resp["result"]["structuredContent"],
            alias_resp["result"]["structuredContent"]
        );
    }

    #[test]
    fn replay_out_is_confined_create_only_and_runs_as_a_normal_scenario() {
        use clap::Parser;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir_all(root.join("tests")).unwrap();
        fs::write(
            root.join("scene.json"),
            serde_json::to_vec(&engine_legacy::sample_scene()).unwrap(),
        )
        .unwrap();
        let run = |dest: &str| {
            let cli = crate::Cli::try_parse_from([
                "kiln",
                "playtest",
                "--project",
                root.to_str().unwrap(),
                "--policy",
                "noop",
                "--runs",
                "1",
                "--max-ticks",
                "3",
                "--replay",
                "first",
                "--replay-out",
                dest,
            ])
            .unwrap();
            crate::execute(cli)
        };
        for bad in [
            "../outside.scenario.json",
            "scene.json",
            "/bad.scenario.json",
        ] {
            assert!(run(bad).is_err(), "{bad}");
        }
        assert!(!dir.path().join("outside.scenario.json").exists());
        let path = "tests/probe.scenario.json";
        let result = run(path).unwrap();
        let replay = &result["replay"];
        let bytes = fs::read(root.join(path)).unwrap();
        assert_eq!(replay["sha256"], crate::store::digest(&bytes));
        assert_eq!(replay["bytes"], bytes.len());
        assert_eq!(replay["path"], path);
        assert!(replay.get("scenario").is_none());
        let request: crate::scenario::ScenarioRequest = serde_json::from_slice(&bytes).unwrap();
        let project = Project::open(&root).unwrap();
        let hash = &request.playtest.as_ref().unwrap().hashes.as_ref().unwrap()[1];
        let fork = project
            .branch(
                serde_json::from_value(json!({
                    "scenario":path, "at":1, "expected_state_hash":hash,
                    "candidates":[{"id":"wait","actions":{},"ticks":2}], "replay":"wait"
                }))
                .unwrap(),
            )
            .unwrap();
        assert_eq!(fork["replay"]["verified"], true);
        assert_eq!(
            fork["candidates"][0]["state_hash"],
            replay["final_state_hash"]
        );
        assert_eq!(fs::read(root.join(path)).unwrap(), bytes);
        let checked = project.scenario(request).unwrap();
        assert_eq!(checked["passed"], true);
        assert_eq!(checked["state_hash"], replay["final_state_hash"]);
        assert_eq!(checked["continuation"]["passed"], true);
        fs::write(root.join(path), "user edits").unwrap();
        assert_eq!(run(path).unwrap_err().code, "playtest_output_exists");
        assert_eq!(fs::read_to_string(root.join(path)).unwrap(), "user edits");
    }

    #[test]
    fn replay_publication_rechecks_edits_after_worker_verification() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let project = Project::open(root).unwrap();
        let bytes = serde_json::to_vec(&engine_legacy::sample_scene()).unwrap();
        fs::write(root.join("scene.json"), &bytes).unwrap();
        let request = PlaytestRequest {
            runs: 1,
            max_ticks: 3,
            replay: Some(ReplaySelector::First),
            ..Default::default()
        };
        let report = run_project_playtest(&project, request).unwrap();
        assert_eq!(report["replay"]["verified"], true);
        let file = "stale.scenario.json";
        for changed in ["scene.json", "engine.toml"] {
            fs::write(root.join("scene.json"), &bytes).unwrap();
            fs::write(root.join(changed), "changed").unwrap();
            let err = publish_replay(&project, file, root.join(file), report.clone()).unwrap_err();
            assert_eq!(err.code, "playtest_source_conflict", "{changed}");
            assert!(!root.join(file).exists());
        }
    }

    #[test]
    fn zero_config_playtest_on_scripted_arcade_detects_pointers_actions_and_skill_spread() {
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let project_dir = repo_root.join("examples/scripted-arcade");
        let project = crate::project::Project::open(&project_dir).unwrap();

        let req = PlaytestRequest {
            policy: BotPolicyKind::Compare,
            runs: 3,
            max_ticks: 240,
            seed: 1,
            ..Default::default()
        };
        let val = run_project_playtest(&project, req.clone()).unwrap();
        let report: ComparePlaytestReport = serde_json::from_value(val.clone()).unwrap();

        assert_eq!(report.scene, "scenes/main.scene.json");
        assert_eq!(report.runs_per_policy, 3);

        let noop = &report.policies["noop"];
        let random = &report.policies["random"];
        let explore = &report.policies["explore"];
        let goal_seek = &report.policies["goal_seek"];

        for p in [noop, random, explore, goal_seek] {
            assert_eq!(
                p.actions_used,
                vec!["dash", "move_down", "move_left", "move_right", "move_up"]
            );
            assert_eq!(
                p.player_entity.as_deref(),
                Some("60000000-0000-4000-8000-000000000010")
            );
            assert_eq!(
                p.win_pointer.as_deref(),
                Some("/resources/engine.script_state@1/globals/status")
            );
            assert_eq!(
                p.loss_pointer.as_deref(),
                Some("/resources/engine.script_state@1/globals/status")
            );
            assert_eq!(
                p.score_pointer.as_deref(),
                Some("/resources/engine.script_state@1/globals/score")
            );
            assert_eq!(p.spatial.plane, "xz");
            assert_eq!(p.outcomes.faults, 0);
        }

        assert_eq!(noop.outcomes.wins, 0);
        assert_eq!(noop.outcomes.timeouts, 3);
        assert!(
            goal_seek.outcomes.win_rate > random.outcomes.win_rate,
            "expected goal_seek ({}) > random ({})",
            goal_seek.outcomes.win_rate,
            random.outcomes.win_rate
        );
        assert!(
            goal_seek.outcomes.wins >= 2,
            "goal_seek wins: {:?}",
            goal_seek.outcomes
        );
        assert!(goal_seek.spatial.unreachable_areas.is_empty());
        assert!(report.skill_spread.purposeful_outperforms_random);
        assert!(report.skill_spread.goal_seek_vs_random_win_delta.unwrap() > 0.0);

        let mut serial_req = req;
        serial_req.runs = 2;
        serial_req.max_ticks = 60;
        let mut parallel_req = serial_req.clone();
        parallel_req.serial = false;
        serial_req.serial = true;

        let mut p_val = run_project_playtest(&project, parallel_req).unwrap();
        let mut s_val = run_project_playtest(&project, serial_req).unwrap();
        for v in [&mut p_val, &mut s_val] {
            v.as_object_mut().unwrap().remove("execution_mode");
            v.as_object_mut().unwrap().remove("workers_used");
            if let Some(policies) = v
                .get_mut("policies")
                .and_then(serde_json::Value::as_object_mut)
            {
                for pol in policies.values_mut() {
                    pol.as_object_mut().unwrap().remove("execution_mode");
                    pol.as_object_mut().unwrap().remove("workers_used");
                }
            }
        }
        assert_eq!(
            serde_json::to_string(&p_val).unwrap(),
            serde_json::to_string(&s_val).unwrap()
        );
    }

    #[test]
    fn zero_config_playtest_on_scaffolded_scripted_2d_and_3d_projects() {
        for (is_3d, expected_plane) in [(false, "xy"), (true, "xz")] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp
                .path()
                .join(if is_3d { "starter-3d" } else { "starter-2d" });
            crate::scripted_runtime::scaffold_scripted(&dir, is_3d).unwrap();
            let project = crate::project::Project::open(&dir).unwrap();
            let val = run_project_playtest(
                &project,
                PlaytestRequest {
                    policy: BotPolicyKind::GoalSeek,
                    runs: 4,
                    max_ticks: 120,
                    seed: 1,
                    ..Default::default()
                },
            )
            .unwrap();
            let report: PolicyPlaytestReport = serde_json::from_value(val).unwrap();
            assert_eq!(report.scene, "scenes/main.scene.json");
            assert_eq!(report.spatial.plane, expected_plane);
            assert_eq!(
                report.outcomes.wins, 4,
                "is_3d={is_3d}: {:?}",
                report.outcomes
            );
            assert_eq!(report.outcomes.faults, 0);
            assert_eq!(report.score_stats.as_ref().unwrap().mean, 100.0);
        }
    }

    #[test]
    fn batch_releases_locks_and_invalidates_edits_to_each_observed_input() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open(dir.path()).unwrap();
        let texture = include_bytes!("../../../test-assets/particles/atlas.png");
        let asset = project.import_asset(texture).unwrap();
        let scene = json!({
            "schema_version":1,"id":"a1000000-0000-4000-8000-000000000000","label":"Batch fixture",
            "entities":{"a1000000-0000-4000-8000-000000000001":{
                "label":"Player","parent":null,"components":{
                    "engine.transform3d@1":{"translation":[0.0,0.0,0.0],"rotation":[0.0,0.0,0.0,1.0],"scale":[1.0,1.0,1.0]},
                    "engine.sprite@1":{"texture":asset["asset_id"],"orientation":"xy"}
                }
            }}
        });
        fs::write(dir.path().join("scene.json"), scene.to_string()).unwrap();
        let req = PlaytestRequest {
            runs: 1,
            max_ticks: 1,
            ..Default::default()
        };
        let (source, _loaded) = BatchSource::observe(&project, req.scene.as_deref()).unwrap();
        assert!(source.assets.contains(asset["asset_id"].as_str().unwrap()));
        source.verify(&project).unwrap();
        // A second connection must be able to take both locks before the
        // original observation is dropped. No sleeps or ordering guesses.
        let (send, receive) = std::sync::mpsc::channel();
        let writer = project.clone();
        let handle = std::thread::spawn(move || {
            let result = writer.set_field(crate::set::SetRequest {
                scene: Some("scene.json".into()),
                entity: "Player".into(),
                component: "engine.transform3d@1".into(),
                pointer: Some("/translation/0".into()),
                value: json!(2.0),
                dry_run: false,
            });
            let _ = send.send(result);
        });
        receive
            .recv_timeout(std::time::Duration::from_secs(15))
            .unwrap()
            .unwrap();
        handle.join().unwrap();
        assert_eq!(
            source.verify(&project).unwrap_err().code,
            "playtest_source_conflict"
        );
        let (source, _) = BatchSource::observe(&project, req.scene.as_deref()).unwrap();
        let asset_path = dir.path().join(asset["path"].as_str().unwrap());
        let mut changed = texture.to_vec();
        changed[0] ^= 1;
        fs::write(&asset_path, changed).unwrap();
        assert_eq!(source.verify(&project).unwrap_err().code, "asset_corrupt");
        fs::write(&asset_path, texture).unwrap();
        fs::write(dir.path().join("engine.toml"), "runtime = \"scripted\"\n").unwrap();
        assert_eq!(
            source.verify(&project).unwrap_err().code,
            "playtest_source_conflict"
        );
    }

    #[test]
    fn a_rust_manifest_cannot_silently_fall_back_to_the_bundled_game() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let project = Project::open(root).unwrap();
        fs::write(
            root.join("scene.json"),
            serde_json::to_vec(&engine_legacy::sample_scene()).unwrap(),
        )
        .unwrap();
        let request = PlaytestRequest {
            max_ticks: 1,
            runs: 1,
            ..Default::default()
        };
        let bundled = run_project_playtest(&project, request.clone()).unwrap();
        assert_eq!(bundled["source"]["runtime"], "bundled");
        let rust_root = root.join("rust-game");
        toolchain::scaffold(&rust_root).unwrap();
        let rust_project = Project::open(&rust_root).unwrap();
        let error = run_project_playtest(&rust_project, request).unwrap_err();
        assert_eq!(error.code, "build_not_fresh", "{error:?}");
        assert!(!rust_root.join("target").exists());
    }

    #[test]
    fn weighted_outliers_preserve_options_and_replay_the_original_inputs() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/scripted-arcade");
        let project = Project::open(&path).unwrap();
        let record = |action: &str| {
            let request = serde_json::from_value(json!({
                "policy":"weighted", "runs":1, "seed":42, "max_ticks":12, "hold_ticks":4,
                "actions":["move_left","move_right"], "weights":{(action):{"weight":1.0,"value":1.0,"hold_ticks":3}},
                "score_pointer":"/resources/engine.script_state@1/globals/score","replay":"first"
            })).unwrap();
            let report = run_project_playtest(&project, request).unwrap();
            let replay = &report["replay"];
            assert_eq!(report["source"]["runtime"], "scripted");
            assert_eq!(replay["verified"], true);
            assert_eq!(replay["scenario"]["actions"][0]["actions"][action], 1.0);
            assert_eq!(
                replay["scenario"]["playtest"]["hashes"]
                    .as_array()
                    .unwrap()
                    .len(),
                13
            );
            let recipe = report["outliers"]["highest_score"]["replay"].clone();
            let mut rerun: PlaytestRequest = serde_json::from_value(recipe).unwrap();
            assert_eq!(rerun.runs, 1);
            assert!(rerun.weights.contains_key(action));
            rerun.replay = Some(ReplaySelector::First);
            assert_eq!(
                run_project_playtest(&project, rerun).unwrap()["replay"],
                *replay
            );
            let scenario = serde_json::from_value(replay["scenario"].clone()).unwrap();
            let proof = crate::scenario::PreparedScenario::observe(&project, scenario)
                .unwrap()
                .execute()
                .unwrap();
            assert_eq!(proof["passed"], true);
            assert_eq!(proof["continuation"]["passed"], true);
            assert_eq!(proof["snapshot"]["state_hash"], replay["final_state_hash"]);
            replay["input_digest"].clone()
        };
        assert_ne!(record("move_left"), record("move_right"));
    }

    #[test]
    fn a_transient_divergence_invalidates_the_replay_even_when_the_final_hash_matches() {
        let project = Project::open(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/scripted-arcade"),
        )
        .unwrap();
        let request = PlaytestRequest {
            policy: BotPolicyKind::Noop,
            runs: 1,
            max_ticks: 6,
            replay: Some(ReplaySelector::First),
            ..Default::default()
        };
        let (source, loaded) = BatchSource::observe(&project, request.scene.as_deref()).unwrap();
        let mut report =
            run_scene_playtest_with_factory(&source.revisions.scene, &loaded.model, request, None)
                .unwrap();
        let replay = &mut report["replay"];
        assert_eq!(replay["verified"], false);
        assert_eq!(
            replay["scenario"]["playtest"]["hashes"][6],
            replay["final_state_hash"]
        );
        replay["scenario"]["playtest"]["hashes"][2] = json!("0".repeat(64));
        let error = verify_replay(&project, loaded, replay).unwrap_err();
        assert_eq!(error.code, "playtest_replay_diverged");
        assert_eq!(error.details["fault"]["input_boundary"], 2);
        assert_eq!(replay["verified"], false);
    }

    #[test]
    fn compare_records_the_same_winner_serially_and_in_parallel() {
        let root =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/scripted-arcade");
        let project = Project::open(&root).unwrap();
        let mut request = PlaytestRequest {
            policy: BotPolicyKind::Compare,
            runs: 4,
            max_ticks: 240,
            replay: Some(ReplaySelector::FastestWin),
            replay_policy: Some(BotPolicyKind::GoalSeek),
            ..Default::default()
        };
        let first = run_project_playtest(&project, request.clone()).unwrap();
        assert_eq!(first["replay"]["verified"], true);
        assert_eq!(
            first["replay"]["seed"],
            first["policies"]["goal_seek"]["outliers"]["fastest_win"]["seed"]
        );
        request.serial = true;
        let serial = run_project_playtest(&project, request).unwrap();
        assert_eq!(first["replay"], serial["replay"]);
    }
}
