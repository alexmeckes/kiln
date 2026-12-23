//! Backwards-compatible re-export facade over [`engine_cli_playtest`] plus the
//! `Project`-scoped [`run_project_playtest`] entrypoint.

pub use engine_cli_playtest::*;

use crate::project::Project;
use crate::store::SceneStore;
use serde_json::Value;

pub fn run_project_playtest(
    project: &Project,
    request: PlaytestRequest,
) -> Result<Value, CliError> {
    validate_request(&request)?;
    let scene_path = resolve_scene_path(project.root(), request.scene.as_deref())?;
    let _guard = project.observation_guard()?;
    let full_path = project.scene_path(&scene_path)?;
    let store = SceneStore::open_for_observation(&full_path)?;
    let mut loaded = store.read_scene_model()?;
    project.hydrate_scene_rigs(&mut loaded.model)?;
    let factory = engine_runtime::installed_application();
    run_scene_playtest_with_factory(&scene_path, &loaded.model, request, factory)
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
            "format_version = 1\nname = \"PlaytestFixture\"\nentry_scene = \"scenes/main.scene.json\"\n",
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
                        "seed": 11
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
                        "seed": 11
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
}
