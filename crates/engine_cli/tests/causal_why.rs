use engine_cli::debug::{schema as debug_schema, types::*, worker as debug_worker};
use engine_cli::mcp::{McpAdapter, compact_tool_definitions, tool_definitions};
use engine_cli::project::Project;
use engine_cli::why::{ExplainWorkerRequest, WhyRequest, explain_with_engine_factory};
use engine_core::{
    Component, Engine, EngineBuilder, EntityBatch, InputState, SystemDescriptor, Transform,
    deferred_commands::DeferredCommandsPlugin, messages::Message,
};
use engine_features::{SCRIPT, ScriptComponent, ScriptPlugin};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const SCENE_ID: &str = "a1000000-0000-4000-8000-000000000000";
const PLAYER_ID: &str = "a1000000-0000-4000-8000-000000000001";
const SENTINEL_ID: &str = "a1000000-0000-4000-8000-000000000002";
const BEACON_ID: &str = "a1000000-0000-4000-8000-000000000003";
const SPAWNED_ID: &str = "a1000000-0000-4000-8000-000000000004";

const VELOCITY_KIND: &str = "test.velocity@1";
const COUNTER_RES: &str = "test.counter@1";

#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
struct Velocity {
    vx: f32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
struct CounterRes {
    value: i64,
    last_note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct DamageMsg {
    amount: i64,
}

impl Message for DamageMsg {
    const NAME: &'static str = "test.damage_msg@1";
    fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

fn base_scene(entities: BTreeMap<String, EntityDef>) -> Scene {
    Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Causal Test Scene".into(),
        entities,
    }
}

fn transform_value(x: f32, y: f32, z: f32) -> Value {
    json!({
        "translation": [x, y, z],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0]
    })
}

fn build_two_system_builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.register_action("move_right", "Move right", -1.0, 1.0)
        .unwrap();
    b.register_component::<Velocity>(
        VELOCITY_KIND,
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": { "vx": { "type": "number", "default": 0.0 } }
        }),
        |v| {
            if v.vx.is_finite() {
                Ok(())
            } else {
                Err("non-finite vx".into())
            }
        },
    )
    .unwrap();
    b.add_system(
        SystemDescriptor::new("game.input_velocity").writes(VELOCITY_KIND),
        |world, ctx| {
            let move_r = ctx.input.actions.get("move_right").copied().unwrap_or(0.0);
            if let Some(vel) = world.get_mut::<Velocity>(PLAYER_ID) {
                vel.vx = move_r * 2.0;
            }
            Ok(())
        },
    )
    .unwrap();
    b.add_system(
        SystemDescriptor::new("game.integrate_position")
            .reads(VELOCITY_KIND)
            .writes(engine_model::TRANSFORM),
        |world, _ctx| {
            let vx = world.get::<Velocity>(PLAYER_ID).map_or(0.0, |v| v.vx);
            if vx != 0.0
                && let Some(t) = world.get_mut::<Transform>(PLAYER_ID)
            {
                t.translation[0] += vx;
            }
            Ok(())
        },
    )
    .unwrap();
    b
}

#[test]
fn state_hash_is_bit_identical_with_causal_tracing_off_vs_on() {
    let make_scene = || {
        let mut entities = BTreeMap::new();
        entities.insert(
            PLAYER_ID.into(),
            EntityDef {
                label: "player".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        transform_value(0.0, 0.0, 0.0),
                    ),
                    (VELOCITY_KIND.into(), json!({ "vx": 0.0 })),
                ]),
            },
        );
        entities.insert(
            SENTINEL_ID.into(),
            EntityDef {
                label: "sentinel_ai".into(),
                parent: None,
                components: BTreeMap::from([
                    (engine_model::TRANSFORM.into(), transform_value(3.0, 0.0, 0.0)),
                    (
                        SCRIPT.into(),
                        json!({
                            "enabled": true,
                            "source": "let c = get_global(\"ticks\"); if c == null { set_global(\"ticks\", 1); } else { set_global(\"ticks\", c + 1); } set_pos(3.0 + tick() * 0.5, 0.0, 0.0);",
                            "fuel_limit": 2000,
                            "params": {}
                        }),
                    ),
                ]),
            },
        );
        base_scene(entities)
    };

    let build = || -> Engine {
        let mut b = build_two_system_builder();
        b.add_plugin(DeferredCommandsPlugin).unwrap();
        b.add_plugin(ScriptPlugin).unwrap();
        b.build(make_scene(), 7).unwrap()
    };

    let mut plain = build();
    let mut causal = build();
    let ptr = format!("/scene/entities/{PLAYER_ID}/components/engine.transform3d@1/translation/0");

    for t in 0..12u64 {
        let mut input = InputState::default();
        if t % 2 == 0 {
            input.actions.insert("move_right".into(), 1.0);
        }
        plain.step(input.clone()).unwrap();
        let (res, _trace) = causal.step_causal(input, &ptr);
        res.unwrap();
        assert_eq!(
            plain.state_hash().unwrap(),
            causal.state_hash().unwrap(),
            "state_hash diverged at tick {}",
            t + 1
        );
    }
}

#[test]
fn attributes_rust_system_write_input_trigger_and_upstream_hop() {
    let mut entities = BTreeMap::new();
    entities.insert(
        PLAYER_ID.into(),
        EntityDef {
            label: "player".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    transform_value(0.0, 0.0, 0.0),
                ),
                (VELOCITY_KIND.into(), json!({ "vx": 0.0 })),
            ]),
        },
    );
    let scene = base_scene(entities);
    let scene_a = scene.clone();
    let scene_b = scene;

    let mut actions = vec![InputState::default(); 5];
    actions[4].actions.insert("move_right".into(), 1.0);

    let ptr = format!("/scene/entities/{PLAYER_ID}/components/engine.transform3d@1/translation/0");
    let report = explain_with_engine_factory(
        move || build_two_system_builder().build(scene_a.clone(), 1),
        move |cp| build_two_system_builder().restore_checkpoint(scene_b.clone(), cp),
        &actions,
        5,
        &ptr,
        120,
        2,
    )
    .unwrap();

    assert_eq!(report["status"], "explained");
    assert_eq!(report["requested_tick"], 5);
    assert_eq!(report["changed_at_tick"], 5);
    assert_eq!(report["before"], json!(0.0));
    assert_eq!(report["after"], json!(2.0));
    assert_eq!(report["writer"]["kind"], "system");
    assert_eq!(report["writer"]["system"], "game.integrate_position");
    assert_eq!(
        report["triggers"]["inputs"]["actions"]["move_right"],
        json!(1.0)
    );

    let upstream = report["triggers"]["upstream_changes"].as_array().unwrap();
    assert!(
        upstream.iter().any(|u| {
            u["system"] == "game.input_velocity"
                && u["name"] == VELOCITY_KIND
                && u["matches_declared_read"] == true
        }),
        "expected upstream velocity write from game.input_velocity, got {upstream:?}"
    );
    let chain = report["causal_chain"].as_array().unwrap();
    assert_eq!(chain.len(), 2);
    assert_eq!(chain[1]["kind"], "upstream_write");
    assert_eq!(chain[1]["system"], "game.input_velocity");
    let summary = report["summary"].as_str().unwrap();
    assert!(summary.contains("game.integrate_position"), "{summary}");
    assert!(summary.contains("move_right"), "{summary}");
}

#[test]
fn attributes_exact_script_entity_and_label_among_multiple_scripts() {
    let mut entities = BTreeMap::new();
    entities.insert(
        BEACON_ID.into(),
        EntityDef {
            label: "ambient_beacon".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    transform_value(0.0, 0.0, 0.0),
                ),
                (
                    SCRIPT.into(),
                    json!({
                        "enabled": true,
                        "source": "set_var(\"pulse\", tick()); set_pos(0.0, tick() * 0.1, 0.0);",
                        "fuel_limit": 2000,
                        "params": {}
                    }),
                ),
            ]),
        },
    );
    entities.insert(
        SENTINEL_ID.into(),
        EntityDef {
            label: "sentinel_ai".into(),
            parent: None,
            components: BTreeMap::from([
                (engine_model::TRANSFORM.into(), transform_value(5.0, 0.0, 0.0)),
                (
                    SCRIPT.into(),
                    json!({
                        "enabled": true,
                        "source": "if tick() == 0 { set_global(\"hp\", 20); } if action_pressed(\"move_right\") { set_global(\"hp\", 0); }",
                        "fuel_limit": 2000,
                        "params": {}
                    }),
                ),
            ]),
        },
    );
    let scene = base_scene(entities);
    let build = || {
        let mut b = EngineBuilder::new();
        b.register_action("move_right", "Move right", -1.0, 1.0)
            .unwrap();
        b.add_plugin(ScriptPlugin).unwrap();
        b
    };

    let mut actions = vec![InputState::default(); 6];
    actions[5].actions.insert("move_right".into(), 1.0);

    let scene_a = scene.clone();
    let scene_b = scene;
    let report = explain_with_engine_factory(
        move || build().build(scene_a.clone(), 1),
        move |cp| build().restore_checkpoint(scene_b.clone(), cp),
        &actions,
        6,
        "/resources/engine.script_state@1/globals/hp",
        120,
        2,
    )
    .unwrap();

    assert_eq!(report["status"], "explained");
    assert_eq!(report["changed_at_tick"], 6);
    assert_eq!(report["before"], json!(20));
    assert_eq!(report["after"], json!(0));
    assert_eq!(report["writer"]["kind"], "script");
    assert_eq!(report["writer"]["system"], "features.script_vm");
    assert_eq!(report["writer"]["script_entity"], SENTINEL_ID);
    assert_eq!(report["writer"]["script_label"], "sentinel_ai");
    assert_eq!(report["writer"]["mutation_op"], "set_global");
    assert_eq!(
        report["triggers"]["inputs"]["actions"]["move_right"],
        json!(1.0)
    );
    let summary = report["summary"].as_str().unwrap();
    assert!(summary.contains("sentinel_ai"), "{summary}");
    assert!(summary.contains("features.script_vm"), "{summary}");
}

#[test]
fn attributes_deferred_command_spawn_and_despawn_with_enqueuer_hop() {
    let mut entities = BTreeMap::new();
    entities.insert(
        PLAYER_ID.into(),
        EntityDef {
            label: "spawner_owner".into(),
            parent: None,
            components: BTreeMap::from([(
                engine_model::TRANSFORM.into(),
                transform_value(0.0, 0.0, 0.0),
            )]),
        },
    );
    let scene = base_scene(entities);
    let build = || {
        let mut b = EngineBuilder::new();
        b.add_plugin(DeferredCommandsPlugin).unwrap();
        b.add_system(SystemDescriptor::new("game.spawner"), |world, ctx| {
            // Enqueue spawn on tick 3 (ctx.tick == 3 -> tick_after == 4; flushes at start of tick 5).
            if ctx.tick == 3 {
                let owner = world.entity_lifetime(PLAYER_ID).unwrap();
                let mut batch = EntityBatch::default();
                batch.spawn.insert(
                    SPAWNED_ID.into(),
                    EntityDef {
                        label: "spawned_orb".into(),
                        parent: None,
                        components: BTreeMap::from([(
                            engine_model::TRANSFORM.into(),
                            transform_value(1.0, 2.0, 3.0),
                        )]),
                    },
                );
                world.defer_entity_batch(&owner, batch)?;
            }
            Ok(())
        })
        .unwrap();
        b.add_system(SystemDescriptor::new("game.reaper"), |world, ctx| {
            // Enqueue despawn on tick 7 (flushes at start of tick 9).
            if ctx.tick == 7 && world.contains(SPAWNED_ID) {
                let owner = world.entity_lifetime(PLAYER_ID).unwrap();
                let mut batch = EntityBatch::default();
                batch.despawn.insert(SPAWNED_ID.into());
                world.defer_entity_batch(&owner, batch)?;
            }
            Ok(())
        })
        .unwrap();
        b
    };

    let ptr = format!("/scene/entities/{SPAWNED_ID}");

    // 1. Explain spawn at tick 5 (enqueued during tick 4 -> flushed on tick 5)
    let scene_a = scene.clone();
    let scene_b = scene.clone();
    let spawn_report = explain_with_engine_factory(
        move || build().build(scene_a.clone(), 1),
        move |cp| build().restore_checkpoint(scene_b.clone(), cp),
        &[],
        5,
        &ptr,
        120,
        2,
    )
    .unwrap();

    assert_eq!(spawn_report["status"], "explained");
    assert_eq!(spawn_report["changed_at_tick"], 5);
    assert!(spawn_report["before"].is_null());
    assert_eq!(spawn_report["after"]["label"], "spawned_orb");
    assert_eq!(spawn_report["writer"]["kind"], "deferred_command");
    assert_eq!(spawn_report["writer"]["action"], "spawn");
    assert_eq!(spawn_report["writer"]["owner_entity"], PLAYER_ID);
    let chain = spawn_report["causal_chain"].as_array().unwrap();
    assert_eq!(chain.len(), 2, "expected enqueuer hop in {chain:?}");
    assert_eq!(chain[1]["kind"], "deferred_enqueue");
    assert_eq!(chain[1]["tick"], 4);
    assert_eq!(chain[1]["system"], "game.spawner");

    // 2. Explain despawn queried 3 ticks later (tick 12 -> real despawn at tick 9, enqueued at tick 8 by game.reaper)
    let scene_c = scene.clone();
    let scene_d = scene;
    let despawn_report = explain_with_engine_factory(
        move || build().build(scene_c.clone(), 1),
        move |cp| build().restore_checkpoint(scene_d.clone(), cp),
        &[],
        12,
        &ptr,
        120,
        2,
    )
    .unwrap();

    assert_eq!(despawn_report["status"], "explained");
    assert_eq!(despawn_report["requested_tick"], 12);
    assert_eq!(despawn_report["changed_at_tick"], 9);
    assert_eq!(despawn_report["walkback_ticks"], 3);
    assert_eq!(despawn_report["before"]["label"], "spawned_orb");
    assert!(despawn_report["after"].is_null());
    assert_eq!(despawn_report["writer"]["kind"], "deferred_command");
    assert_eq!(despawn_report["writer"]["action"], "despawn");
    assert_eq!(despawn_report["causal_chain"][1]["tick"], 8);
    assert_eq!(despawn_report["causal_chain"][1]["system"], "game.reaper");
}

#[test]
fn retroactive_walkback_handles_distant_and_oscillating_changes_and_lookback_bounds() {
    let scene = base_scene(BTreeMap::new());
    let build = || {
        let mut b = EngineBuilder::new();
        b.register_resource(COUNTER_RES, CounterRes::default(), |_| Ok(()))
            .unwrap();
        b.add_system(
            SystemDescriptor::new("game.spike_at_12").writes(COUNTER_RES),
            |world, ctx| {
                // Non-monotonic: 0 -> 10 at tick 5 (ctx.tick==4), 10 -> 42 at tick 12 (ctx.tick==11)
                if ctx.tick == 4 {
                    world.resource_mut::<CounterRes>().unwrap().value = 10;
                } else if ctx.tick == 11 {
                    world.resource_mut::<CounterRes>().unwrap().value = 42;
                }
                Ok(())
            },
        )
        .unwrap();
        b
    };

    let ptr = format!("/resources/{COUNTER_RES}/value");

    // Queried at tick 60 with lookback 120 -> finds exact transition at tick 12 (10 -> 42).
    let scene_a = scene.clone();
    let scene_b = scene.clone();
    let report = explain_with_engine_factory(
        move || build().build(scene_a.clone(), 1),
        move |cp| build().restore_checkpoint(scene_b.clone(), cp),
        &[],
        60,
        &ptr,
        120,
        2,
    )
    .unwrap();

    assert_eq!(report["status"], "explained");
    assert_eq!(report["requested_tick"], 60);
    assert_eq!(report["changed_at_tick"], 12);
    assert_eq!(report["walkback_ticks"], 48);
    assert_eq!(report["before"], json!(10));
    assert_eq!(report["after"], json!(42));
    assert_eq!(report["writer"]["kind"], "system");
    assert_eq!(report["writer"]["system"], "game.spike_at_12");

    // Queried at tick 60 with narrow lookback 10 -> unchanged_within_lookback [50, 60].
    let scene_c = scene.clone();
    let scene_d = scene;
    let bounded = explain_with_engine_factory(
        move || build().build(scene_c.clone(), 1),
        move |cp| build().restore_checkpoint(scene_d.clone(), cp),
        &[],
        60,
        &ptr,
        10,
        2,
    )
    .unwrap();

    assert_eq!(bounded["status"], "unchanged_within_lookback");
    assert!(bounded["changed_at_tick"].is_null());
    assert_eq!(bounded["lookback_window"], json!([50, 60]));
    assert_eq!(bounded["after"], json!(42));
}

#[test]
fn captures_typed_message_emit_and_consume_in_triggers() {
    let scene = base_scene(BTreeMap::new());
    let build = || {
        let mut b = EngineBuilder::new();
        b.register_resource(COUNTER_RES, CounterRes::default(), |_| Ok(()))
            .unwrap();
        b.register_message::<DamageMsg>().unwrap();
        b.add_system(SystemDescriptor::new("game.producer"), |world, ctx| {
            if ctx.tick == 0 {
                let _ = world.subscribe_messages::<DamageMsg>(None)?;
                world.publish_message(DamageMsg { amount: 15 })?;
            }
            Ok(())
        })
        .unwrap();
        b.add_system(
            SystemDescriptor::new("game.consumer").writes(COUNTER_RES),
            |world, _ctx| {
                // Subscription ID 1 was created on tick 0; messages become readable on tick 1.
                if let Ok(deliveries) =
                    world.read_messages::<DamageMsg>(serde_json::from_value(json!(1)).unwrap(), 16)
                    && let Some(last) = deliveries.last()
                {
                    let total: i64 = deliveries.iter().map(|d| d.payload.amount).sum();
                    let seq = last.sequence;
                    world.acknowledge_messages::<DamageMsg>(
                        serde_json::from_value(json!(1)).unwrap(),
                        seq,
                    )?;
                    world.resource_mut::<CounterRes>().unwrap().value += total;
                }
                Ok(())
            },
        )
        .unwrap();
        b
    };

    let scene_a = scene.clone();
    let scene_b = scene;
    let ptr = format!("/resources/{COUNTER_RES}/value");
    let report = explain_with_engine_factory(
        move || build().build(scene_a.clone(), 1),
        move |cp| build().restore_checkpoint(scene_b.clone(), cp),
        &[],
        2,
        &ptr,
        120,
        2,
    )
    .unwrap();

    assert_eq!(report["status"], "explained");
    assert_eq!(report["changed_at_tick"], 2);
    assert_eq!(report["before"], json!(0));
    assert_eq!(report["after"], json!(15));
    assert_eq!(report["writer"]["system"], "game.consumer");
    let consumed = report["triggers"]["messages_consumed"].as_array().unwrap();
    assert!(
        consumed
            .iter()
            .any(|m| m["channel"] == "test.damage_msg@1" && m["count"] == 1),
        "expected consumed DamageMsg in triggers, got {consumed:?}"
    );
}

fn write_scripted_project(root: &Path) {
    let scenes = root.join("scenes");
    let tests_dir = root.join("tests");
    fs::create_dir_all(&scenes).unwrap();
    fs::create_dir_all(&tests_dir).unwrap();
    let scene = json!({
        "schema_version": 1,
        "id": SCENE_ID,
        "label": "Scripted Demo",
        "entities": {
            SENTINEL_ID: {
                "label": "sentinel_ai",
                "parent": null,
                "components": {
                    "engine.transform3d@1": transform_value(0.0, 0.0, 0.0),
                    "engine.script@1": {
                        "enabled": true,
                        "source": "if tick() == 0 { set_global(\"hp\", 20); } if tick() == 4 { set_global(\"hp\", 0); }",
                        "fuel_limit": 2000,
                        "params": {}
                    }
                }
            }
        }
    });
    fs::write(
        scenes.join("main.scene.json"),
        serde_json::to_vec_pretty(&scene).unwrap(),
    )
    .unwrap();
    let scenario = json!({
        "path": "scenes/main.scene.json",
        "ticks": 10,
        "seed": 1,
        "actions": [],
        "assertions": []
    });
    fs::write(
        tests_dir.join("smoke.scenario.json"),
        serde_json::to_vec_pretty(&scenario).unwrap(),
    )
    .unwrap();
}

#[test]
fn end_to_end_project_why_mcp_alias_and_debugger_explain() {
    let dir = tempfile::tempdir().unwrap();
    write_scripted_project(dir.path());

    // 1. Project::why with --scenario (retroactive walkback from tick 10 -> tick 5)
    let project = Project::open(dir.path()).unwrap();
    let report = project
        .why(WhyRequest {
            scene: None,
            scenario: Some("tests/smoke.scenario.json".into()),
            tick: None,
            pointer: "/resources/engine.script_state@1/globals/hp".into(),
            seed: None,
            lookback: 120,
            depth: 2,
            timeout_ms: 5_000,
        })
        .unwrap();
    assert_eq!(report["status"], "explained");
    assert_eq!(report["requested_tick"], 10);
    assert_eq!(report["changed_at_tick"], 5);
    assert_eq!(report["before"], json!(20));
    assert_eq!(report["after"], json!(0));
    assert_eq!(report["writer"]["kind"], "script");
    assert_eq!(report["writer"]["script_label"], "sentinel_ai");

    // 2. MCP kiln_why and legacy engine_why alias both succeed identically
    let mut adapter = McpAdapter::new_with_options(dir.path(), dir.path(), true).unwrap();
    let _ = adapter.handle(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2025-11-25" }
    }));
    adapter.handle(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));

    for (id, tool_name) in [(2, "kiln_why"), (3, "engine_why")] {
        let resp = adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": tool_name,
                    "arguments": {
                        "scene": "scenes/main.scene.json",
                        "tick": 10,
                        "pointer": "/resources/engine.script_state@1/globals/hp"
                    }
                }
            }))
            .unwrap();
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        let envelope: Value = serde_json::from_str(text).unwrap();
        assert_eq!(envelope["ok"], true, "tool {tool_name} failed: {envelope}");
        let body = &envelope["result"];
        assert_eq!(
            body["status"], "explained",
            "tool {tool_name} failed: {body}"
        );
        assert_eq!(body["changed_at_tick"], 5);
        assert_eq!(body["writer"]["script_label"], "sentinel_ai");
    }

    // Compact MCP schemas remain well below 25% of full schemas
    let full = serde_json::to_vec(&tool_definitions()).unwrap().len();
    let compact = serde_json::to_vec(&compact_tool_definitions())
        .unwrap()
        .len();
    assert!(compact * 4 < full, "compact={compact} full={full}");

    // 3. Debugger schema includes `explain` and debug::worker::run executes it cleanly
    let schema = debug_schema::request_schema();
    let variants = schema["oneOf"].as_array().unwrap();
    assert!(
        variants
            .iter()
            .any(|v| v["properties"]["operation"]["const"] == "explain"),
        "expected `explain` variant in debug request schema"
    );

    let simple_scene = json!({
        "schema_version": 1,
        "id": SCENE_ID,
        "label": "Worker Demo",
        "entities": {}
    });
    let worker_req = WorkerRequest {
        pin_world: None,
        mode: DebugMode::Scene,
        world: None,
        session_save: None,
        scene: simple_scene,
        seed: 1,
        checkpoint: None,
        actions: Vec::new(),
        device_inputs: None,
        ticks: 0,
        assertions: Vec::new(),
        watch: Vec::new(),
        system_watch: None,
        replay_hashes: None,
        baseline_hash: None,
        explain: Some(ExplainWorkerRequest {
            playtest: None,
            tick: 4,
            pointer: "/tick".into(),
            lookback: 10,
            depth: 2,
        }),
    };
    let worker_res = debug_worker::run(worker_req).unwrap();
    let explain = worker_res.explain.unwrap();
    assert_eq!(explain["status"], "explained");
    assert_eq!(explain["changed_at_tick"], 4);
    assert_eq!(explain["before"], json!(3));
    assert_eq!(explain["after"], json!(4));

    // 4. Real `kiln why --compact` CLI binary invocation end-to-end
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args([
            "why",
            "--project",
            dir.path().to_str().unwrap(),
            "--scenario",
            "tests/smoke.scenario.json",
            "--pointer",
            "/resources/engine.script_state@1/globals/hp",
            "--compact",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "kiln why failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        stdout.trim_end().lines().count(),
        1,
        "expected single-line compact JSON, got: {stdout}"
    );
    let cli_json: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(cli_json["ok"], true);
    assert_eq!(cli_json["result"]["status"], "explained");
    assert_eq!(cli_json["result"]["changed_at_tick"], 5);
    assert_eq!(cli_json["result"]["writer"]["script_label"], "sentinel_ai");
}

#[test]
fn script_component_type_is_importable_for_causal_tests() {
    // Sanity check ScriptComponent re-export compiles cleanly in integration tests.
    let c = ScriptComponent {
        enabled: true,
        source: "set_global(\"ok\", true);".into(),
        fuel_limit: 512,
        params: BTreeMap::new(),
    };
    assert!(c.enabled);
}
