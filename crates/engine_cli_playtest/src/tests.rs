use super::cli::validate_request;
use super::telemetry::normalized_shannon_entropy;
use super::*;
use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext, Transform};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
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
fn recording_rejects_invalid_selection_and_reports_an_absent_outlier() {
    for request in [
        json!({"replay":"first","max_ticks":3601}),
        json!({"policy":"compare","replay":"first"}),
        json!({"replay":"first","replay_policy":"noop"}),
        json!({"policy":"compare","replay_policy":"noop"}),
        json!({"policy":"compare","replay":"first","replay_policy":"compare"}),
    ] {
        let request: PlaytestRequest = serde_json::from_value(request).unwrap();
        assert!(validate_request(&request).is_err());
    }
    let request = PlaytestRequest {
        runs: 2,
        max_ticks: 1,
        policy: BotPolicyKind::Noop,
        replay: Some(ReplaySelector::FirstFault),
        ..Default::default()
    };
    let error = run_scene_playtest_with_factory(
        "scene.json",
        &mini_arena_scene(),
        request,
        Some(mini_arena_factory),
    )
    .unwrap_err();
    assert_eq!(error.code, "playtest_replay_unavailable");
}

#[test]
fn failed_attempt_is_separate_from_the_completed_prefix_and_never_a_gameplay_death() {
    fn faulty() -> Result<EngineBuilder, String> {
        let mut builder = mini_arena_factory()?;
        builder.add_system(SystemDescriptor::new("test_arena.fail"), |_, ctx| {
            if ctx.tick >= 3 {
                return Err(format!("injected failure {}", "⚠".repeat(5000)));
            }
            Ok(())
        })?;
        Ok(builder)
    }
    let request = PlaytestRequest {
        runs: 4,
        max_ticks: 8,
        policy: BotPolicyKind::Compare,
        replay_policy: Some(BotPolicyKind::Random),
        replay: Some(ReplaySelector::FirstFault),
        ..Default::default()
    };
    let report =
        run_scene_playtest_with_factory("scene.json", &mini_arena_scene(), request, Some(faulty))
            .unwrap();
    let episode = &report["replay"];
    let random = &report["policies"]["random"];
    assert_eq!(report["passed"], false);
    assert_eq!(random["passed"], false);
    assert_eq!(random["outcomes"]["faults"], 4);
    assert!(random["time_to_first_death"].is_null());
    assert_eq!(episode["episode_index"], 0);
    assert_eq!(episode["verified"], false);
    assert!(episode.get("scenario").is_none());
    assert!(
        episode["failure"]["error"]
            .as_str()
            .unwrap()
            .contains("injected failure")
    );
    assert!(episode["failure"]["input"]["actions"].is_object());
    assert_eq!(episode["failure"]["reproduced"], true);
    assert!(episode["failure"]["divergence"].is_null());
    let diagnostic = episode["failure"]["error"].as_str().unwrap();
    assert!(diagnostic.len() <= 2048 && diagnostic.ends_with("[truncated]"));
    assert_eq!(random["outliers"]["first_fault"]["fault"], diagnostic);
    let completed = episode["completed_actions"].as_array().unwrap().len();
    assert!(completed > 0);
    assert_eq!(episode["completed_inputs"], completed);
    assert_eq!(episode["failure"]["boundary"], completed);
    let hashes = episode["completed_hashes"].as_array().unwrap();
    assert_eq!(hashes.len(), completed + 1);
    assert_eq!(hashes[completed], episode["failure"]["last_completed_hash"]);
    assert_eq!(random["outliers"]["first_fault"]["ticks"], completed);
}

#[test]
fn failure_recheck_distinguishes_different_errors_after_the_same_truncated_prefix() {
    fn different_error() -> Result<EngineBuilder, String> {
        let mut builder = mini_arena_factory()?;
        builder.add_system(SystemDescriptor::new("test_arena.ambiguous"), |_, _| {
            use std::sync::atomic::{AtomicU32, Ordering};
            static ATTEMPTS: AtomicU32 = AtomicU32::new(0);
            let attempt = ATTEMPTS.fetch_add(1, Ordering::Relaxed);
            Err(format!("{} {attempt}", "⚠".repeat(1000)))
        })?;
        Ok(builder)
    }
    let request = PlaytestRequest {
        runs: 1,
        max_ticks: 1,
        policy: BotPolicyKind::Noop,
        replay: Some(ReplaySelector::FirstFault),
        ..Default::default()
    };
    let report = run_scene_playtest_with_factory(
        "scene.json",
        &mini_arena_scene(),
        request,
        Some(different_error),
    )
    .unwrap();
    let failure = &report["replay"]["failure"];
    let divergence = &failure["divergence"];
    assert_eq!(report["passed"], false);
    assert_eq!(failure["boundary"], 0);
    assert_eq!(failure["reproduced"], false);
    assert_eq!(divergence["kind"], "different_fault");
    assert_eq!(failure["error"], divergence["error"]);
    assert_ne!(failure["error_digest"], divergence["error_digest"]);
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
fn fast_snapshot_compare_is_bit_identical_to_fresh_single_policy_runs() {
    let scene = mini_arena_scene();
    let policies = vec![
        BotPolicyKind::Noop,
        BotPolicyKind::Random,
        BotPolicyKind::Explore,
        BotPolicyKind::GoalSeek,
    ];
    let compare_req = PlaytestRequest {
        policy: BotPolicyKind::Compare,
        compare_policies: policies.clone(),
        runs: 12,
        max_ticks: 180,
        seed: 7,
        hold_ticks: 5,
        plane: SpatialPlane::Xy,
        goal_entities: vec![GOAL_ID.into()],
        hazard_entities: vec![HAZARD_ID.into()],
        serial: true,
        ..Default::default()
    };
    let compare_val = run_scene_playtest_with_factory(
        "scenes/mini.scene.json",
        &scene,
        compare_req.clone(),
        Some(mini_arena_factory),
    )
    .unwrap();
    let compare_report: ComparePlaytestReport = serde_json::from_value(compare_val).unwrap();

    for policy in policies {
        let single_req = PlaytestRequest {
            policy,
            compare_policies: Vec::new(),
            ..compare_req.clone()
        };
        let single_val = run_scene_playtest_with_factory(
            "scenes/mini.scene.json",
            &scene,
            single_req,
            Some(mini_arena_factory),
        )
        .unwrap();
        let compare_policy_val =
            serde_json::to_value(&compare_report.policies[policy.as_str()]).unwrap();
        assert_eq!(
            serde_json::to_string(&compare_policy_val).unwrap(),
            serde_json::to_string(&single_val).unwrap(),
            "FastSnapshot-reset compare report diverged from fresh single-policy run for {}",
            policy.as_str()
        );
    }

    // Also verify repeated-seed fast_restore produces exact identical per-seed results
    // and bit-identical Engine::state_hash() and checkpoint().
    let mut sim =
        super::config::build_episode_simulation(&scene, 42, Some(mini_arena_factory), true)
            .unwrap();
    let hash_before = sim.engine().state_hash().unwrap();
    let cp_before = serde_json::to_string(&sim.try_checkpoint().unwrap()).unwrap();
    let snap = sim.engine().fast_snapshot().unwrap();
    for _ in 0..30 {
        let mut actions = BTreeMap::new();
        actions.insert("move_x".into(), 1.0);
        sim.engine_mut()
            .step(engine_core::InputState {
                actions,
                messages: Vec::new(),
            })
            .unwrap();
    }
    assert_ne!(sim.engine().state_hash().unwrap(), hash_before);
    sim.engine_mut().fast_restore(&snap).unwrap();
    assert_eq!(sim.engine().state_hash().unwrap(), hash_before);
    assert_eq!(
        serde_json::to_string(&sim.try_checkpoint().unwrap()).unwrap(),
        cp_before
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

fn large_mini_arena_scene(extra_props: usize) -> Scene {
    let mut scene = mini_arena_scene();
    for idx in 0..extra_props {
        let id = format!("10000000-0000-4000-8000-{:012x}", idx + 0x1000);
        scene.entities.insert(
            id,
            make_entity(
                &format!("prop_{idx}"),
                [(idx % 32) as f32 - 16.0, (idx / 32) as f32 - 16.0, 0.0],
            ),
        );
    }
    scene
}

#[test]
fn playtest_fast_state_tracker_detects_single_entity_divergence_and_preserves_canonical_hashes() {
    let scene = large_mini_arena_scene(120);
    let mut sim_a =
        super::config::build_episode_simulation(&scene, 99, Some(mini_arena_factory), true)
            .unwrap();
    let mut sim_b =
        super::config::build_episode_simulation(&scene, 99, Some(mini_arena_factory), true)
            .unwrap();

    let mut tracker_a = PlaytestStateTracker::new();
    let mut tracker_b = PlaytestStateTracker::new();
    let (changed0, h0) = tracker_a.observe(sim_a.engine()).unwrap();
    assert!(!changed0);
    let (_, h0_b) = tracker_b.observe(sim_b.engine()).unwrap();
    assert_eq!(h0, h0_b);

    for tick in 0..20u32 {
        let mut actions = BTreeMap::new();
        actions.insert("move_x".into(), if tick % 2 == 0 { 1.0 } else { -0.5 });
        let input_a = engine_core::InputState {
            actions: actions.clone(),
            messages: Vec::new(),
        };
        let input_b = engine_core::InputState {
            actions,
            messages: Vec::new(),
        };
        sim_a.engine_mut().step(input_a).unwrap();
        sim_b.engine_mut().step(input_b).unwrap();

        let (ch_a, ha) = tracker_a.observe(sim_a.engine()).unwrap();
        let (ch_b, hb) = tracker_b.observe(sim_b.engine()).unwrap();
        assert!(ch_a && ch_b);
        assert_eq!(ha, hb);
    }
    assert_eq!(tracker_a.observations(), 21);
    assert_eq!(tracker_a.changes(), 20);
    assert_eq!(
        sim_a.engine().state_hash().unwrap(),
        sim_b.engine().state_hash().unwrap()
    );

    // Mutate a single background prop on sim_b -> both fast_state_hash and canonical state_hash detect it!
    let target_prop = format!("10000000-0000-4000-8000-{:012x}", 55 + 0x1000);
    let mutated = sim_b
        .engine()
        .edited_candidate(|w| {
            w.get_mut::<Transform>(&target_prop)
                .ok_or("missing prop")?
                .translation[0] += 1e-4;
            Ok(())
        })
        .unwrap();
    *sim_b.engine_mut() = mutated;
    let (changed_div, h_div) = tracker_b.observe(sim_b.engine()).unwrap();
    assert!(changed_div);
    assert_ne!(tracker_a.last_hash().unwrap(), h_div);
    assert_ne!(
        sim_a.engine().state_hash().unwrap(),
        sim_b.engine().state_hash().unwrap()
    );

    tracker_a.reset();
    assert_eq!(tracker_a.observations(), 0);
    assert_eq!(tracker_a.changes(), 0);
    assert_eq!(tracker_a.last_hash(), None);
}

#[test]
#[ignore = "paired release benchmark: run with --release -- --ignored --nocapture"]
fn bench_1000_entity_multi_seed_playtest_before_vs_after() {
    use std::hint::black_box;

    const EXTRA_PROPS: usize = 996; // 4 core entities + 996 props = 1,000 entities
    const SEEDS: u64 = 6;
    const TICKS_PER_SEED: u32 = 80;

    let scene = large_mini_arena_scene(EXTRA_PROPS);
    assert_eq!(scene.entities.len(), 1000);

    // 1) Verify multi-seed playtest JSON report & pointer detection remain 100% deterministic.
    let req = PlaytestRequest {
        policy: BotPolicyKind::GoalSeek,
        runs: SEEDS as usize,
        max_ticks: TICKS_PER_SEED,
        seed: 10,
        hold_ticks: 4,
        plane: SpatialPlane::Xy,
        goal_entities: vec![GOAL_ID.into()],
        hazard_entities: vec![HAZARD_ID.into()],
        serial: true,
        ..Default::default()
    };
    let report_a = run_scene_playtest_with_factory(
        "scenes/bench1k.scene.json",
        &scene,
        req.clone(),
        Some(mini_arena_factory),
    )
    .unwrap();
    let report_b = run_scene_playtest_with_factory(
        "scenes/bench1k.scene.json",
        &scene,
        req,
        Some(mini_arena_factory),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_string(&report_a).unwrap(),
        serde_json::to_string(&report_b).unwrap()
    );

    // 2) Paired BEFORE vs AFTER multi-seed per-tick state-change fingerprinting benchmark.
    let mut before_changes = 0u64;
    let mut before_final_hashes = Vec::with_capacity(SEEDS as usize);
    let t0 = Instant::now();
    for seed_idx in 0..SEEDS {
        let mut sim = super::config::build_episode_simulation(
            &scene,
            10 + seed_idx,
            Some(mini_arena_factory),
            true,
        )
        .unwrap();
        let mut prev = sim.engine().state_hash().unwrap();
        for tick in 0..TICKS_PER_SEED {
            let mut actions = BTreeMap::new();
            actions.insert("move_x".into(), if (tick / 4) % 2 == 0 { 1.0 } else { 0.5 });
            actions.insert("move_y".into(), if tick % 6 < 3 { 0.25 } else { -0.25 });
            sim.engine_mut()
                .step(engine_core::InputState {
                    actions,
                    messages: Vec::new(),
                })
                .unwrap();
            let cur = black_box(sim.engine().state_hash().unwrap());
            if cur != prev {
                before_changes += 1;
            }
            prev = cur;
        }
        before_final_hashes.push(prev);
    }
    let before_elapsed = t0.elapsed();

    let mut after_changes = 0u64;
    let mut after_final_hashes = Vec::with_capacity(SEEDS as usize);
    let t1 = Instant::now();
    for seed_idx in 0..SEEDS {
        let mut sim = super::config::build_episode_simulation(
            &scene,
            10 + seed_idx,
            Some(mini_arena_factory),
            true,
        )
        .unwrap();
        let mut tracker = PlaytestStateTracker::new();
        let _ = tracker.observe(sim.engine()).unwrap();
        for tick in 0..TICKS_PER_SEED {
            let mut actions = BTreeMap::new();
            actions.insert("move_x".into(), if (tick / 4) % 2 == 0 { 1.0 } else { 0.5 });
            actions.insert("move_y".into(), if tick % 6 < 3 { 0.25 } else { -0.25 });
            sim.engine_mut()
                .step(engine_core::InputState {
                    actions,
                    messages: Vec::new(),
                })
                .unwrap();
            let _ = black_box(tracker.observe(sim.engine()).unwrap());
        }
        after_changes += tracker.changes();
        // Final summary receipt remains canonical `state_hash()`!
        after_final_hashes.push(sim.engine().state_hash().unwrap());
    }
    let after_elapsed = t1.elapsed();

    assert_eq!(before_changes, after_changes);
    assert_eq!(before_final_hashes, after_final_hashes);

    let before_ms = before_elapsed.as_secs_f64() * 1_000.0;
    let after_ms = after_elapsed.as_secs_f64() * 1_000.0;
    let speedup = before_ms / after_ms.max(1e-9);
    println!(
        "[BENCH PLAYTEST: 1000 entities x {SEEDS} seeds x {TICKS_PER_SEED} ticks] BEFORE (state_hash): {before_ms:.2} ms | AFTER (fast_state_hash + canonical final): {after_ms:.2} ms | Speedup: {speedup:.2}x | Changes: {before_changes}=={after_changes} | Final canonical hash[0]: {}",
        after_final_hashes[0]
    );
}

#[test]
fn prepared_scripted_episodes_match_independent_starts_on_every_worker() {
    use engine_runtime::Simulation;
    let scene = Simulation::parse_scene(include_str!(
        "../../../examples/scripted-arcade/scenes/main.scene.json"
    ))
    .unwrap();
    let source = super::config::EpisodeSource::new(&scene, None).unwrap();
    let seeds = [0, 6, 17, 6, u32::MAX as u64, 101];
    let compare = |index: usize| {
        let seed = seeds[index];
        let mut a = Simulation::new(scene.clone(), seed).unwrap();
        let mut b = source.episode(seed, false).unwrap();
        a.engine_mut().set_parallel_systems(false);
        a.engine_mut()
            .set_validation_policy(b.engine().validation_policy())
            .unwrap();
        for tick in 0..=32 {
            if tick == 0 || tick == 16 || tick == 32 {
                assert_eq!(a.try_checkpoint().unwrap(), b.try_checkpoint().unwrap());
                assert_eq!(a.engine().presentation_ref(), b.engine().presentation_ref());
            }
            assert_eq!(
                a.engine().state_hash().unwrap(),
                b.engine().state_hash().unwrap()
            );
            let input = engine_core::InputState {
                actions: BTreeMap::from([
                    ("move_right".into(), 1.),
                    ("dash".into(), if tick < 20 { 1. } else { 0. }),
                ]),
                messages: vec![],
            };
            a.engine_mut().step(input.clone()).unwrap();
            b.engine_mut().step(input).unwrap();
        }
    };
    engine_model::parallel::ParallelPool::global().for_each_chunk(seeds.len(), 1, |chunk| {
        for index in chunk {
            compare(index);
        }
    });
    compare(1);
}

#[test]
fn custom_application_registration_is_fresh_for_probe_and_each_seed() {
    thread_local! { static CALLS: std::cell::Cell<usize> = const {std::cell::Cell::new(0)}; }
    fn factory() -> Result<EngineBuilder, String> {
        CALLS.set(CALLS.get() + 1);
        mini_arena_factory()
    }
    CALLS.set(0);
    let request = PlaytestRequest {
        policy: BotPolicyKind::Random,
        runs: 4,
        max_ticks: 12,
        serial: true,
        ..PlaytestRequest::default()
    };
    let report = run_scene_playtest_with_factory(
        "arena.scene.json",
        &mini_arena_scene(),
        request,
        Some(factory),
    )
    .unwrap();
    assert_eq!(report["passed"], true);
    assert_eq!(CALLS.get(), 5);
}

#[test]
fn authored_roles_override_label_guesses_but_explicit_lists_still_win() {
    let mut scene = mini_arena_scene();
    // Both this untagged hero and the heron sort before the tagged player.
    scene.entities.insert(
        "10000000-0000-4000-8000-000000000000".into(),
        make_entity("Hero", [0.0; 3]),
    );
    for (id, label, role) in [
        (GOAL_ID, "Firefly", "collectible"),
        (HAZARD_ID, "Heron Goal", "hazard"),
        (PLAYER_ID, "Fire pit", "decoration"),
        (UNREACHABLE_ID, "Ferry", "player"),
    ] {
        let entity = scene.entities.get_mut(id).unwrap();
        entity.label = label.into();
        entity.components.insert(
            "engine.presentation@1".into(),
            json!({"active":true,"role":role}),
        );
    }
    let source = super::config::EpisodeSource::new(&scene, Some(mini_arena_factory)).unwrap();
    let resolve =
        |request| super::config::resolve_config("scene.json", &scene, &request, &source).unwrap();
    let inferred = resolve(PlaytestRequest::default());
    assert_eq!(inferred.player_entity.as_deref(), Some(UNREACHABLE_ID));
    assert_eq!(inferred.goal_entities, [GOAL_ID]);
    assert_eq!(inferred.hazard_entities, [HAZARD_ID]);
    let explicit = resolve(PlaytestRequest {
        player_entity: Some(PLAYER_ID.into()),
        hazard_entities: vec![GOAL_ID.into()],
        ..Default::default()
    });
    assert_eq!(explicit.player_entity.as_deref(), Some(PLAYER_ID));
    assert_eq!(explicit.hazard_entities, [GOAL_ID]);
}
