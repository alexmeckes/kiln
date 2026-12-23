//! Offline deterministic full-stack benchmark runner for Kiln's flagship example games.
//!
//! Loads real scenes from `examples/` directly via `engine_runtime` + `engine_core`,
//! runs warmups + active-input measured ticks under a zero-dependency counting global
//! allocator, and measures:
//! - Cold scene load (`cold_load_ms`: JSON parse + `Simulation::new` + tick 0)
//! - Active-input step latency (`step_p50_ms`, `step_p95_ms`, `step_mean_ms`, `ticks_per_sec`)
//! - Exact steady-state heap allocations (`allocs_per_tick`, `bytes_per_tick`)
//! - Zero-copy presentation slice entity count (`presentation_ref_entities`)
//! - Incremental Merkle `fast_state_hash_us` vs full canonical `state_hash_us`
//! - Typed in-memory rollback `fast_snapshot_us` & `fast_restore_us` (with hash parity check)
//! - Deterministic reproducibility across 2 independent runs (`final_state_hash`,
//!   `final_fast_state_hash`, `deterministic_verified`)
//!
//! Usage:
//!   cargo run --release -p engine_cli_sim --example flagship_fullstack_bench -- \
//!     --ticks 240 --warmup 30 --json /tmp/flagship-bench.json

use engine_core::{InputState, ValidationPolicy};
use engine_model::Scene;
use engine_runtime::Simulation;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

struct CountingAllocator;

static TRACK_ALLOCS: AtomicBool = AtomicBool::new(false);
static ALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn record_alloc(bytes: usize) {
    if TRACK_ALLOCS.load(Ordering::Relaxed) {
        ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
}

// SAFETY: Delegates all allocation operations directly to `std::alloc::System`;
// atomic counter updates perform no allocations and preserve pointer/layout invariants.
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

fn start_alloc_tracking() {
    ALLOC_CALLS.store(0, Ordering::Relaxed);
    ALLOC_BYTES.store(0, Ordering::Relaxed);
    TRACK_ALLOCS.store(true, Ordering::SeqCst);
}

fn stop_alloc_tracking() -> (usize, usize) {
    TRACK_ALLOCS.store(false, Ordering::SeqCst);
    (
        ALLOC_CALLS.load(Ordering::Relaxed),
        ALLOC_BYTES.load(Ordering::Relaxed),
    )
}

const DEFAULT_TICKS: u32 = 240;
const DEFAULT_WARMUP: u32 = 30;
const DEFAULT_MAX_REGRESSION_PCT: f64 = 15.0;
const HASH_SAMPLE_TICKS: u32 = 24;
const SNAPSHOT_SAMPLE_ITERS: u32 = 20;

#[derive(Clone, Copy)]
enum InputProfile {
    EmberVault,
    ScriptedArcade,
    SkyCitadel,
    ActionGame,
    TacticsGame,
    WorkshopGame,
    NeonSwarm,
}

#[derive(Clone, Copy)]
struct GameSpec {
    id: &'static str,
    display_name: &'static str,
    scene_rel_path: &'static str,
    mode: &'static str,
    seed: u64,
    input_profile: InputProfile,
}

const FLAGSHIP_GAMES: &[GameSpec] = &[
    GameSpec {
        id: "ember-vault",
        display_name: "Ember Vault",
        scene_rel_path: "examples/ember-vault/scenes/main.scene.json",
        mode: "scripted",
        seed: 19,
        input_profile: InputProfile::EmberVault,
    },
    GameSpec {
        id: "scripted-arcade",
        display_name: "Prism Dash (scripted-arcade)",
        scene_rel_path: "examples/scripted-arcade/scenes/main.scene.json",
        mode: "scripted",
        seed: 42,
        input_profile: InputProfile::ScriptedArcade,
    },
    GameSpec {
        id: "sky-citadel",
        display_name: "Sky Citadel",
        scene_rel_path: "examples/sky-citadel/scenes/citadel.scene.json",
        mode: "scripted+scene",
        seed: 22,
        input_profile: InputProfile::SkyCitadel,
    },
    GameSpec {
        id: "action-game",
        display_name: "Signal Run (action-game)",
        scene_rel_path: "examples/action-game/scenes/main.scene.json",
        mode: "engine_scene",
        seed: 17,
        input_profile: InputProfile::ActionGame,
    },
    GameSpec {
        id: "tactics-game",
        display_name: "Lumen Tactics (tactics-game)",
        scene_rel_path: "examples/tactics-game/scenes/main.scene.json",
        mode: "engine_scene",
        seed: 17,
        input_profile: InputProfile::TacticsGame,
    },
    GameSpec {
        id: "workshop-game",
        display_name: "Kinetic Workshop (workshop-game)",
        scene_rel_path: "examples/workshop-game/scenes/main.scene.json",
        mode: "engine_scene",
        seed: 17,
        input_profile: InputProfile::WorkshopGame,
    },
    GameSpec {
        id: "neon-swarm",
        display_name: "Neon Swarm",
        scene_rel_path: "examples/neon-swarm/scenes/arena.scene.json",
        mode: "engine_scene",
        seed: 7,
        input_profile: InputProfile::NeonSwarm,
    },
];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AllocSiteBreakdown {
    name: String,
    kind: String,
    allocs_per_tick: f64,
    bytes_per_tick: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AllocBreakdown {
    sample_ticks: u32,
    measured_allocs_per_tick: f64,
    measured_bytes_per_tick: f64,
    attributed_allocs_per_tick: f64,
    attributed_bytes_per_tick: f64,
    unattributed_allocs_per_tick: f64,
    unattributed_bytes_per_tick: f64,
    phases: Vec<AllocSiteBreakdown>,
    systems: Vec<AllocSiteBreakdown>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GameBenchmarkResult {
    game: String,
    display_name: String,
    scene_path: String,
    mode: String,
    entity_count: usize,
    engine_component_kinds: usize,
    stripped_custom_components: Vec<String>,
    seed: u64,
    warmup_ticks: u32,
    measured_ticks: u32,
    cold_load_ms: f64,
    step_p50_ms: f64,
    step_p95_ms: f64,
    step_mean_ms: f64,
    ticks_per_sec: f64,
    allocs_per_tick: f64,
    bytes_per_tick: f64,
    presentation_ref_entities: usize,
    fast_state_hash_us: f64,
    state_hash_us: f64,
    fast_state_hash_speedup: f64,
    fast_snapshot_us: f64,
    fast_restore_us: f64,
    final_state_hash: String,
    final_fast_state_hash: String,
    deterministic_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    alloc_breakdown: Option<AllocBreakdown>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BenchmarkReport {
    schema_version: u32,
    engine_version: String,
    profile: String,
    validation_policy: String,
    warmup_ticks: u32,
    measured_ticks: u32,
    games: Vec<GameBenchmarkResult>,
}

struct CliArgs {
    games: Vec<String>,
    ticks: u32,
    warmup: u32,
    validation: ValidationPolicy,
    json_out: Option<PathBuf>,
    compare: Option<PathBuf>,
    max_regression_pct: f64,
    repo_root: Option<PathBuf>,
    alloc_breakdown: bool,
}

fn format_validation_policy(policy: ValidationPolicy) -> String {
    match policy {
        ValidationPolicy::Full => "full".to_owned(),
        ValidationPolicy::Periodic { every } => format!("periodic:{every}"),
    }
}

fn print_usage() {
    eprintln!(
        "Usage: flagship_fullstack_bench [OPTIONS]\n\n\
         Options:\n\
           --games <comma-list>        Games to run (default: all 7 flagship games)\n\
           --ticks <N>                 Measured ticks per game (default: {DEFAULT_TICKS})\n\
           --warmup <N>                Warmup ticks before measurement (default: {DEFAULT_WARMUP})\n\
           --validation <policy>       auto (default: for_build), full, or periodic:N\n\
           --alloc-breakdown           Emit per-phase and per-system allocation breakdown\n\
           --json <path>               Write structured JSON report to <path> (or '-' for stdout)\n\
           --compare <baseline.json>   Compare results against a baseline JSON report\n\
           --max-regression-pct <F>    Maximum allowed regression percentage (default: {DEFAULT_MAX_REGRESSION_PCT})\n\
           --repo-root <path>          Repository root containing examples/ (auto-detected)\n\
           -h, --help                  Show this help message"
    );
}

fn parse_args() -> Result<CliArgs, String> {
    let mut args = std::env::args().skip(1);
    let mut games: Vec<String> = Vec::new();
    let mut ticks = DEFAULT_TICKS;
    let mut warmup = DEFAULT_WARMUP;
    let mut validation = ValidationPolicy::for_build();
    let mut json_out = None;
    let mut compare = None;
    let mut max_regression_pct = DEFAULT_MAX_REGRESSION_PCT;
    let mut repo_root = None;
    let mut alloc_breakdown = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            "--alloc-breakdown" => {
                alloc_breakdown = true;
            }
            "--games" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--games requires a comma-separated list".to_owned())?;
                games = value
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
            "--ticks" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--ticks requires a positive integer".to_owned())?;
                ticks = value
                    .parse::<u32>()
                    .map_err(|_| format!("Invalid --ticks value: {value}"))?;
                if ticks == 0 {
                    return Err("--ticks must be >= 1".to_owned());
                }
            }
            "--warmup" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--warmup requires a non-negative integer".to_owned())?;
                warmup = value
                    .parse::<u32>()
                    .map_err(|_| format!("Invalid --warmup value: {value}"))?;
            }
            "--validation" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--validation requires auto, full, or periodic:N".to_owned())?;
                validation = if value.eq_ignore_ascii_case("auto") {
                    ValidationPolicy::for_build()
                } else {
                    ValidationPolicy::parse(&value)?
                };
            }
            "--json" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--json requires an output path or '-'".to_owned())?;
                json_out = Some(PathBuf::from(value));
            }
            "--compare" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--compare requires a baseline JSON path".to_owned())?;
                compare = Some(PathBuf::from(value));
            }
            "--max-regression-pct" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--max-regression-pct requires a number".to_owned())?;
                max_regression_pct = value
                    .parse::<f64>()
                    .map_err(|_| format!("Invalid --max-regression-pct value: {value}"))?;
                if !max_regression_pct.is_finite() || max_regression_pct < 0.0 {
                    return Err("--max-regression-pct must be a finite non-negative number".into());
                }
            }
            "--repo-root" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--repo-root requires a directory path".to_owned())?;
                repo_root = Some(PathBuf::from(value));
            }
            other => return Err(format!("Unknown argument: {other}")),
        }
    }

    Ok(CliArgs {
        games,
        ticks,
        warmup,
        validation,
        json_out,
        compare,
        max_regression_pct,
        repo_root,
        alloc_breakdown,
    })
}

fn detect_repo_root(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(root) = explicit {
        if root.join("examples").is_dir() {
            return Ok(root.to_path_buf());
        }
        return Err(format!(
            "--repo-root {} does not contain examples/",
            root.display()
        ));
    }
    if let Ok(cwd) = std::env::current_dir()
        && cwd.join("examples").is_dir()
    {
        return Ok(cwd);
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if let Some(root) = manifest.parent().and_then(Path::parent)
        && root.join("examples").is_dir()
    {
        return Ok(root.to_path_buf());
    }
    Err("Unable to locate repository root containing examples/; pass --repo-root <path>".into())
}

struct PreparedSceneText {
    json_text: String,
    entity_count: usize,
    engine_component_kinds: usize,
    stripped_custom_components: Vec<String>,
}

/// Prepare a real flagship scene JSON for engine-native full-stack benchmarking.
///
/// Scripted games (`ember-vault`, `scripted-arcade`) contain exclusively `engine.*`
/// components and pass through 100% verbatim. Compiled Rust games store small custom
/// game-crate data components alongside all `engine.*` components; we strip only those
/// non-`engine.*` custom components (and prefab overrides targeting them) while keeping
/// every entity and every engine subsystem (physics, navmesh, skeletal animation, scripts,
/// particles, audio, lighting, UI) intact.
fn prepare_scene_json(path: &Path) -> Result<PreparedSceneText, String> {
    let raw =
        fs::read_to_string(path).map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
    let mut doc: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("Failed parsing {} as JSON: {e}", path.display()))?;

    let mut engine_kinds = std::collections::BTreeSet::<String>::new();
    let mut stripped = std::collections::BTreeSet::<String>::new();
    let mut input_map_actions = std::collections::BTreeSet::<String>::new();
    let mut ui_actions = std::collections::BTreeSet::<String>::new();
    let mut entity_count = 0usize;
    let mut has_script = false;
    let mut has_input_map = false;
    let mut input_map_entity_key: Option<String> = None;
    let mut cleared_custom_ui_binding = false;

    if let Some(entities) = doc.get_mut("entities").and_then(Value::as_object_mut) {
        entity_count = entities.len();
        for (entity_id, entity) in entities.iter_mut() {
            if let Some(comps) = entity.get_mut("components").and_then(Value::as_object_mut) {
                let mut to_remove = Vec::new();
                for key in comps.keys() {
                    if key.starts_with("engine.") {
                        engine_kinds.insert(key.clone());
                        if key == "engine.script@1" {
                            has_script = true;
                        } else if key == "engine.input_map@1" {
                            has_input_map = true;
                            if input_map_entity_key.is_none() {
                                input_map_entity_key = Some(entity_id.clone());
                            }
                        }
                    } else {
                        stripped.insert(key.clone());
                        to_remove.push(key.clone());
                    }
                }
                for key in to_remove {
                    comps.remove(&key);
                }
                if let Some(bindings) = comps
                    .get("engine.input_map@1")
                    .and_then(|v| v.get("bindings"))
                    .and_then(Value::as_array)
                {
                    for binding in bindings {
                        if let Some(action) = binding.get("action").and_then(Value::as_str) {
                            input_map_actions.insert(action.to_owned());
                        }
                    }
                }
                for ui_key in ["engine.ui@1", "engine.ui_control@1", "engine.ui_text@1"] {
                    if let Some(ui) = comps.get_mut(ui_key).and_then(Value::as_object_mut) {
                        if let Some(action) = ui.get("action").and_then(Value::as_str)
                            && !action.is_empty()
                        {
                            ui_actions.insert(action.to_owned());
                        }
                        if let Some(res) = ui
                            .get("binding")
                            .and_then(|b| b.get("resource"))
                            .and_then(Value::as_str)
                            && !res.starts_with("engine.")
                        {
                            ui.insert("binding".to_owned(), Value::Null);
                            cleared_custom_ui_binding = true;
                        }
                    }
                }
                if let Some(prefab) = comps
                    .get_mut("engine.prefab_instance@1")
                    .and_then(Value::as_object_mut)
                    && let Some(overrides) =
                        prefab.get_mut("overrides").and_then(Value::as_array_mut)
                {
                    overrides.retain(|entry| {
                        entry
                            .get("component")
                            .and_then(Value::as_str)
                            .is_none_or(|c| c.starts_with("engine."))
                    });
                }
            }
        }
        // Compiled game scenes without `engine.script@1` still declare `engine.input_map@1`
        // and UI control actions. Ensure any UI-only action is declared in `engine.input_map@1`
        // and attach a disabled no-op script so `Simulation::new` auto-registers every
        // declared action with zero script runtime cost while activating all physics, nav,
        // animation, and UI plugins.
        if !has_script
            && has_input_map
            && let Some(key) = input_map_entity_key
            && let Some(comps) = entities
                .get_mut(&key)
                .and_then(|e| e.get_mut("components"))
                .and_then(Value::as_object_mut)
        {
            let missing_actions: Vec<String> =
                ui_actions.difference(&input_map_actions).cloned().collect();
            if !missing_actions.is_empty()
                && let Some(bindings) = comps
                    .get_mut("engine.input_map@1")
                    .and_then(|v| v.get_mut("bindings"))
                    .and_then(Value::as_array_mut)
            {
                const EXTRA_KEYS: &[&str] = &[
                    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
                ];
                for (idx, action) in missing_actions.iter().enumerate() {
                    let code = EXTRA_KEYS[idx % EXTRA_KEYS.len()];
                    bindings.push(serde_json::json!({
                        "action": action,
                        "code": code,
                        "kind": "keyboard",
                        "value": 1
                    }));
                }
            }
            comps.insert(
                "engine.script@1".to_owned(),
                serde_json::json!({
                    "enabled": false,
                    "fuel_limit": 64,
                    "source": ""
                }),
            );
        }
    }

    let modified =
        !stripped.is_empty() || cleared_custom_ui_binding || (!has_script && has_input_map);
    let json_text = if !modified {
        raw
    } else {
        serde_json::to_string(&doc)
            .map_err(|e| format!("Failed serializing prepared scene {}: {e}", path.display()))?
    };

    Ok(PreparedSceneText {
        json_text,
        entity_count,
        engine_component_kinds: engine_kinds.len(),
        stripped_custom_components: stripped.into_iter().collect(),
    })
}

fn input_for_tick(profile: InputProfile, tick: u32) -> InputState {
    let mut actions = BTreeMap::new();
    match profile {
        InputProfile::EmberVault => {
            // Active gameplay movement & dash pattern derived from tests/escape_win.scenario.json.
            let phase = tick % 240;
            if phase < 45 {
                actions.insert("move_right".to_owned(), 1.0);
            } else if phase < 120 {
                actions.insert("move_up".to_owned(), 1.0);
            } else if phase < 185 {
                actions.insert("move_left".to_owned(), 1.0);
            } else {
                actions.insert("move_down".to_owned(), 1.0);
            }
            if phase % 45 < 2 {
                actions.insert("dash".to_owned(), 1.0);
            }
        }
        InputProfile::ScriptedArcade => {
            // Active gameplay movement & dash pattern derived from tests/playthrough.scenario.json.
            let phase = tick % 80;
            if phase < 22 {
                actions.insert("move_right".to_owned(), 1.0);
            } else if phase < 54 {
                actions.insert("move_down".to_owned(), 1.0);
            } else {
                actions.insert("move_up".to_owned(), 1.0);
            }
            if phase < 2 || (54..56).contains(&phase) {
                actions.insert("dash".to_owned(), 1.0);
            }
        }
        InputProfile::SkyCitadel => {
            // Active boost/movement pattern exercising Citadel Spire Beacon & Sentinel Crystal.
            let phase = tick % 90;
            let move_x = if phase < 45 { 1.0 } else { -1.0 };
            let move_z = if (phase / 22).is_multiple_of(2) {
                -1.0
            } else {
                1.0
            };
            actions.insert("move_x".to_owned(), move_x);
            actions.insert("move_z".to_owned(), move_z);
            if phase % 15 < 3 {
                actions.insert("boost".to_owned(), 1.0);
            }
            if phase.is_multiple_of(30) {
                actions.insert("dash".to_owned(), 1.0);
            }
        }
        InputProfile::ActionGame => {
            let phase = tick % 120;
            let move_x = if phase < 60 { 0.8 } else { -0.8 };
            let move_z = if (phase / 30).is_multiple_of(2) {
                -1.0
            } else {
                0.6
            };
            actions.insert("move_x".to_owned(), move_x);
            actions.insert("move_z".to_owned(), move_z);
            if phase % 40 < 15 {
                actions.insert("sprint".to_owned(), 1.0);
            }
            if phase.is_multiple_of(30) {
                actions.insert("jump".to_owned(), 1.0);
            }
            if phase % 24 == 12 {
                actions.insert("attack".to_owned(), 1.0);
            }
        }
        InputProfile::TacticsGame => {
            let phase = tick % 60;
            let px = ((phase as f32) / 60.0) * 0.5 - 0.25;
            let py = (((phase * 3) % 60) as f32 / 60.0) * 0.4 - 0.2;
            actions.insert("pointer_x".to_owned(), px);
            actions.insert("pointer_y".to_owned(), py);
            if phase.is_multiple_of(20) {
                actions.insert("cursor_right".to_owned(), 1.0);
            } else if phase % 20 == 10 {
                actions.insert("cursor_down".to_owned(), 1.0);
            }
        }
        InputProfile::WorkshopGame => {
            let phase = tick % 90;
            let aim = if phase < 45 { 0.75 } else { -0.75 };
            actions.insert("aim".to_owned(), aim);
            if phase % 30 == 5 {
                actions.insert("launch".to_owned(), 1.0);
            }
            if phase % 45 < 10 {
                actions.insert("focus".to_owned(), 1.0);
            }
        }
        InputProfile::NeonSwarm => {
            let phase = tick % 80;
            let move_x = if phase < 40 { 1.0 } else { -1.0 };
            let move_y = if (phase / 20).is_multiple_of(2) {
                0.5
            } else {
                -0.5
            };
            actions.insert("move_x".to_owned(), move_x);
            actions.insert("move_y".to_owned(), move_y);
            if phase.is_multiple_of(25) {
                actions.insert("dash".to_owned(), 1.0);
            }
            if phase % 40 == 20 {
                actions.insert("pulse_nova".to_owned(), 1.0);
            }
        }
    }
    InputState {
        actions,
        messages: Vec::new(),
    }
}

fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn load_project_asset(assets_dir: &Path, asset_id: &str) -> Result<Vec<u8>, String> {
    let direct = assets_dir.join(asset_id);
    if direct.is_file() {
        return fs::read(&direct)
            .map_err(|e| format!("Failed reading asset {}: {e}", direct.display()));
    }
    let rig = assets_dir.join(format!("{asset_id}.rig"));
    if rig.is_file() {
        return fs::read(&rig).map_err(|e| format!("Failed reading asset {}: {e}", rig.display()));
    }
    if let Ok(entries) = fs::read_dir(assets_dir) {
        let prefix = format!("{asset_id}.");
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && name.starts_with(&prefix)
                && entry.path().is_file()
            {
                return fs::read(entry.path())
                    .map_err(|e| format!("Failed reading asset {}: {e}", entry.path().display()));
            }
        }
    }
    Err(format!(
        "Asset {asset_id} not found under {}",
        assets_dir.display()
    ))
}

fn build_simulation(
    scene_json: &str,
    assets_dir: &Path,
    seed: u64,
    validation: ValidationPolicy,
) -> Result<Simulation, String> {
    let mut scene: Scene = engine_runtime::parse_scene(scene_json).map_err(|diags| {
        format!(
            "Scene parse failed: {}",
            serde_json::to_string(&diags).unwrap_or_default()
        )
    })?;
    engine_features::rig::hydrate_scene_rig_clips(&mut scene, |id| {
        load_project_asset(assets_dir, id)
    })?;
    let mut sim = Simulation::new(scene, seed)?;
    sim.engine_mut().set_validation_policy(validation)?;
    Ok(sim)
}

fn collect_alloc_breakdown(
    spec: GameSpec,
    scene_json: &str,
    assets_dir: &Path,
    warmup_ticks: u32,
    measured_ticks: u32,
    validation: ValidationPolicy,
    measured_totals: (f64, f64),
) -> Result<AllocBreakdown, String> {
    let (measured_allocs_per_tick, measured_bytes_per_tick) = measured_totals;
    let sample_ticks = measured_ticks.max(1);
    let total_ticks = warmup_ticks + sample_ticks;

    let mut phase_allocs: BTreeMap<String, f64> = BTreeMap::new();
    let mut system_allocs: BTreeMap<String, f64> = BTreeMap::new();
    let mut phase_bytes: BTreeMap<String, f64> = BTreeMap::new();
    let mut system_bytes: BTreeMap<String, f64> = BTreeMap::new();

    // Pass A: exact allocation call counts per engine phase & system via step_profiled.
    let mut sim_calls = build_simulation(scene_json, assets_dir, spec.seed, validation)?;
    let mut tape_calls: Vec<InputState> = (0..total_ticks)
        .map(|t| input_for_tick(spec.input_profile, t))
        .collect();
    for inp in tape_calls.iter_mut().take(warmup_ticks as usize) {
        sim_calls
            .engine_mut()
            .step_reusing_input(inp)
            .map_err(|e| format!("{} breakdown warmup failed: {e}", spec.id))?;
    }
    let mut call_clock = || ALLOC_CALLS.load(Ordering::Relaxed) as f64;
    for inp in tape_calls.into_iter().skip(warmup_ticks as usize) {
        start_alloc_tracking();
        let (res, profile) = sim_calls.engine_mut().step_profiled(inp, &mut call_clock);
        let _ = stop_alloc_tracking();
        res.map_err(|e| format!("{} breakdown call step failed: {e}", spec.id))?;
        for s in profile.phases {
            *phase_allocs.entry(s.name).or_insert(0.0) += s.duration_ms;
        }
        for s in profile.systems {
            *system_allocs.entry(s.name).or_insert(0.0) += s.duration_ms;
        }
    }

    // Pass B: exact allocation byte counts per engine phase & system via step_profiled.
    let mut sim_bytes = build_simulation(scene_json, assets_dir, spec.seed, validation)?;
    let mut tape_bytes: Vec<InputState> = (0..total_ticks)
        .map(|t| input_for_tick(spec.input_profile, t))
        .collect();
    for inp in tape_bytes.iter_mut().take(warmup_ticks as usize) {
        sim_bytes
            .engine_mut()
            .step_reusing_input(inp)
            .map_err(|e| format!("{} breakdown warmup failed: {e}", spec.id))?;
    }
    let mut byte_clock = || ALLOC_BYTES.load(Ordering::Relaxed) as f64;
    for inp in tape_bytes.into_iter().skip(warmup_ticks as usize) {
        start_alloc_tracking();
        let (res, profile) = sim_bytes.engine_mut().step_profiled(inp, &mut byte_clock);
        let _ = stop_alloc_tracking();
        res.map_err(|e| format!("{} breakdown byte step failed: {e}", spec.id))?;
        for s in profile.phases {
            *phase_bytes.entry(s.name).or_insert(0.0) += s.duration_ms;
        }
        for s in profile.systems {
            *system_bytes.entry(s.name).or_insert(0.0) += s.duration_ms;
        }
    }

    let denom = f64::from(sample_ticks);
    let mut phases: Vec<AllocSiteBreakdown> = phase_allocs
        .iter()
        .map(|(name, &calls)| AllocSiteBreakdown {
            name: name.clone(),
            kind: "phase".to_owned(),
            allocs_per_tick: round2(calls / denom),
            bytes_per_tick: round2(phase_bytes.get(name).copied().unwrap_or(0.0) / denom),
        })
        .collect();
    phases.sort_by(|a, b| {
        b.allocs_per_tick
            .total_cmp(&a.allocs_per_tick)
            .then_with(|| a.name.cmp(&b.name))
    });

    let mut systems: Vec<AllocSiteBreakdown> = system_allocs
        .iter()
        .map(|(name, &calls)| AllocSiteBreakdown {
            name: name.clone(),
            kind: "system".to_owned(),
            allocs_per_tick: round2(calls / denom),
            bytes_per_tick: round2(system_bytes.get(name).copied().unwrap_or(0.0) / denom),
        })
        .filter(|s| s.allocs_per_tick > 0.0 || s.bytes_per_tick > 0.0)
        .collect();
    systems.sort_by(|a, b| {
        b.allocs_per_tick
            .total_cmp(&a.allocs_per_tick)
            .then_with(|| a.name.cmp(&b.name))
    });

    let attributed_allocs =
        (phase_allocs.values().sum::<f64>() + system_allocs.values().sum::<f64>()) / denom;
    let attributed_bytes =
        (phase_bytes.values().sum::<f64>() + system_bytes.values().sum::<f64>()) / denom;

    Ok(AllocBreakdown {
        sample_ticks,
        measured_allocs_per_tick: round2(measured_allocs_per_tick),
        measured_bytes_per_tick: round2(measured_bytes_per_tick),
        attributed_allocs_per_tick: round2(attributed_allocs),
        attributed_bytes_per_tick: round2(attributed_bytes),
        unattributed_allocs_per_tick: round2(measured_allocs_per_tick - attributed_allocs),
        unattributed_bytes_per_tick: round2(measured_bytes_per_tick - attributed_bytes),
        phases,
        systems,
    })
}

fn run_game_benchmark(
    spec: GameSpec,
    repo_root: &Path,
    warmup_ticks: u32,
    measured_ticks: u32,
    validation: ValidationPolicy,
    include_alloc_breakdown: bool,
) -> Result<GameBenchmarkResult, String> {
    let scene_full_path = repo_root.join(spec.scene_rel_path);
    let assets_dir = scene_full_path
        .parent()
        .and_then(Path::parent)
        .map(|p| p.join("assets"))
        .unwrap_or_else(|| repo_root.join("assets"));
    let prepared = prepare_scene_json(&scene_full_path)?;

    // 1. Cold load measurement: parse JSON + hydrate assets + build Engine + tick 0.
    let mut tick0_input = input_for_tick(spec.input_profile, 0);
    let cold_start = Instant::now();
    let mut sim = build_simulation(&prepared.json_text, &assets_dir, spec.seed, validation)?;
    sim.engine_mut()
        .step_reusing_input(&mut tick0_input)
        .map_err(|e| format!("{} tick 0 failed: {e}", spec.id))?;
    let cold_load_ms = cold_start.elapsed().as_secs_f64() * 1_000.0;

    // 2. Warmup ticks (starting from fresh simulation so deterministic hashes match
    //    a clean `warmup + measured` trajectory from tick 0).
    let mut sim = build_simulation(&prepared.json_text, &assets_dir, spec.seed, validation)?;
    let total_ticks = warmup_ticks + measured_ticks;
    let mut input_tape: Vec<InputState> = (0..total_ticks)
        .map(|t| input_for_tick(spec.input_profile, t))
        .collect();

    for input in input_tape.iter_mut().take(warmup_ticks as usize) {
        sim.engine_mut()
            .step_reusing_input(input)
            .map_err(|e| format!("{} warmup step failed: {e}", spec.id))?;
    }

    // 3. Measured steady-state step loop (exact per-tick timing + counting allocator).
    let mut step_ms_samples = Vec::with_capacity(measured_ticks as usize);
    start_alloc_tracking();
    for input in input_tape
        .iter_mut()
        .skip(warmup_ticks as usize)
        .take(measured_ticks as usize)
    {
        let t0 = Instant::now();
        sim.engine_mut()
            .step_reusing_input(input)
            .map_err(|e| format!("{} measured step failed: {e}", spec.id))?;
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1_000.0;
        step_ms_samples.push(elapsed_ms);
    }
    let (total_alloc_calls, total_alloc_bytes) = stop_alloc_tracking();

    let presentation_ref_entities = {
        let slice = sim.engine().presentation_ref();
        black_box(slice.as_ptr());
        slice.len()
    };

    let final_state_hash = sim
        .engine()
        .state_hash()
        .map_err(|e| format!("{} state_hash failed: {e}", spec.id))?;
    let final_fast_state_hash = sim
        .engine()
        .fast_state_hash_hex()
        .map_err(|e| format!("{} fast_state_hash_hex failed: {e}", spec.id))?;

    // 4. Snapshot & restore micro-benchmark on the live post-simulation world.
    let mut snap_us = Vec::with_capacity(SNAPSHOT_SAMPLE_ITERS as usize);
    let mut restore_us = Vec::with_capacity(SNAPSHOT_SAMPLE_ITERS as usize);
    for _ in 0..SNAPSHOT_SAMPLE_ITERS {
        let t0 = Instant::now();
        let snap = sim
            .engine()
            .fast_snapshot()
            .map_err(|e| format!("{} fast_snapshot failed: {e}", spec.id))?;
        snap_us.push(t0.elapsed().as_secs_f64() * 1_000_000.0);

        let t1 = Instant::now();
        sim.engine_mut()
            .fast_restore(&snap)
            .map_err(|e| format!("{} fast_restore failed: {e}", spec.id))?;
        restore_us.push(t1.elapsed().as_secs_f64() * 1_000_000.0);
    }
    let restored_state_hash = sim
        .engine()
        .state_hash()
        .map_err(|e| format!("{} post-restore state_hash failed: {e}", spec.id))?;
    let restored_fast_hash = sim
        .engine()
        .fast_state_hash_hex()
        .map_err(|e| format!("{} post-restore fast_state_hash_hex failed: {e}", spec.id))?;
    if restored_state_hash != final_state_hash || restored_fast_hash != final_fast_state_hash {
        return Err(format!(
            "{} fast_restore hash mismatch: state=({} vs {}), fast=({} vs {})",
            spec.id,
            restored_state_hash,
            final_state_hash,
            restored_fast_hash,
            final_fast_state_hash
        ));
    }

    // 5. Second completely independent run to prove deterministic reproducibility AND
    //    provide a cache-isolated Engine instance for apples-to-apples hashing comparison.
    let mut verify_sim = build_simulation(&prepared.json_text, &assets_dir, spec.seed, validation)?;
    for t in 0..total_ticks {
        let mut inp = input_for_tick(spec.input_profile, t);
        verify_sim
            .engine_mut()
            .step_reusing_input(&mut inp)
            .map_err(|e| format!("{} determinism replay step failed: {e}", spec.id))?;
    }
    let verify_state_hash = verify_sim
        .engine()
        .state_hash()
        .map_err(|e| format!("{} determinism state_hash failed: {e}", spec.id))?;
    let verify_fast_hash = verify_sim
        .engine()
        .fast_state_hash_hex()
        .map_err(|e| format!("{} determinism fast_state_hash_hex failed: {e}", spec.id))?;
    let deterministic_verified =
        verify_state_hash == final_state_hash && verify_fast_hash == final_fast_state_hash;
    if !deterministic_verified {
        return Err(format!(
            "{} determinism check FAILED across two independent runs",
            spec.id
        ));
    }

    // 6. Cache-isolated per-tick incremental Merkle `fast_state_hash` vs full canonical
    //    `state_hash` comparison.
    //    `sim` and `verify_sim` share identical tick state but have independent
    //    `StateHashCache` instances, so neither call gets a free ride on the other's sync.
    let _ = sim.engine().fast_state_hash()?;
    let _ = verify_sim.engine().state_hash()?;
    let mut fast_hash_us = Vec::with_capacity(HASH_SAMPLE_TICKS as usize);
    let mut full_hash_us = Vec::with_capacity(HASH_SAMPLE_TICKS as usize);
    for sample_idx in 0..HASH_SAMPLE_TICKS {
        let mut inp_fast = input_for_tick(spec.input_profile, total_ticks + sample_idx);
        sim.engine_mut()
            .step_reusing_input(&mut inp_fast)
            .map_err(|e| format!("{} fast-hash step failed: {e}", spec.id))?;
        let t_fast = Instant::now();
        let fast_digest = sim
            .engine()
            .fast_state_hash()
            .map_err(|e| format!("{} fast_state_hash failed: {e}", spec.id))?;
        black_box(fast_digest);
        fast_hash_us.push(t_fast.elapsed().as_secs_f64() * 1_000_000.0);

        let mut inp_full = input_for_tick(spec.input_profile, total_ticks + sample_idx);
        verify_sim
            .engine_mut()
            .step_reusing_input(&mut inp_full)
            .map_err(|e| format!("{} full-hash step failed: {e}", spec.id))?;
        let t_full = Instant::now();
        let full_digest = verify_sim
            .engine()
            .state_hash()
            .map_err(|e| format!("{} state_hash failed: {e}", spec.id))?;
        black_box(full_digest);
        full_hash_us.push(t_full.elapsed().as_secs_f64() * 1_000_000.0);
    }

    // Aggregate statistics.
    let step_mean_ms = step_ms_samples.iter().sum::<f64>() / (step_ms_samples.len().max(1) as f64);
    step_ms_samples.sort_by(f64::total_cmp);
    let step_p50_ms = percentile_sorted(&step_ms_samples, 0.50);
    let step_p95_ms = percentile_sorted(&step_ms_samples, 0.95);
    let ticks_per_sec = if step_mean_ms > 0.0 {
        1_000.0 / step_mean_ms
    } else {
        0.0
    };

    fast_hash_us.sort_by(f64::total_cmp);
    full_hash_us.sort_by(f64::total_cmp);
    snap_us.sort_by(f64::total_cmp);
    restore_us.sort_by(f64::total_cmp);

    let fast_state_hash_us = percentile_sorted(&fast_hash_us, 0.50);
    let state_hash_us = percentile_sorted(&full_hash_us, 0.50);
    let fast_state_hash_speedup = if fast_state_hash_us > 0.0 {
        state_hash_us / fast_state_hash_us
    } else {
        0.0
    };
    let fast_snapshot_us = percentile_sorted(&snap_us, 0.50);
    let fast_restore_us = percentile_sorted(&restore_us, 0.50);

    let ticks_f = f64::from(measured_ticks);
    let allocs_per_tick = total_alloc_calls as f64 / ticks_f;
    let bytes_per_tick = total_alloc_bytes as f64 / ticks_f;
    let alloc_breakdown = if include_alloc_breakdown {
        Some(collect_alloc_breakdown(
            spec,
            &prepared.json_text,
            &assets_dir,
            warmup_ticks,
            measured_ticks,
            validation,
            (allocs_per_tick, bytes_per_tick),
        )?)
    } else {
        None
    };

    Ok(GameBenchmarkResult {
        game: spec.id.to_owned(),
        display_name: spec.display_name.to_owned(),
        scene_path: spec.scene_rel_path.to_owned(),
        mode: spec.mode.to_owned(),
        entity_count: prepared.entity_count,
        engine_component_kinds: prepared.engine_component_kinds,
        stripped_custom_components: prepared.stripped_custom_components,
        seed: spec.seed,
        warmup_ticks,
        measured_ticks,
        cold_load_ms: round4(cold_load_ms),
        step_p50_ms: round4(step_p50_ms),
        step_p95_ms: round4(step_p95_ms),
        step_mean_ms: round4(step_mean_ms),
        ticks_per_sec: round2(ticks_per_sec),
        allocs_per_tick: round2(allocs_per_tick),
        bytes_per_tick: round2(bytes_per_tick),
        presentation_ref_entities,
        fast_state_hash_us: round2(fast_state_hash_us),
        state_hash_us: round2(state_hash_us),
        fast_state_hash_speedup: round2(fast_state_hash_speedup),
        fast_snapshot_us: round2(fast_snapshot_us),
        fast_restore_us: round2(fast_restore_us),
        final_state_hash,
        final_fast_state_hash,
        deterministic_verified,
        alloc_breakdown,
    })
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn compare_with_baseline(
    current: &BenchmarkReport,
    baseline_path: &Path,
    max_regression_pct: f64,
) -> Result<Vec<String>, String> {
    let raw = fs::read_to_string(baseline_path)
        .map_err(|e| format!("Failed reading baseline {}: {e}", baseline_path.display()))?;
    let baseline: BenchmarkReport = serde_json::from_str(&raw)
        .map_err(|e| format!("Failed parsing baseline {}: {e}", baseline_path.display()))?;

    let base_map: BTreeMap<&str, &GameBenchmarkResult> = baseline
        .games
        .iter()
        .map(|g| (g.game.as_str(), g))
        .collect();

    let mut regressions = Vec::new();
    for cur in &current.games {
        let Some(base) = base_map.get(cur.game.as_str()) else {
            continue;
        };
        let checks = [
            ("step_p50_ms", cur.step_p50_ms, base.step_p50_ms, 0.005),
            ("step_p95_ms", cur.step_p95_ms, base.step_p95_ms, 0.010),
            ("step_mean_ms", cur.step_mean_ms, base.step_mean_ms, 0.005),
            ("cold_load_ms", cur.cold_load_ms, base.cold_load_ms, 0.25),
            (
                "allocs_per_tick",
                cur.allocs_per_tick,
                base.allocs_per_tick,
                2.0,
            ),
            (
                "fast_state_hash_us",
                cur.fast_state_hash_us,
                base.fast_state_hash_us,
                15.0,
            ),
            (
                "fast_snapshot_us",
                cur.fast_snapshot_us,
                base.fast_snapshot_us,
                15.0,
            ),
            (
                "fast_restore_us",
                cur.fast_restore_us,
                base.fast_restore_us,
                15.0,
            ),
        ];
        for (metric, cur_val, base_val, noise_floor) in checks {
            if base_val <= 0.0 {
                continue;
            }
            let delta = cur_val - base_val;
            if delta <= noise_floor {
                continue;
            }
            let pct = (delta / base_val) * 100.0;
            if pct > max_regression_pct {
                regressions.push(format!(
                    "{}: {metric} regressed +{pct:.1}% ({base_val} -> {cur_val}, limit +{max_regression_pct:.1}%)",
                    cur.game
                ));
            }
        }
    }
    Ok(regressions)
}

fn select_games(requested: &[String]) -> Result<Vec<GameSpec>, String> {
    if requested.is_empty() {
        return Ok(FLAGSHIP_GAMES.to_vec());
    }
    let mut selected = Vec::with_capacity(requested.len());
    for name in requested {
        let Some(spec) = FLAGSHIP_GAMES.iter().copied().find(|g| g.id == name) else {
            let valid: Vec<&str> = FLAGSHIP_GAMES.iter().map(|g| g.id).collect();
            return Err(format!(
                "Unknown game '{name}'. Valid flagship games: {}",
                valid.join(", ")
            ));
        };
        selected.push(spec);
    }
    Ok(selected)
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let repo_root = detect_repo_root(args.repo_root.as_deref())?;
    let specs = select_games(&args.games)?;

    // Prime the process-wide built-in component registry once so the first game's
    // `cold_load_ms` is order-independent and reflects pure scene parse + build + tick 0.
    let _ = engine_runtime::application_registry()?;

    let mut results = Vec::with_capacity(specs.len());
    for spec in specs {
        let res = run_game_benchmark(
            spec,
            &repo_root,
            args.warmup,
            args.ticks,
            args.validation,
            args.alloc_breakdown,
        )?;
        results.push(res);
    }

    let report = BenchmarkReport {
        schema_version: 1,
        engine_version: engine_runtime::RUNTIME_VERSION.to_owned(),
        profile: if cfg!(debug_assertions) {
            "debug".to_owned()
        } else {
            "release".to_owned()
        },
        validation_policy: format_validation_policy(args.validation),
        warmup_ticks: args.warmup,
        measured_ticks: args.ticks,
        games: results,
    };

    let json_text = serde_json::to_string_pretty(&report)
        .map_err(|e| format!("Failed serializing benchmark JSON: {e}"))?;

    match args.json_out.as_deref() {
        Some(path) if path == Path::new("-") => {
            println!("{json_text}");
        }
        Some(path) => {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
            }
            fs::write(path, format!("{json_text}\n"))
                .map_err(|e| format!("Failed writing {}: {e}", path.display()))?;
            eprintln!("Wrote benchmark report to {}", path.display());
        }
        None => {
            println!("{json_text}");
        }
    }

    if let Some(baseline_path) = args.compare.as_deref() {
        let regressions = compare_with_baseline(&report, baseline_path, args.max_regression_pct)?;
        if !regressions.is_empty() {
            eprintln!("REGRESSION DETECTED against {}:", baseline_path.display());
            for line in &regressions {
                eprintln!("  - {line}");
            }
            return Err(format!(
                "{} benchmark regression(s) exceeded +{:.1}% threshold",
                regressions.len(),
                args.max_regression_pct
            ));
        }
        eprintln!(
            "Baseline comparison PASSED (<= +{:.1}% threshold) against {}",
            args.max_regression_pct,
            baseline_path.display()
        );
    }

    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
