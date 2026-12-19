//! Release microbenchmark for the Kiln deterministic Script VM (`engine.script@1`).
//!
//! Measures:
//! 1. `step_scripts` across 64 scripted entities running loops, local variables,
//!    helper functions, and host reads/writes inside a 2,000-entity world.
//! 2. Pure evaluator loop throughput using reusable `EvalScratch`.
//!
//! Prints a single JSON object to stdout for `scripts/check-perf-smoke.py --check-script-vm`.

use engine_core::{EngineBuilder, InputState, Transform};
use engine_features::script_vm::{
    DEFAULT_SCRIPT_FUEL, EvalScratch, SCRIPT, ScriptComponent, ScriptHost, ScriptPlugin,
    ScriptState, ScriptValue, clear_compiled_script_cache, compiled_script_cache_stats,
    evaluate_program_with_scratch, parse_program,
};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;
use std::time::Instant;

const WORLD_ENTITIES: usize = 2_000;
const SCRIPTED_ENTITIES: usize = 64;
const WARMUP_TICKS: usize = 10;
const MEASURED_TICKS: usize = 120;
const EVAL_WARMUP_RUNS: usize = 10;
const EVAL_MEASURED_RUNS: usize = 200;

struct BenchHost {
    entity_id: String,
    tick: u64,
    pos: [f64; 3],
    vars: BTreeMap<String, ScriptValue>,
}

impl Default for BenchHost {
    fn default() -> Self {
        Self {
            entity_id: "b4200000-0000-4000-8000-000000000001".into(),
            tick: 1,
            pos: [0.0, 0.0, 0.0],
            vars: BTreeMap::new(),
        }
    }
}

impl ScriptHost for BenchHost {
    fn entity_id(&self) -> &str {
        &self.entity_id
    }
    fn tick(&self) -> u64 {
        self.tick
    }
    fn dt(&self) -> f64 {
        1.0 / 60.0
    }
    fn get_pos(&self) -> [f64; 3] {
        self.pos
    }
    fn set_pos(&mut self, pos: [f64; 3]) -> Result<(), String> {
        self.pos = pos;
        Ok(())
    }
    fn translate(&mut self, delta: [f64; 3]) -> Result<(), String> {
        self.pos[0] += delta[0];
        self.pos[1] += delta[1];
        self.pos[2] += delta[2];
        Ok(())
    }
    fn get_entity_pos(&self, _id: &str) -> Option<[f64; 3]> {
        None
    }
    fn set_entity_pos(&mut self, _id: &str, _pos: [f64; 3]) -> Result<bool, String> {
        Ok(false)
    }
    fn find_nearest_entity(&self, _name_prefix: &str, _max_radius: f64) -> Option<String> {
        None
    }
    fn entity_count(&self) -> usize {
        1
    }
    fn count_entities_in_radius(&self, _center: [f64; 3], _radius: f64) -> usize {
        0
    }
    fn find_entity_in_radius(
        &self,
        _center: [f64; 3],
        _radius: f64,
        _index: usize,
    ) -> Option<String> {
        None
    }
    fn find_entity_by_label(&self, _label: &str) -> Option<String> {
        None
    }
    fn get_label(&self, _entity_id: &str) -> Option<String> {
        None
    }
    fn get_rotation(&self) -> f64 {
        0.0
    }
    fn set_rotation(&mut self, _yaw_rad: f64) -> Result<(), String> {
        Ok(())
    }
    fn set_rotation_euler(&mut self, _rx: f64, _ry: f64, _rz: f64) -> Result<(), String> {
        Ok(())
    }
    fn look_at(&mut self, _target: [f64; 3]) -> Result<(), String> {
        Ok(())
    }
    fn get_scale(&self) -> [f64; 3] {
        [1.0, 1.0, 1.0]
    }
    fn set_scale(&mut self, _scale: [f64; 3]) -> Result<(), String> {
        Ok(())
    }
    fn get_var(&self, key: &str) -> Option<ScriptValue> {
        self.vars.get(key).cloned()
    }
    fn set_var(&mut self, key: &str, value: ScriptValue) -> Result<(), String> {
        if let Some(slot) = self.vars.get_mut(key) {
            *slot = value;
        } else {
            self.vars.insert(key.to_owned(), value);
        }
        Ok(())
    }
    fn get_global(&self, _key: &str) -> Option<ScriptValue> {
        None
    }
    fn set_global(&mut self, _key: &str, _value: ScriptValue) -> Result<(), String> {
        Ok(())
    }
    fn get_param(&self, _key: &str) -> Option<ScriptValue> {
        None
    }
    fn action_pressed(&self, _name: &str) -> bool {
        false
    }
    fn action_value(&self, _name: &str) -> f64 {
        0.0
    }
    fn emit_signal(&mut self, _name: &str) -> Result<(), String> {
        Ok(())
    }
    fn has_signal(&self, _name: &str) -> bool {
        false
    }
    fn emit_event(&mut self, _name: &str, _value: ScriptValue) -> Result<(), String> {
        Ok(())
    }
    fn play_cue(&mut self, _cue: &str) -> Result<(), String> {
        Ok(())
    }
    fn set_active(&mut self, _active: bool) -> Result<(), String> {
        Ok(())
    }
    fn despawn_self(&mut self) {}
}

fn build_world_scene() -> Scene {
    const ENTITY_SCRIPT: &str = r#"
fn steer(cur, tgt, rate) {
    let delta = angle_diff(cur, tgt);
    return clamp(delta, -rate, rate);
}

let phase = get_var("phase", 0.0);
let acc = 0.0;
for i in 0..8 {
    let weight = 0.125 * (i + 1);
    if i % 2 == 0 {
        let local_s = sin(phase + weight);
        acc = acc + local_s * 0.25;
    } else {
        let local_c = cos(phase + weight);
        acc = acc + local_c * 0.25;
    }
}
let turn = steer(phase, acc, 0.08);
let next_phase = phase + turn + dt();
set_var("phase", next_phase);
let pos = get_pos();
let in_arena = point_in_circle(pos.x, pos.z, 0.0, 0.0, 50.0);
if in_arena {
    translate(turn * 0.1, 0.0, dt() * 0.5);
} else {
    set_pos(0.0, 0.0, 0.0);
}
"#;

    let mut entities = BTreeMap::new();
    for i in 0..WORLD_ENTITIES {
        let id = format!("b4200000-0000-4000-8000-{:012}", i + 1);
        let mut components = BTreeMap::new();
        let x = ((i % 50) as f32) * 0.5 - 12.5;
        let z = ((i / 50) as f32) * 0.5 - 10.0;
        components.insert(
            engine_model::TRANSFORM.into(),
            json!(Transform {
                translation: [x, 0.0, z],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            }),
        );
        if i < SCRIPTED_ENTITIES {
            components.insert(
                SCRIPT.into(),
                json!(ScriptComponent {
                    enabled: true,
                    source: ENTITY_SCRIPT.into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                }),
            );
        }
        entities.insert(
            id,
            EntityDef {
                label: if i < SCRIPTED_ENTITIES {
                    format!("Agent{i}")
                } else {
                    format!("Prop{i}")
                },
                parent: None,
                components,
            },
        );
    }

    Scene {
        schema_version: 1,
        id: "b4200000-0000-4000-8000-000000000000".into(),
        label: "Wave 42 Script VM Benchmark".into(),
        entities,
    }
}

fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn main() {
    let scene = build_world_scene();

    // (a) World tick benchmark: 64 scripted entities inside a 2,000-entity world.
    clear_compiled_script_cache();
    let mut builder_a = EngineBuilder::new();
    builder_a.add_plugin(ScriptPlugin).unwrap();
    let mut engine_a = builder_a.build(scene.clone(), 42).unwrap();

    for _ in 0..WARMUP_TICKS {
        engine_a.step(InputState::default()).unwrap();
    }

    let mut step_samples_ms = Vec::with_capacity(MEASURED_TICKS);
    let mut total_step_samples_ms = Vec::with_capacity(MEASURED_TICKS);
    let clock_origin = Instant::now();
    for _ in 0..MEASURED_TICKS {
        let mut now_ms = || clock_origin.elapsed().as_secs_f64() * 1_000.0;
        let (step_res, profile) = engine_a.step_profiled(InputState::default(), &mut now_ms);
        step_res.unwrap();
        let script_vm_ms = profile
            .systems
            .iter()
            .find(|sample| sample.name == "features.script_vm")
            .expect("features.script_vm profile sample")
            .duration_ms;
        step_samples_ms.push(script_vm_ms);
        total_step_samples_ms.push(profile.total_ms);
    }
    step_samples_ms.sort_by(f64::total_cmp);
    total_step_samples_ms.sort_by(f64::total_cmp);

    let cache_stats = compiled_script_cache_stats();
    let state_a = engine_a.world().resource::<ScriptState>().unwrap();
    assert!(
        state_a.last_errors.is_empty(),
        "script errors during bench: {:?}",
        state_a.last_errors
    );
    let hash_a = engine_a.checkpoint().unwrap().checksum;

    // Determinism verification run.
    let mut builder_b = EngineBuilder::new();
    builder_b.add_plugin(ScriptPlugin).unwrap();
    let mut engine_b = builder_b.build(scene, 42).unwrap();
    for _ in 0..(WARMUP_TICKS + MEASURED_TICKS) {
        engine_b.step(InputState::default()).unwrap();
    }
    let hash_b = engine_b.checkpoint().unwrap().checksum;
    let deterministic_match = hash_a == hash_b;

    // (b) Pure evaluator loop throughput benchmark using reusable EvalScratch.
    let loop_program = parse_program(
        r#"
fn mix(a, b) {
    let t = a * 0.5 + b * 0.25;
    return clamp(t, -100.0, 100.0);
}

let acc = 0.0;
for i in 0..100 {
    let v = i * 0.1;
    if i % 2 == 0 {
        let m = mix(acc, v);
        acc = acc + m * 0.01;
    } else {
        let m = mix(v, acc);
        acc = acc - m * 0.005;
    }
}
return acc;
"#,
    )
    .unwrap();

    let mut scratch = EvalScratch::with_capacity(16, 8, 8);
    let mut bench_host = BenchHost::default();
    for _ in 0..EVAL_WARMUP_RUNS {
        evaluate_program_with_scratch(
            &loop_program,
            &mut bench_host,
            DEFAULT_SCRIPT_FUEL,
            &mut scratch,
        )
        .unwrap();
    }
    let mut eval_samples_us = Vec::with_capacity(EVAL_MEASURED_RUNS);
    for _ in 0..EVAL_MEASURED_RUNS {
        let t0 = Instant::now();
        evaluate_program_with_scratch(
            &loop_program,
            &mut bench_host,
            DEFAULT_SCRIPT_FUEL,
            &mut scratch,
        )
        .unwrap();
        eval_samples_us.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
    }
    eval_samples_us.sort_by(f64::total_cmp);

    let report = json!({
        "world_entities": WORLD_ENTITIES,
        "scripted_entities": SCRIPTED_ENTITIES,
        "ticks_measured": MEASURED_TICKS,
        "step_scripts_ms_median": percentile_sorted(&step_samples_ms, 0.50),
        "step_scripts_ms_p95": percentile_sorted(&step_samples_ms, 0.95),
        "engine_step_ms_median": percentile_sorted(&total_step_samples_ms, 0.50),
        "eval_loop_us_median": percentile_sorted(&eval_samples_us, 0.50),
        "eval_loop_us_p95": percentile_sorted(&eval_samples_us, 0.95),
        "cache_hits": cache_stats.hits,
        "cache_misses": cache_stats.misses,
        "cache_entries": cache_stats.entries,
        "state_hash": hash_a,
        "deterministic_match": deterministic_match,
    });
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
}
