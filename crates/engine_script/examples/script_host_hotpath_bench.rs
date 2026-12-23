//! Release benchmark for `engine_script` host bridge hotpaths:
//! 1. 64 scripted entities running heavy VM host-call loops (`get_pos`, `set_pos`,
//!    `distance`, `get_var`, `set_var`, `game_get`, `game_set`, `cooldown_ready`,
//!    `find_nearest_entity`, `find_entity_by_label`) inside a 1,000-entity world.
//! 2. Ember Vault-style gameplay script workload exercising `get_var_or`, `set_var`,
//!    `game_get`, `game_set`, `game_add`, `set_pos`, `set_rotation`, `set_emissive`,
//!    `find_nearest_entity`, and `find_entity_by_label`.

use engine_core::{EngineBuilder, InputState, Transform};
use engine_model::{EntityDef, Scene};
use engine_script::{
    DEFAULT_SCRIPT_FUEL, SCRIPT, ScriptComponent, ScriptPlugin, ScriptState,
    clear_compiled_script_cache, compiled_script_cache_stats,
};
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

struct CountingAllocator;
static TRACK: AtomicBool = AtomicBool::new(false);
static ALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn record_alloc(bytes: usize) {
    if TRACK.load(Ordering::Relaxed) {
        ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
}

// SAFETY: Delegates directly to `System`; atomic counters perform no allocation.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_alloc(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_alloc(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record_alloc(size);
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn measure_allocs<T>(f: impl FnOnce() -> T) -> (T, usize, usize) {
    ALLOC_CALLS.store(0, Ordering::Relaxed);
    ALLOC_BYTES.store(0, Ordering::Relaxed);
    TRACK.store(true, Ordering::Relaxed);
    let out = f();
    TRACK.store(false, Ordering::Relaxed);
    (
        out,
        ALLOC_CALLS.load(Ordering::Relaxed),
        ALLOC_BYTES.load(Ordering::Relaxed),
    )
}

const WORLD_ENTITIES: usize = 1_000;
const SCRIPTED_ENTITIES: usize = 64;
const WARMUP_TICKS: usize = 12;
const MEASURED_TICKS: usize = 120;

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn build_host_loop_scene() -> Scene {
    const HOST_LOOP_SCRIPT: &str = r#"
let x = get_var("x", 0.0);
let y = get_var("y", 0.0);
let acc = get_var("acc", 0.0);
let score = game_get("score", 0);
let mode = game_get("mode", 1);

for i in 0..8 {
    let p = get_pos();
    let d = distance(p, vec3(0.0, 0.0, 0.0));
    x = get_var("x", 0.0) + d * 0.001 + dt();
    y = get_var("y", 0.0) + mode * 0.01;
    set_var("x", x);
    set_var("y", y);
    acc = acc + x - y;
}
set_var("acc", acc);

if cooldown_ready("pulse", 15) {
    game_add("score", 1);
    set_emissive(0.4, 0.8, 1.0);
} else {
    set_emissive(0.1, 0.2, 0.3);
}

let p = get_pos();
set_pos(clamp(p.x + dt() * 0.1, -20.0, 20.0), p.y, p.z);
set_rotation(x * 0.1);
let hud = find_entity_by_label("HUD_Anchor");
if hud != null {
    let dist_hud = distance(entity_id(), hud);
    set_var("hud_dist", dist_hud);
}
game_set("last_tick", tick());
let _ = score;
"#;

    let mut entities = BTreeMap::new();
    for i in 0..WORLD_ENTITIES {
        let id = format!("b5000000-0000-4000-8000-{:012}", i + 1);
        let x = ((i % 40) as f32) * 0.5 - 10.0;
        let z = ((i / 40) as f32) * 0.5 - 6.0;
        let mut components = BTreeMap::from([(
            engine_model::TRANSFORM.into(),
            json!(Transform {
                translation: [x, 0.0, z],
                ..Default::default()
            }),
        )]);
        if i < SCRIPTED_ENTITIES {
            components.insert(
                "engine.material@1".into(),
                json!({
                    "color": [0.5, 0.5, 0.5],
                    "metallic": 0.1,
                    "roughness": 0.5,
                    "emissive": [0.0, 0.0, 0.0],
                }),
            );
            components.insert(
                SCRIPT.into(),
                json!(ScriptComponent {
                    enabled: true,
                    source: HOST_LOOP_SCRIPT.into(),
                    fuel_limit: DEFAULT_SCRIPT_FUEL,
                    params: BTreeMap::new(),
                }),
            );
        }
        let label = if i == WORLD_ENTITIES - 1 {
            "HUD_Anchor".to_owned()
        } else if i < SCRIPTED_ENTITIES {
            format!("Agent_{i:02}")
        } else {
            format!("Prop_{i:04}")
        };
        entities.insert(
            id,
            EntityDef {
                label,
                parent: None,
                components,
            },
        );
    }

    Scene {
        schema_version: 1,
        id: "b5000000-0000-4000-8000-000000000000".into(),
        label: "Script Host Hotpath Loop".into(),
        entities,
    }
}

fn build_ember_vault_like_scene() -> Scene {
    const PLAYER_SCRIPT: &str = r#"
if tick() == 0 {
    game_set("won", false);
    game_set("lost", false);
    game_set("score", 0);
    game_set("hp", 3);
    game_set("relics", 0);
    game_set("combo", 0);
    game_set("exit_unlocked", false);
    set_var("dash_ticks", 0);
    set_var("dash_cd", 0);
    set_var("iframe_ticks", 0);
    set_var("invuln_ticks", 0);
    set_var("combo_timer", 0);
}
game_set("tick", tick());
let dash_ticks = get_var_or("dash_ticks", 0);
let dash_cd = get_var_or("dash_cd", 0);
let iframe_ticks = get_var_or("iframe_ticks", 0);
let invuln_ticks = get_var_or("invuln_ticks", 0);
let combo_timer = get_var_or("combo_timer", 0);
if dash_cd > 0 { dash_cd = dash_cd - 1; }
if iframe_ticks > 0 { iframe_ticks = iframe_ticks - 1; }
if invuln_ticks > 0 { invuln_ticks = invuln_ticks - 1; }
let px = clamp(get_pos_x() + 0.05, -8.5, 8.5);
let pz = clamp(get_pos_z() + 0.02, -8.5, 8.5);
set_pos(px, 0.55, pz);
set_emissive(0.25, 0.95, 1.45);
let relic = find_nearest_entity("Relic_", 1.1);
let sent = find_nearest_entity("Sentinel_", 0.95);
let stalk = find_nearest_entity("Stalker_", 0.95);
let hud = find_entity_by_label("HUD_Status");
let _ = relic;
let _ = sent;
let _ = stalk;
let _ = hud;
set_var("dash_ticks", dash_ticks);
set_var("dash_cd", dash_cd);
set_var("iframe_ticks", iframe_ticks);
set_var("invuln_ticks", invuln_ticks);
set_var("combo_timer", combo_timer);
"#;

    const PATROL_SCRIPT: &str = r#"
let phase = get_var("phase", 0.0) + dt() * 2.0;
set_var("phase", phase);
let p = get_pos();
set_pos(clamp(p.x + sin(phase) * 0.02, -8.0, 8.0), p.y, clamp(p.z + cos(phase) * 0.02, -8.0, 8.0));
set_emissive(0.8 + 0.2 * sin(phase), 0.2, 0.2);
"#;

    let mut entities = BTreeMap::new();
    for i in 0..120usize {
        let id = format!("e5000000-0000-4000-8000-{:012}", i + 1);
        let x = ((i % 12) as f32) * 1.4 - 7.5;
        let z = ((i / 12) as f32) * 1.4 - 7.0;
        let mut components = BTreeMap::from([
            (
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: [x, 0.5, z],
                    ..Default::default()
                }),
            ),
            (
                "engine.material@1".into(),
                json!({
                    "color": [0.4, 0.4, 0.45],
                    "metallic": 0.2,
                    "roughness": 0.5,
                    "emissive": [0.0, 0.0, 0.0],
                }),
            ),
        ]);
        let label = match i {
            0 => {
                components.insert(
                    SCRIPT.into(),
                    json!(ScriptComponent {
                        enabled: true,
                        source: PLAYER_SCRIPT.into(),
                        fuel_limit: 8192,
                        params: BTreeMap::new(),
                    }),
                );
                "Player".to_owned()
            }
            1..=10 => {
                components.insert(
                    SCRIPT.into(),
                    json!(ScriptComponent {
                        enabled: true,
                        source: PATROL_SCRIPT.into(),
                        fuel_limit: DEFAULT_SCRIPT_FUEL,
                        params: BTreeMap::new(),
                    }),
                );
                if i <= 5 {
                    format!("Sentinel_{i}")
                } else {
                    format!("Stalker_{i}")
                }
            }
            11..=15 => format!("Relic_{i}"),
            16 => "HUD_Status".to_owned(),
            _ => format!("Pillar_{i}"),
        };
        entities.insert(
            id,
            EntityDef {
                label,
                parent: None,
                components,
            },
        );
    }

    Scene {
        schema_version: 1,
        id: "e5000000-0000-4000-8000-000000000000".into(),
        label: "Ember Vault Style Workload".into(),
        entities,
    }
}

fn bench_scene(scene: Scene) -> serde_json::Value {
    clear_compiled_script_cache();
    let mut builder = EngineBuilder::new();
    builder.add_plugin(ScriptPlugin).unwrap();
    let mut engine = builder.build(scene, 50).unwrap();

    for _ in 0..WARMUP_TICKS {
        engine.step(InputState::default()).unwrap();
    }

    let mut sys_ms = Vec::with_capacity(MEASURED_TICKS);
    let mut total_ms = Vec::with_capacity(MEASURED_TICKS);
    let origin = Instant::now();
    for _ in 0..MEASURED_TICKS {
        let mut now_ms = || origin.elapsed().as_secs_f64() * 1_000.0;
        let (res, profile) = engine.step_profiled(InputState::default(), &mut now_ms);
        res.unwrap();
        let vm_ms = profile
            .systems
            .iter()
            .find(|s| s.name == "features.script_vm")
            .unwrap()
            .duration_ms;
        sys_ms.push(vm_ms);
        total_ms.push(profile.total_ms);
    }

    let (_, alloc_calls, alloc_bytes) = measure_allocs(|| {
        for _ in 0..10 {
            engine.step(InputState::default()).unwrap();
        }
    });

    let state = engine.world().resource::<ScriptState>().unwrap();
    assert!(
        state.last_errors.is_empty(),
        "errors: {:?}",
        state.last_errors
    );
    let cache = compiled_script_cache_stats();
    let state_hash = engine.checkpoint().unwrap().checksum;

    sys_ms.sort_by(f64::total_cmp);
    total_ms.sort_by(f64::total_cmp);

    json!({
        "system_median_ms": percentile(&sys_ms, 0.50),
        "system_p95_ms": percentile(&sys_ms, 0.95),
        "total_tick_median_ms": percentile(&total_ms, 0.50),
        "alloc_calls_per_tick": alloc_calls / 10,
        "alloc_bytes_per_tick": alloc_bytes / 10,
        "cache_hits": cache.hits,
        "cache_misses": cache.misses,
        "state_hash": state_hash,
    })
}

fn main() {
    let host_loop = bench_scene(build_host_loop_scene());
    let ember_style = bench_scene(build_ember_vault_like_scene());
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "host_call_loop_64x1000": host_loop,
            "ember_vault_style_120": ember_style,
        }))
        .unwrap()
    );
}
