//! Zero-compile scripted runtime execution and scaffolding (`runtime = "scripted"` in `engine.toml`).
//!
//! Enables sub-second agent and human iteration loops with zero `cargo` / `rustc` invocation:
//! `kiln feedback`, `kiln test`, `kiln health`, `kiln validate-scenes`, `kiln context`,
//! `kiln scenario`, `kiln simulate`, and `kiln play` run directly in-process via the prebuilt
//! `kiln` binary using `FeaturesPlugin` + `ScriptPlugin` + `Physics2dPlugin` / `PhysicsPlugin`.

use crate::{
    CliError,
    project::Project,
    scenario::{PreparedScenario, ScenarioRequest},
    store::{atomic_write_new, read_bounded},
    toolchain::{
        ManifestRuntime, TestOptions,
        feedback::{FeedbackCapture, FeedbackCase, compact_passing_cases},
    },
};
use engine_core::ValidationPolicy;
use serde_json::{Value, json};
use std::{fs, path::Path, time::Instant};

/// Zero-compile scripted project flags flattened onto `kiln new`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::Args)]
pub struct ScriptedNewArgs {
    /// Create a zero-compile scripted project (`runtime = "scripted"`, no Rust or Cargo.toml).
    #[arg(long, conflicts_with_all = ["sdk_path", "sdk_git"])]
    pub scripted: bool,
    /// Use 2D layout for `--scripted` projects (default).
    #[arg(long = "2d", conflicts_with = "dim_3d", requires = "scripted")]
    pub dim_2d: bool,
    /// Use 3D layout for `--scripted` projects.
    #[arg(long = "3d", conflicts_with = "dim_2d", requires = "scripted")]
    pub dim_3d: bool,
}

const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
const MAX_FAILURE_SUMMARY_ROWS: usize = 16;

/// Returns `true` if `root/engine.toml` exists and declares `runtime = "scripted"`.
/// Never panics or triggers compilation.
pub fn is_scripted_project(root: &Path) -> bool {
    let manifest_path = root.join("engine.toml");
    let Ok(bytes) = read_bounded(&manifest_path, MAX_MANIFEST_BYTES) else {
        return false;
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return false;
    };
    let Ok(doc) = toml::from_str::<toml::Value>(text) else {
        return false;
    };
    doc.get("runtime")
        .and_then(toml::Value::as_str)
        .is_some_and(|rt| rt == "scripted")
}

/// Inspect `runtime` field from a parsed `engine.toml` TOML document (defaults to `Rust`).
pub(crate) fn manifest_runtime_from_toml(doc: &toml::Value) -> ManifestRuntime {
    match doc.get("runtime").and_then(toml::Value::as_str) {
        Some("scripted") => ManifestRuntime::Scripted,
        _ => ManifestRuntime::Rust,
    }
}

/// Execute `kiln feedback` / `kiln feedback --batch` directly in-process for a
/// `runtime = "scripted"` project with zero `cargo build` or subprocess spawn.
pub fn run_feedback(
    project: &Project,
    cases: Vec<FeedbackCase>,
    batch: bool,
    compact_passing: bool,
    captures: Vec<FeedbackCapture>,
    validation: ValidationPolicy,
) -> Result<Value, CliError> {
    if !captures.is_empty() {
        return Err(CliError::new(
            "scripted_capture_unsupported",
            "GPU frame captures in scripted feedback are not enabled; run `kiln see` or `kiln play` for visual inspection, or omit --captures for instant CPU feedback.",
            json!({
                "runtime": "scripted",
                "captures_requested": captures.len(),
            }),
        ));
    }
    let started = Instant::now();
    let prep_started = Instant::now();
    let mut case_ids = Vec::with_capacity(cases.len());
    let mut requests = Vec::with_capacity(cases.len());
    for case in cases {
        case_ids.push(case.id);
        requests.push(case.scenario);
    }
    let mut prepared = PreparedScenario::observe_batch(project, requests)?;
    for scenario in &mut prepared {
        scenario.set_validation(validation);
    }
    let preparation_ms = prep_started.elapsed().as_secs_f64() * 1000.0;

    let exec_started = Instant::now();
    let run_one = |id: &str, scenario: &PreparedScenario| {
        let case_started = Instant::now();
        match scenario.execute_selected() {
            Ok(result) => {
                let outcome = if result["passed"] == true {
                    "passed"
                } else {
                    "failed"
                };
                json!({
                    "id": id,
                    "outcome": outcome,
                    "elapsed_ms": case_started.elapsed().as_secs_f64() * 1000.0,
                    "result": result,
                })
            }
            Err(error) => json!({
                "id": id,
                "outcome": "error",
                "elapsed_ms": case_started.elapsed().as_secs_f64() * 1000.0,
                "error": error,
            }),
        }
    };
    let workers = if case_ids.len() > 1 {
        std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(case_ids.len())
            .min(8)
    } else {
        1
    };
    let case_reports: Vec<Value> = if workers <= 1 {
        case_ids
            .iter()
            .zip(prepared.iter())
            .map(|(id, scenario)| run_one(id, scenario))
            .collect()
    } else {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let next = AtomicUsize::new(0);
        let slots: Vec<std::sync::Mutex<Option<Value>>> = (0..case_ids.len())
            .map(|_| std::sync::Mutex::new(None))
            .collect();
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let next_ref = &next;
                let ids_ref = &case_ids;
                let prepared_ref = &prepared;
                let slots_ref = &slots;
                scope.spawn(move || {
                    loop {
                        let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                        if idx >= ids_ref.len() {
                            break;
                        }
                        let report = run_one(&ids_ref[idx], &prepared_ref[idx]);
                        *slots_ref[idx].lock().unwrap_or_else(|e| e.into_inner()) = Some(report);
                    }
                });
            }
        });
        slots
            .into_iter()
            .map(|slot| {
                slot.into_inner()
                    .unwrap_or_else(|e| e.into_inner())
                    .expect("scripted feedback worker produced case report")
            })
            .collect()
    };
    let execution_ms = exec_started.elapsed().as_secs_f64() * 1000.0;

    // Recheck observed scene files so concurrent edits during execution cannot silently pass.
    PreparedScenario::verify_batch_sources(project, &prepared).map_err(|cause| {
        CliError::new(
            "feedback_source_changed",
            "Scenario sources changed during feedback; rerun against current content",
            json!({ "cause": cause }),
        )
    })?;

    let passed = case_reports.iter().all(|c| c["outcome"] == "passed");
    let failure_summary = if !passed {
        let rows = collect_failure_summary(&case_reports);
        (!rows.is_empty()).then_some(rows)
    } else {
        None
    };

    let total_ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut response = json!({
        "passed": passed,
        "scope": if batch { "scripted_feedback_batch" } else { "scripted_feedback" },
        "runtime": "scripted",
        "zero_compile": true,
        "acceptance": false,
        "build_route": "scripted_in_process",
        "worker_launch": "in_process",
        "validation": validation,
        "timings_ms": {
            "dependency_resolution": 0.0,
            "native_cargo": 0.0,
            "preparation": preparation_ms,
            "scenario": execution_ms,
            "total": total_ms,
        },
    });
    if let Some(summary) = failure_summary {
        response["failure_summary"] = Value::Array(summary);
    }
    if batch {
        let cases_value = Value::Array(case_reports);
        response["cases"] = if compact_passing {
            compact_passing_cases(&cases_value)
        } else {
            cases_value
        };
        response["case_count"] = json!(case_ids.len());
    } else {
        let mut first = case_reports.into_iter().next().unwrap_or(Value::Null);
        if first["outcome"] == "error" {
            let err = &first["error"];
            return Err(CliError::new(
                err["code"].as_str().unwrap_or("scripted_feedback_error"),
                err["message"]
                    .as_str()
                    .unwrap_or("Scripted scenario failed"),
                err["details"].clone(),
            ));
        }
        response["scenario"] = first["result"].take();
    }
    Ok(response)
}

/// Run all scenarios declared under `tests = [...]` in a `runtime = "scripted"` project's
/// `engine.toml` directly in-process with zero Rust compilation.
pub fn run_test_suite(root: &Path, options: TestOptions) -> Result<Value, CliError> {
    let started = Instant::now();
    let (root, manifest) = crate::toolchain::manifest(root)?;
    let project = Project::open(&root)?;
    let mut cases = Vec::with_capacity(manifest.tests.len());
    for test_rel in &manifest.tests {
        let abs = crate::project::confined_path(&root, test_rel, false)?;
        let bytes = read_bounded(&abs, 16 * 1024 * 1024)?;
        let scenario: ScenarioRequest = serde_json::from_slice(&bytes).map_err(|err| {
            CliError::new(
                "invalid_scenario",
                format!("Failed to parse scenario '{test_rel}': {err}"),
                json!({ "path": test_rel }),
            )
        })?;
        cases.push(FeedbackCase {
            id: test_rel.clone(),
            scenario,
        });
    }

    if cases.is_empty() {
        return Ok(json!({
            "passed": true,
            "scope": "scripted_tests",
            "runtime": "scripted",
            "zero_compile": true,
            "rust_tests": "skipped_scripted",
            "cases": [],
            "case_count": 0,
            "test_timings_seconds": {
                "rust": 0.0,
                "scenarios": started.elapsed().as_secs_f64(),
            },
        }));
    }

    let mut report = run_feedback(
        &project,
        cases,
        true,
        options.compact,
        Vec::new(),
        ValidationPolicy::Full,
    )?;
    report["scope"] = json!("scripted_tests");
    report["rust_tests"] = json!("skipped_scripted");
    report["test_timings_seconds"] = json!({
        "rust": 0.0,
        "scenarios": started.elapsed().as_secs_f64(),
    });
    Ok(report)
}

fn collect_failure_summary(cases: &[Value]) -> Vec<Value> {
    let mut rows = Vec::new();
    for case in cases {
        if rows.len() >= MAX_FAILURE_SUMMARY_ROWS {
            break;
        }
        let case_id = case["id"].as_str().unwrap_or("scenario");
        if case["outcome"] == "error" {
            rows.push(json!({
                "case_id": case_id,
                "kind": "error",
                "code": case["error"]["code"],
                "message": case["error"]["message"],
            }));
            continue;
        }
        let scenario = &case["result"];
        if scenario["passed"] == true {
            continue;
        }
        if !scenario["fault"].is_null() && rows.len() < MAX_FAILURE_SUMMARY_ROWS {
            rows.push(json!({
                "case_id": case_id,
                "kind": "fault",
                "fault": scenario["fault"],
            }));
        }
        if let Some(assertions) = scenario["assertions"].as_array() {
            for assertion in assertions {
                if rows.len() >= MAX_FAILURE_SUMMARY_ROWS {
                    break;
                }
                if assertion["passed"] != true {
                    rows.push(json!({
                        "case_id": case_id,
                        "kind": "assertion",
                        "path": assertion["path"],
                        "op": assertion["op"],
                        "expected": assertion["expected"],
                        "actual": assertion["actual"],
                    }));
                }
            }
        }
        if let Some(save) = scenario
            .get("continuation")
            .or_else(|| scenario.get("save_continuation"))
            && save["passed"] == false
            && rows.len() < MAX_FAILURE_SUMMARY_ROWS
        {
            rows.push(json!({
                "case_id": case_id,
                "kind": "save_continuation",
                "save_continuation": save,
            }));
        }
    }
    rows
}

/// Scaffold a zero-compile, zero-Rust scripted project (`kiln new <dir> --scripted [--2d|--3d]`).
/// Writes only `engine.toml`, `scenes/main.scene.json`, `tests/smoke.scenario.json`, and `README.md`.
pub fn scaffold_scripted(path: &Path, is_3d: bool) -> Result<Value, CliError> {
    if path.exists() {
        return Err(CliError::new(
            "path_exists",
            "Choose a new project directory",
            json!({ "path": path }),
        ));
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("scripted-game")
        .to_owned();
    let dimension = if is_3d { "3d" } else { "2d" };

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
    }
    fs::create_dir(path).map_err(|e| CliError::io(path, e))?;
    fs::create_dir_all(path.join("scenes")).map_err(|e| CliError::io(path, e))?;
    fs::create_dir_all(path.join("tests")).map_err(|e| CliError::io(path, e))?;

    let manifest_toml = format!(
        "format_version = 1\nname = {:?}\nruntime = \"scripted\"\nentry_scene = \"scenes/main.scene.json\"\ntests = [\n  \"tests/smoke.scenario.json\",\n]\n\n[build]\nphysics2d = {}\nphysics3d = {}\n",
        name, !is_3d, is_3d
    );
    let scene_json = if is_3d {
        starter_scene_3d(&name)
    } else {
        starter_scene_2d(&name)
    };
    let scenario_json = starter_smoke_scenario(is_3d);
    let readme = format!(
        "# {name}\n\nZero-compile Kiln scripted {dimension} project (`runtime = \"scripted\"`). No Rust toolchain or `Cargo.toml` required.\n\n## Instant Workflow\n\n```bash\nkiln health --project .\nkiln feedback --project . --request tests/smoke.scenario.json\nkiln test --project .\nkiln play --project .\n```\n"
    );

    let files = [
        ("engine.toml", manifest_toml),
        (
            "scenes/main.scene.json",
            serde_json::to_string_pretty(&scene_json).map_err(crate::serialization_error)? + "\n",
        ),
        (
            "tests/smoke.scenario.json",
            serde_json::to_string_pretty(&scenario_json).map_err(crate::serialization_error)?
                + "\n",
        ),
        ("README.md", readme),
    ];

    for (rel, content) in &files {
        atomic_write_new(&path.join(rel), content.as_bytes())?;
    }

    let project_display = path.to_string_lossy().replace('\\', "/");
    Ok(json!({
        "created": true,
        "runtime": "scripted",
        "dimension": dimension,
        "zero_compile": true,
        "project": path,
        "name": name,
        "entry_scene": "scenes/main.scene.json",
        "files": files.iter().map(|(rel, _)| *rel).collect::<Vec<_>>(),
        "next_commands": {
            "health": format!("kiln health --project {project_display}"),
            "feedback": format!("kiln feedback --project {project_display} --request tests/smoke.scenario.json"),
            "test": format!("kiln test --project {project_display}"),
            "play": format!("kiln play --project {project_display}"),
        },
    }))
}

const STARTER_DIRECTOR_ID: &str = "50000000-0000-4000-8000-000000000001";
const STARTER_PLAYER_ID: &str = "50000000-0000-4000-8000-000000000002";
const STARTER_GOAL_ID: &str = "50000000-0000-4000-8000-000000000003";
const STARTER_HUD_ID: &str = "50000000-0000-4000-8000-000000000004";
const STARTER_FLOOR_ID: &str = "50000000-0000-4000-8000-000000000005";

fn starter_player_script(is_3d: bool) -> String {
    if is_3d {
        r#"if tick() == 0 {
  game_set("score", 0);
  game_set("status", "playing");
  game_set("dashes", 0);
}
let speed = get_param("speed", 6.0);
let mx = input_axis("move_left", "move_right");
let mz = input_axis("move_up", "move_down");
let mult = 1.0;
if input_pressed("dash") {
  game_add("dashes", 1);
  mult = 2.5;
  trigger_camera_shake(0.25);
}
move_by(mx * speed * mult * dt(), 0.0, mz * speed * mult * dt());
let px = clamp(get_pos_x(), -6.0, 6.0);
let pz = clamp(get_pos_z(), -6.0, 6.0);
set_pos(px, get_pos_y(), pz);
let goal = find_entity_by_label("Goal Crystal");
if goal != null && is_active(goal) && distance_to(goal) < 1.1 {
  game_add("score", 100);
  game_set("status", "won");
  set_visible(goal, false);
  set_active(goal, false);
  emit_event("goal_collected", 100);
}
let hud = find_entity_by_label("HUD");
if hud != null {
  set_ui_text(hud, "SCORE: " + str(game_get("score", 0)) + " | " + str(game_get("status", "playing")));
}
"#
        .to_owned()
    } else {
        r#"if tick() == 0 {
  game_set("score", 0);
  game_set("status", "playing");
  game_set("dashes", 0);
}
let speed = get_param("speed", 6.0);
let mx = input_axis("move_left", "move_right");
let my = input_axis("move_down", "move_up");
let mult = 1.0;
if input_pressed("dash") {
  game_add("dashes", 1);
  mult = 2.5;
  trigger_camera_shake(0.25);
}
move_by(mx * speed * mult * dt(), my * speed * mult * dt());
let px = clamp(get_pos_x(), -6.0, 6.0);
let py = clamp(get_pos_y(), -4.0, 4.0);
set_pos(px, py);
let goal = find_entity_by_label("Goal Star");
if goal != null && is_active(goal) && distance_to(goal) < 1.1 {
  game_add("score", 100);
  game_set("status", "won");
  set_visible(goal, false);
  set_active(goal, false);
  emit_event("goal_collected", 100);
}
let hud = find_entity_by_label("HUD");
if hud != null {
  set_ui_text(hud, "SCORE: " + str(game_get("score", 0)) + " | " + str(game_get("status", "playing")));
}
"#
        .to_owned()
    }
}

fn starter_input_bindings() -> Value {
    json!({
        "bindings": [
            { "action": "move_left", "code": "KeyA", "kind": "keyboard", "value": 1 },
            { "action": "move_left", "code": "ArrowLeft", "kind": "keyboard", "value": 1 },
            { "action": "move_right", "code": "KeyD", "kind": "keyboard", "value": 1 },
            { "action": "move_right", "code": "ArrowRight", "kind": "keyboard", "value": 1 },
            { "action": "move_up", "code": "KeyW", "kind": "keyboard", "value": 1 },
            { "action": "move_up", "code": "ArrowUp", "kind": "keyboard", "value": 1 },
            { "action": "move_down", "code": "KeyS", "kind": "keyboard", "value": 1 },
            { "action": "move_down", "code": "ArrowDown", "kind": "keyboard", "value": 1 },
            { "action": "dash", "code": "Space", "kind": "keyboard", "value": 1 }
        ]
    })
}

fn starter_hud_entity() -> Value {
    json!({
        "label": "HUD",
        "parent": null,
        "components": {
            "engine.ui@1": {
                "kind": "text",
                "text": "SCORE: 0 | playing",
                "rect": [16.0, 16.0, 320.0, 32.0],
                "anchor": "top_left",
                "color": [0.95, 0.98, 1.0, 1.0],
                "background": [0.06, 0.09, 0.16, 0.72],
                "font_size": 18.0,
                "visible": true,
                "z_index": 10,
                "action": null,
                "binding": null,
                "fit_viewport": true
            }
        }
    })
}

fn starter_scene_2d(name: &str) -> Value {
    json!({
        "schema_version": 1,
        "id": "50000000-0000-4000-8000-000000000000",
        "label": name,
        "entities": {
            STARTER_DIRECTOR_ID: {
                "label": "Camera & Input",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    "engine.camera2d@1": {
                        "height": 12.0,
                        "minimum_width": 16.0,
                        "viewport_insets": [0, 0, 0, 0]
                    },
                    "engine.camera_shake2d@1": {
                        "active": true,
                        "decay": 2.5,
                        "frequency": 24.0,
                        "max_offset": [0.3, 0.3],
                        "seed": 7,
                        "trauma": 0.0
                    },
                    "engine.input_map@1": starter_input_bindings()
                }
            },
            STARTER_PLAYER_ID: {
                "label": "Player",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [0.8, 0.8, 0.8]
                    },
                    "engine.shape@1": {
                        "kind": "box",
                        "color": [0.22, 0.88, 0.96]
                    },
                    "engine.presentation@1": {
                        "active": true,
                        "role": "player"
                    },
                    "engine.script@1": {
                        "enabled": true,
                        "fuel_limit": 2048,
                        "params": { "speed": 6.0 },
                        "source": starter_player_script(false)
                    }
                }
            },
            STARTER_GOAL_ID: {
                "label": "Goal Star",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [3.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [0.65, 0.65, 0.65]
                    },
                    "engine.shape@1": {
                        "kind": "sphere",
                        "color": [1.0, 0.84, 0.22]
                    },
                    "engine.presentation@1": {
                        "active": true,
                        "role": "collectible"
                    }
                }
            },
            STARTER_HUD_ID: starter_hud_entity()
        }
    })
}

fn starter_scene_3d(name: &str) -> Value {
    json!({
        "schema_version": 1,
        "id": "50000000-0000-4000-8000-000000000000",
        "label": name,
        "entities": {
            STARTER_DIRECTOR_ID: {
                "label": "Camera & Pipeline",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    "engine.follow_camera@1": {
                        "target": STARTER_PLAYER_ID,
                        "distance": 12.0,
                        "pitch": 0.65,
                        "yaw": 0.0,
                        "offset": [0.0, 0.5, 0.0],
                        "follow_factor": 0.2,
                        "enabled": true
                    },
                    "engine.camera_shake3d@1": {
                        "active": true,
                        "decay": 2.4,
                        "frequency": 22.0,
                        "max_angle": 0.025,
                        "max_offset": [0.25, 0.2, 0.15],
                        "seed": 7,
                        "trauma": 0.0
                    },
                    "engine.input_map@1": starter_input_bindings()
                }
            },
            STARTER_FLOOR_ID: {
                "label": "Arena Floor",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [0.0, -0.5, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [14.0, 0.4, 14.0]
                    },
                    "engine.shape@1": {
                        "kind": "box",
                        "color": [0.14, 0.18, 0.26]
                    },
                    "engine.presentation@1": {
                        "active": true,
                        "role": "environment"
                    }
                }
            },
            STARTER_PLAYER_ID: {
                "label": "Player",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [0.0, 0.5, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [0.8, 0.8, 0.8]
                    },
                    "engine.shape@1": {
                        "kind": "capsule",
                        "color": [0.22, 0.88, 0.96]
                    },
                    "engine.presentation@1": {
                        "active": true,
                        "role": "player"
                    },
                    "engine.script@1": {
                        "enabled": true,
                        "fuel_limit": 2048,
                        "params": { "speed": 6.0 },
                        "source": starter_player_script(true)
                    }
                }
            },
            STARTER_GOAL_ID: {
                "label": "Goal Crystal",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [3.0, 0.5, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [0.65, 0.65, 0.65]
                    },
                    "engine.shape@1": {
                        "kind": "sphere",
                        "color": [1.0, 0.84, 0.22]
                    },
                    "engine.presentation@1": {
                        "active": true,
                        "role": "collectible"
                    }
                }
            },
            STARTER_HUD_ID: starter_hud_entity()
        }
    })
}

fn starter_smoke_scenario(_is_3d: bool) -> Value {
    json!({
        "path": "scenes/main.scene.json",
        "ticks": 40,
        "seed": 7,
        "checkpoint_at": 20,
        "actions": [
            { "actions": { "move_right": 1.0, "dash": 1.0 }, "hold": 2 },
            { "actions": { "move_right": 1.0 }, "hold": 38 }
        ],
        "assertions": [
            {
                "op": "eq",
                "path": "/resources/engine.script_state@1/globals/score",
                "value": 100
            },
            {
                "op": "eq",
                "path": "/resources/engine.script_state@1/globals/status",
                "value": "won"
            },
            {
                "op": "eq",
                "path": "/resources/engine.script_state@1/globals/dashes",
                "value": 1
            },
            {
                "op": "eq",
                "path": "/resources/engine.script_state@1/last_errors",
                "value": []
            }
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Cli, Command, context::build_project_context, health::build_project_health,
        toolchain::feedback::FeedbackRequest, validate_scenes::validate_project_scenes,
    };
    use clap::Parser;
    use std::path::PathBuf;

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap()
    }

    fn assert_no_rust_files(dir: &Path) {
        assert!(!dir.join("Cargo.toml").exists());
        assert!(!dir.join("Cargo.lock").exists());
        assert!(!dir.join("game").exists());
        fn walk(p: &Path) {
            for entry in fs::read_dir(p).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if path.is_dir() {
                    walk(&path);
                } else {
                    assert_ne!(
                        path.extension().and_then(|e| e.to_str()),
                        Some("rs"),
                        "unexpected Rust file in scripted project: {}",
                        path.display()
                    );
                }
            }
        }
        walk(dir);
    }

    #[test]
    fn cli_parses_new_scripted_flags() {
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let parsed =
                    Cli::try_parse_from(["kiln", "new", "my-arcade", "--scripted"]).unwrap();
                assert!(matches!(
                    parsed.command,
                    Command::New {
                        scripted_args: ScriptedNewArgs {
                            scripted: true,
                            dim_2d: false,
                            dim_3d: false,
                        },
                        ..
                    }
                ));
                let parsed_3d =
                    Cli::try_parse_from(["kiln", "new", "my-3d", "--scripted", "--3d"]).unwrap();
                assert!(matches!(
                    parsed_3d.command,
                    Command::New {
                        scripted_args: ScriptedNewArgs {
                            scripted: true,
                            dim_3d: true,
                            ..
                        },
                        ..
                    }
                ));
                let parsed_2d =
                    Cli::try_parse_from(["kiln", "new", "my-2d", "--scripted", "--2d"]).unwrap();
                assert!(matches!(
                    parsed_2d.command,
                    Command::New {
                        scripted_args: ScriptedNewArgs {
                            scripted: true,
                            dim_2d: true,
                            dim_3d: false,
                        },
                        ..
                    }
                ));
                assert!(Cli::try_parse_from(["kiln", "new", "bad", "--3d"]).is_err());
                assert!(
                    Cli::try_parse_from(["kiln", "new", "bad", "--scripted", "--2d", "--3d"])
                        .is_err()
                );
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn scaffold_scripted_2d_and_3d_pass_health_context_validate_feedback_and_test_zero_compile() {
        for is_3d in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().join(if is_3d { "demo-3d" } else { "demo-2d" });
            let receipt = scaffold_scripted(&dir, is_3d).unwrap();
            assert_eq!(receipt["created"], true);
            assert_eq!(receipt["runtime"], "scripted");
            assert_eq!(receipt["zero_compile"], true);
            assert_eq!(receipt["dimension"], if is_3d { "3d" } else { "2d" });
            assert_no_rust_files(&dir);
            assert!(is_scripted_project(&dir));

            let validation = validate_project_scenes(&dir, None).unwrap();
            assert_eq!(validation["passed"], true, "{validation}");
            assert_eq!(validation["total_errors"], 0, "{validation}");

            let health = build_project_health(&dir, 10).unwrap();
            assert_eq!(health["passed"], true, "{health}");
            assert_eq!(health["issue_count"], 0, "{health}");
            assert_eq!(health["performance"]["advisory_count"], 0, "{health}");

            let ctx = build_project_context(&dir).unwrap();
            assert_eq!(ctx["project"]["runtime"], "scripted");
            assert_eq!(ctx["project"]["has_manifest"], true);

            let scenario_bytes = fs::read(dir.join("tests/smoke.scenario.json")).unwrap();
            let scenario: ScenarioRequest = serde_json::from_slice(&scenario_bytes).unwrap();
            let project = Project::open(&dir).unwrap();
            let fb = project
                .feedback(FeedbackRequest {
                    scenario,
                    captures: vec![],
                    timeout_ms: 10_000,
                    validation: ValidationPolicy::Full,
                })
                .unwrap();
            assert_eq!(fb["passed"], true, "{fb}");
            assert_eq!(fb["runtime"], "scripted");
            assert_eq!(fb["zero_compile"], true);
            assert_eq!(fb["timings_ms"]["native_cargo"], 0.0);
            assert_eq!(fb["scenario"]["continuation"]["passed"], true, "{fb}");

            let suite = crate::toolchain::test_project(&dir).unwrap();
            assert_eq!(suite["passed"], true, "{suite}");
            assert_eq!(suite["runtime"], "scripted");
            assert_eq!(suite["rust_tests"], "skipped_scripted");
        }
    }

    #[test]
    fn example_scripted_arcade_runs_zero_compile_end_to_end() {
        let dir = repo_root().join("examples/scripted-arcade");
        assert!(dir.is_dir(), "missing {}", dir.display());
        assert_no_rust_files(&dir);
        assert!(is_scripted_project(&dir));

        let validation = validate_project_scenes(&dir, None).unwrap();
        assert_eq!(validation["passed"], true, "{validation}");
        assert_eq!(validation["total_errors"], 0, "{validation}");

        let health = build_project_health(&dir, 10).unwrap();
        assert_eq!(health["passed"], true, "{health}");
        assert_eq!(health["issue_count"], 0, "{health}");

        let ctx = build_project_context(&dir).unwrap();
        assert_eq!(ctx["project"]["runtime"], "scripted");
        assert_eq!(ctx["project"]["name"], "Prism Dash");

        let scenario_bytes = fs::read(dir.join("tests/playthrough.scenario.json")).unwrap();
        let scenario: ScenarioRequest = serde_json::from_slice(&scenario_bytes).unwrap();
        let project = Project::open(&dir).unwrap();
        let started = Instant::now();
        let fb = project
            .feedback(FeedbackRequest {
                scenario,
                captures: vec![],
                timeout_ms: 10_000,
                validation: ValidationPolicy::Full,
            })
            .unwrap();
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(fb["passed"], true, "{fb}");
        assert_eq!(fb["runtime"], "scripted");
        assert_eq!(fb["zero_compile"], true);
        assert_eq!(fb["timings_ms"]["native_cargo"], 0.0);
        assert_eq!(fb["scenario"]["continuation"]["passed"], true, "{fb}");
        assert!(
            elapsed_ms < 5_000.0,
            "zero-compile feedback unexpectedly slow: {elapsed_ms}ms"
        );

        let suite = crate::toolchain::test_project(&dir).unwrap();
        assert_eq!(suite["passed"], true, "{suite}");
        assert_eq!(suite["case_count"], 2, "{suite}");
        assert_eq!(suite["rust_tests"], "skipped_scripted");
    }

    #[test]
    fn ember_vault_parallel_scripted_test_suite_preserves_order_and_passes_zero_compile() {
        let dir = repo_root().join("examples/ember-vault");
        if !dir.is_dir() {
            return;
        }
        assert!(is_scripted_project(&dir));
        let suite = crate::toolchain::test_project(&dir).unwrap();
        assert_eq!(suite["passed"], true, "{suite}");
        assert_eq!(suite["runtime"], "scripted");
        assert_eq!(suite["zero_compile"], true);
        assert_eq!(suite["rust_tests"], "skipped_scripted");
        assert_eq!(suite["case_count"], 4, "{suite}");
        let ids: Vec<&str> = suite["cases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            vec![
                "tests/escape_win.scenario.json",
                "tests/hazard_loss.scenario.json",
                "tests/dash_combo.scenario.json",
                "tests/iframes_checkpoint.scenario.json",
            ]
        );
    }
}
