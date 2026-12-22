use super::cli::validate_request;
use super::telemetry::normalized_shannon_entropy;
use super::*;
use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext, Transform};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::time::Instant;

const PLAYER_ID: &str = "10000000-0000-4000-8000-000000000001";
const GOAL_ID: &str = "10000000-0000-4000-8000-000000000002";
const HAZARD_ID: &str = "10000000-0000-4000-8000-000000000003";
const UNREACHABLE_ID: &str = "10000000-0000-4000-8000-000000000004";
const STATE_RES: &str = "test_arena.state@1";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct TestArenaState {
    phase: String,
    score: u32,
    hp: u32,
    ticks: u32,
}

struct MiniArenaPlugin;
impl Plugin for MiniArenaPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.register_resource(
            STATE_RES,
            TestArenaState {
                phase: "playing".into(),
                score: 0,
                hp: 3,
                ticks: 0,
            },
            |_| Ok(()),
        )?;
        builder.register_action("move_x", "Move X", -1.0, 1.0)?;
        builder.register_action("move_y", "Move Y", -1.0, 1.0)?;
        builder.register_action("dash", "Dash burst", 0.0, 1.0)?;
        builder.register_action("interact", "Collect goal", 0.0, 1.0)?;
        builder.add_system(
            SystemDescriptor::new("test_arena.step")
                .writes(STATE_RES)
                .writes("engine.transform3d@1"),
            step_mini_arena,
        )?;
        Ok(())
    }
}

fn step_mini_arena(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    let state = world
        .resource::<TestArenaState>()
        .ok_or("missing state")?
        .clone();
    if state.phase != "playing" {
        return Ok(());
    }
    let mx = ctx.input.action("move_x");
    let my = ctx.input.action("move_y");
    let dash_mul = if ctx.input.action("dash") > 0.5 {
        1.6
    } else {
        1.0
    };
    let speed = 0.25 * dash_mul;

    let mut p = world
        .get::<Transform>(PLAYER_ID)
        .ok_or("missing player")?
        .translation;
    p[0] = (p[0] + mx * speed).clamp(-10.0, 10.0);
    p[1] = (p[1] + my * speed).clamp(-10.0, 10.0);
    world
        .get_mut::<Transform>(PLAYER_ID)
        .ok_or("missing player mut")?
        .translation = p;

    // Hazard patrols gently along Y near x = 2.0
    let mut h = world
        .get::<Transform>(HAZARD_ID)
        .ok_or("missing hazard")?
        .translation;
    let phase_t = ((ctx.tick % 40) as f32 / 20.0) - 1.0;
    h[1] = phase_t * 1.5;
    world
        .get_mut::<Transform>(HAZARD_ID)
        .ok_or("missing hazard mut")?
        .translation = h;

    let g = world
        .get::<Transform>(GOAL_ID)
        .ok_or("missing goal")?
        .translation;

    let dist_goal = ((p[0] - g[0]).powi(2) + (p[1] - g[1]).powi(2)).sqrt();
    let dist_haz = ((p[0] - h[0]).powi(2) + (p[1] - h[1]).powi(2)).sqrt();

    let st = world
        .resource_mut::<TestArenaState>()
        .ok_or("missing state mut")?;
    st.ticks += 1;
    // Score rewards progress toward the goal
    let progress_pts = (10.0 - dist_goal).max(0.0) as u32;
    if progress_pts > st.score {
        st.score = progress_pts;
    }
    if dist_haz < 1.1 {
        st.hp = 0;
        st.phase = "defeated".into();
    } else if dist_goal < 1.3 {
        st.score += 100;
        st.phase = "victory".into();
    }
    Ok(())
}

fn mini_arena_factory() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(MiniArenaPlugin)?;
    Ok(builder)
}

fn make_entity(label: &str, pos: [f32; 3]) -> EntityDef {
    let mut components = BTreeMap::new();
    components.insert(
        "engine.transform3d@1".into(),
        json!({
            "translation": pos,
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0]
        }),
    );
    EntityDef {
        label: label.into(),
        parent: None,
        components,
    }
}

fn mini_arena_scene() -> Scene {
    let mut entities = BTreeMap::new();
    entities.insert(PLAYER_ID.into(), make_entity("player", [-4.0, 0.0, 0.0]));
    entities.insert(GOAL_ID.into(), make_entity("crystal_goal", [6.0, 0.0, 0.0]));
    entities.insert(
        HAZARD_ID.into(),
        make_entity("sentinel_hazard", [2.0, 0.0, 0.0]),
    );
    entities.insert(
        UNREACHABLE_ID.into(),
        make_entity("secret_vault_goal", [35.0, 35.0, 0.0]),
    );
    Scene {
        schema_version: 1,
        id: "10000000-0000-4000-8000-000000000099".into(),
        label: "Mini Arena".into(),
        entities,
    }
}

#[test]
fn parallel_and_serial_playtest_are_bit_for_bit_identical() {
    let scene = mini_arena_scene();
    let base_req = PlaytestRequest {
        policy: BotPolicyKind::Random,
        runs: 32,
        max_ticks: 80,
        seed: 42,
        hold_ticks: 4,
        plane: SpatialPlane::Xy,
        goal_entities: vec![GOAL_ID.into()],
        hazard_entities: vec![HAZARD_ID.into()],
        serial: false,
        ..Default::default()
    };
    let mut serial_req = base_req.clone();
    serial_req.serial = true;

    let parallel_val = run_scene_playtest_with_factory(
        "scenes/mini.scene.json",
        &scene,
        base_req,
        Some(mini_arena_factory),
    )
    .unwrap();
    let serial_val = run_scene_playtest_with_factory(
        "scenes/mini.scene.json",
        &scene,
        serial_req,
        Some(mini_arena_factory),
    )
    .unwrap();

    let mut p_norm = parallel_val.clone();
    let mut s_norm = serial_val.clone();
    // execution_mode & workers_used are expected to reflect parallel vs serial;
    // every telemetry number, seed, outlier, and spatial cell must match bit-for-bit.
    p_norm.as_object_mut().unwrap().remove("execution_mode");
    p_norm.as_object_mut().unwrap().remove("workers_used");
    s_norm.as_object_mut().unwrap().remove("execution_mode");
    s_norm.as_object_mut().unwrap().remove("workers_used");

    assert_eq!(
        serde_json::to_string(&p_norm).unwrap(),
        serde_json::to_string(&s_norm).unwrap()
    );
}

#[test]
fn compare_mode_shows_skill_spread_and_unreachable_area() {
    let scene = mini_arena_scene();
    let req = PlaytestRequest {
        policy: BotPolicyKind::Compare,
        runs: 24,
        max_ticks: 140,
        seed: 100,
        hold_ticks: 5,
        cell_size: 2.0,
        plane: SpatialPlane::Xy,
        goal_entities: vec![GOAL_ID.into()],
        hazard_entities: vec![HAZARD_ID.into()],
        target_points: vec![TargetPointSpec {
            label: "locked_chamber".into(),
            position: [35.0, 35.0, 0.0],
            radius: Some(2.5),
        }],
        ..Default::default()
    };
    let val = run_scene_playtest_with_factory(
        "scenes/mini.scene.json",
        &scene,
        req,
        Some(mini_arena_factory),
    )
    .unwrap();
    let report: ComparePlaytestReport = serde_json::from_value(val).unwrap();
    assert!(report.policies.contains_key("noop"));
    assert!(report.policies.contains_key("random"));
    assert!(report.policies.contains_key("explore"));
    assert!(report.policies.contains_key("goal_seek"));

    let noop = &report.policies["noop"];
    let random = &report.policies["random"];
    let explore = &report.policies["explore"];
    let goal_seek = &report.policies["goal_seek"];

    // Noop never reaches the goal and times out.
    assert_eq!(noop.outcomes.wins, 0);
    assert_eq!(noop.outcomes.timeouts, 24);
    assert!(noop.pacing_warnings.iter().any(|w| w.code == "all_timeout"));

    // GoalSeek steers around the hazard to the crystal goal and outperforms random!
    assert!(
        goal_seek.outcomes.win_rate > random.outcomes.win_rate,
        "expected goal_seek ({}) > random ({})",
        goal_seek.outcomes.win_rate,
        random.outcomes.win_rate
    );
    assert!(report.skill_spread.purposeful_outperforms_random);
    assert!(report.skill_spread.goal_seek_vs_random_win_delta.unwrap() > 0.0);

    // Explore covers more spatial cells than noop.
    assert!(explore.spatial.visited_cells > noop.spatial.visited_cells);

    // Locked chamber at (35, 35) is beyond the [-10, 10] arena clamp -> flagged unreachable.
    assert!(
        goal_seek
            .spatial
            .unreachable_areas
            .iter()
            .any(|u| u.label == "locked_chamber")
    );
    assert!(
        goal_seek
            .pacing_warnings
            .iter()
            .any(|w| w.code == "unreachable_areas")
    );

    // Fastest win outlier carries a valid reproducible replay spec.
    let fastest = goal_seek
        .outliers
        .fastest_win
        .as_ref()
        .expect("fastest_win");
    assert_eq!(fastest.outcome, EpisodeOutcomeKind::Win);
    assert_eq!(fastest.replay.policy, BotPolicyKind::GoalSeek);
}

#[test]
fn weighted_policy_triggers_dominant_strategy_warning() {
    let mut scene = mini_arena_scene();
    // Move hazard out of the way (x = -9.0) so pressing only move_x=+1 wins every time.
    scene.entities.insert(
        HAZARD_ID.into(),
        make_entity("sentinel_hazard", [-9.0, 9.0, 0.0]),
    );
    let mut weights = BTreeMap::new();
    weights.insert(
        "move_x".into(),
        ActionWeightSpec::Detailed {
            weight: 10.0,
            value: Some(1.0),
            hold_ticks: Some(4),
        },
    );
    let req = PlaytestRequest {
        policy: BotPolicyKind::Weighted,
        runs: 12,
        max_ticks: 100,
        seed: 7,
        plane: SpatialPlane::Xy,
        goal_entities: vec![GOAL_ID.into()],
        hazard_entities: vec![HAZARD_ID.into()],
        weights,
        ..Default::default()
    };
    let val = run_scene_playtest_with_factory(
        "scenes/mini.scene.json",
        &scene,
        req,
        Some(mini_arena_factory),
    )
    .unwrap();
    let report: PolicyPlaytestReport = serde_json::from_value(val).unwrap();
    assert_eq!(report.outcomes.wins, 12);
    assert_eq!(report.outcomes.losses, 0);
    assert!(report.strategy.dominant_strategy.is_some());
    assert_eq!(
        report.strategy.dominant_strategy.as_ref().unwrap().action,
        "move_x"
    );
    assert!(
        report
            .pacing_warnings
            .iter()
            .any(|w| w.code == "dominant_strategy")
    );
    assert!(
        report
            .pacing_warnings
            .iter()
            .any(|w| w.code == "zero_tension")
    );
}

#[test]
fn instant_death_warning_fires_when_spawn_hits_hazard() {
    let mut scene = mini_arena_scene();
    // Place player right next to the hazard for instant death (< 60 ticks).
    scene
        .entities
        .insert(PLAYER_ID.into(), make_entity("player", [2.0, 0.2, 0.0]));
    let req = PlaytestRequest {
        policy: BotPolicyKind::Noop,
        runs: 8,
        max_ticks: 120,
        seed: 1,
        plane: SpatialPlane::Xy,
        goal_entities: vec![GOAL_ID.into()],
        hazard_entities: vec![HAZARD_ID.into()],
        ..Default::default()
    };
    let val = run_scene_playtest_with_factory(
        "scenes/mini.scene.json",
        &scene,
        req,
        Some(mini_arena_factory),
    )
    .unwrap();
    let report: PolicyPlaytestReport = serde_json::from_value(val).unwrap();
    assert_eq!(report.outcomes.losses, 8);
    assert!(report.time_to_first_death.as_ref().unwrap().min < 60.0);
    assert!(
        report
            .pacing_warnings
            .iter()
            .any(|w| w.code == "instant_death")
    );
    assert!(report.outliers.fastest_death.is_some());
}

#[test]
fn two_hundred_parallel_runs_execute_under_one_second() {
    let scene = mini_arena_scene();
    let req = PlaytestRequest {
        policy: BotPolicyKind::Random,
        runs: 200,
        max_ticks: 60,
        seed: 1,
        hold_ticks: 6,
        plane: SpatialPlane::Xy,
        goal_entities: vec![GOAL_ID.into()],
        hazard_entities: vec![HAZARD_ID.into()],
        ..Default::default()
    };
    let start = Instant::now();
    let val = run_scene_playtest_with_factory(
        "scenes/mini.scene.json",
        &scene,
        req,
        Some(mini_arena_factory),
    )
    .unwrap();
    let elapsed = start.elapsed();
    let report: PolicyPlaytestReport = serde_json::from_value(val).unwrap();
    assert_eq!(report.runs, 200);
    assert!(
        elapsed.as_secs_f64() < 1.0,
        "expected 200 parallel runs < 1.0s, took {:.3}s",
        elapsed.as_secs_f64()
    );
}

#[test]
fn shannon_entropy_bounds_and_uniformity() {
    let mut uniform = BTreeMap::new();
    uniform.insert("a".into(), 0.25);
    uniform.insert("b".into(), 0.25);
    uniform.insert("c".into(), 0.25);
    uniform.insert("d".into(), 0.25);
    assert!((normalized_shannon_entropy(&uniform, 4) - 1.0).abs() < 1e-3);

    let mut single = BTreeMap::new();
    single.insert("a".into(), 1.0);
    assert_eq!(normalized_shannon_entropy(&single, 4), 0.0);
}

#[test]
fn passive_win_warning_fires_when_noop_wins_above_threshold() {
    let mut scene = mini_arena_scene();
    // Spawn player right on top of the goal so noop wins automatically.
    scene
        .entities
        .insert(PLAYER_ID.into(), make_entity("player", [6.0, 0.0, 0.0]));
    let req = PlaytestRequest {
        policy: BotPolicyKind::Noop,
        runs: 6,
        max_ticks: 30,
        seed: 1,
        plane: SpatialPlane::Xy,
        goal_entities: vec![GOAL_ID.into()],
        hazard_entities: vec![HAZARD_ID.into()],
        ..Default::default()
    };
    let val = run_scene_playtest_with_factory(
        "scenes/mini.scene.json",
        &scene,
        req,
        Some(mini_arena_factory),
    )
    .unwrap();
    let report: PolicyPlaytestReport = serde_json::from_value(val).unwrap();
    assert_eq!(report.outcomes.wins, 6);
    assert!(report.strategy.dominant_strategy.is_some());
    assert_eq!(
        report.strategy.dominant_strategy.as_ref().unwrap().action,
        "noop"
    );
    assert!(
        report
            .pacing_warnings
            .iter()
            .any(|w| w.code == "passive_win")
    );
}

#[test]
fn validation_rejects_out_of_bounds_options() {
    let bad_runs = PlaytestRequest {
        runs: 0,
        ..Default::default()
    };
    assert_eq!(
        validate_request(&bad_runs).unwrap_err().code,
        "invalid_playtest_request"
    );

    let bad_ptr = PlaytestRequest {
        win_pointer: Some("no_leading_slash".into()),
        ..Default::default()
    };
    assert_eq!(
        validate_request(&bad_ptr).unwrap_err().code,
        "invalid_playtest_request"
    );

    let bad_cell = PlaytestRequest {
        cell_size: -1.0,
        ..Default::default()
    };
    assert_eq!(
        validate_request(&bad_cell).unwrap_err().code,
        "invalid_playtest_request"
    );
}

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

    // 1. CLI execution via `execute(Command::Playtest(...))`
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

    // 2. MCP `kiln_playtest` and backwards-compatible `engine_playtest` alias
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

    // Zero manual pointers, actions, player, goals, hazards, or plane — everything auto-detected.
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

    // Parallel vs serial determinism on the scripted runtime.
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
fn zero_config_playtest_detects_scripted_won_lost_hp_and_score_globals() {
    // 1. Boolean `won` / `lost` + numeric `score` globals.
    let make_scripted_scene = |script_source: &str| {
        let mut entities = BTreeMap::new();
        let mut cam = make_entity("Camera2D", [0.0, 0.0, 0.0]);
        cam.components.insert(
            "engine.camera2d@1".into(),
            json!({ "height": 10.0, "minimum_width": 12.0, "viewport_insets": [0, 0, 0, 0] }),
        );
        cam.components.insert(
            "engine.input_map@1".into(),
            json!({
                "bindings": [
                    { "action": "move_left", "code": "KeyA", "kind": "keyboard", "value": 1 },
                    { "action": "move_right", "code": "KeyD", "kind": "keyboard", "value": 1 }
                ]
            }),
        );
        entities.insert("20000000-0000-4000-8000-000000000001".into(), cam);

        let mut player = make_entity("Hero", [0.0, 0.0, 0.0]);
        player.components.insert(
            "engine.presentation@1".into(),
            json!({ "active": true, "role": "player" }),
        );
        player.components.insert(
            "engine.script@1".into(),
            json!({
                "enabled": true,
                "fuel_limit": 2048,
                "params": {},
                "source": script_source
            }),
        );
        entities.insert("20000000-0000-4000-8000-000000000010".into(), player);

        let mut goal = make_entity("Relic", [2.5, 0.0, 0.0]);
        goal.components.insert(
            "engine.presentation@1".into(),
            json!({ "active": true, "role": "collectible" }),
        );
        entities.insert("20000000-0000-4000-8000-000000000020".into(), goal);

        Scene {
            schema_version: 1,
            id: "20000000-0000-4000-8000-000000000000".into(),
            label: "Scripted Globals Fixture".into(),
            entities,
        }
    };

    let bool_scene = make_scripted_scene(
        r#"
if tick() == 0 {
  game_set("won", false);
  game_set("lost", false);
  game_set("score", 0);
}
let mx = input_axis("move_left", "move_right");
if input_pressed("unbound_debug_hotkey") {
  game_add("score", 1);
}
move_by(mx * 0.25, 0.0);
if get_pos_x() >= 2.0 {
  game_set("score", 250);
  game_set("won", true);
} else if tick() >= 15 && get_pos_x() <= 0.01 {
  game_set("lost", true);
}
"#,
    );

    let win_report: PolicyPlaytestReport = serde_json::from_value(
        run_scene_playtest_with_factory(
            "scenes/bool.scene.json",
            &bool_scene,
            PlaytestRequest {
                policy: BotPolicyKind::GoalSeek,
                runs: 4,
                max_ticks: 60,
                seed: 1,
                ..Default::default()
            },
            None,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        win_report.win_pointer.as_deref(),
        Some("/resources/engine.script_state@1/globals/won")
    );
    assert_eq!(
        win_report.loss_pointer.as_deref(),
        Some("/resources/engine.script_state@1/globals/lost")
    );
    assert_eq!(
        win_report.score_pointer.as_deref(),
        Some("/resources/engine.script_state@1/globals/score")
    );
    assert_eq!(win_report.spatial.plane, "xy");
    assert_eq!(win_report.actions_used, vec!["move_left", "move_right"]);
    assert_eq!(win_report.outcomes.faults, 0);
    assert_eq!(win_report.outcomes.wins, 4);
    assert_eq!(win_report.score_stats.as_ref().unwrap().mean, 250.0);

    let loss_report: PolicyPlaytestReport = serde_json::from_value(
        run_scene_playtest_with_factory(
            "scenes/bool.scene.json",
            &bool_scene,
            PlaytestRequest {
                policy: BotPolicyKind::Noop,
                runs: 4,
                max_ticks: 60,
                seed: 1,
                ..Default::default()
            },
            None,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(loss_report.outcomes.losses, 4);

    // 2. Numeric `won` (0/1) + vital `hp` dropping to 0 (no `status` or `lost`).
    let hp_scene = make_scripted_scene(
        r#"
if tick() == 0 {
  game_set("won", 0);
  game_set("hp", 3);
  game_set("score", 10);
}
let mx = input_axis("move_left", "move_right");
if input_pressed("unbound_debug_hotkey") {
  game_add("score", 1);
}
move_by(mx * 0.25, 0.0);
if get_pos_x() >= 2.0 {
  game_set("score", 500);
  game_set("won", 1);
} else if tick() >= 10 {
  game_add("hp", -1);
}
"#,
    );
    let hp_loss: PolicyPlaytestReport = serde_json::from_value(
        run_scene_playtest_with_factory(
            "scenes/hp.scene.json",
            &hp_scene,
            PlaytestRequest {
                policy: BotPolicyKind::Noop,
                runs: 3,
                max_ticks: 40,
                seed: 1,
                ..Default::default()
            },
            None,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        hp_loss.win_pointer.as_deref(),
        Some("/resources/engine.script_state@1/globals/won")
    );
    assert_eq!(
        hp_loss.loss_pointer.as_deref(),
        Some("/resources/engine.script_state@1/globals/hp")
    );
    assert_eq!(hp_loss.outcomes.losses, 3);
    assert_eq!(hp_loss.outcomes.wins, 0);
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
