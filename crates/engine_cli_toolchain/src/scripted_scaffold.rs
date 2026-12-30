//! Zero-compile scripted project scaffolding (`kiln new --scripted [--2d|--3d]`).

use crate::{CliError, store::atomic_write_new};
use serde_json::{Value, json};
use std::{fs, path::Path};

// Zero-compile scripted project flags flattened onto `kiln new`.
// Not a doc comment: with `defer`, clap would use it as `kiln new`'s description.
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
    let trace = "why --scenario tests/smoke.scenario.json --pointer /resources/engine.script_state@1/globals/status --compact";
    let fork = "branch --scenario tests/smoke.scenario.json --at 17 --try move_right --try move_left --replay move_right --compact";
    let readme = format!(
        "# {name}\n\nZero-compile Kiln scripted {dimension} project (`runtime = \"scripted\"`). No Rust toolchain or `Cargo.toml` required.\n\n## Instant Workflow\n\n```bash\nkiln health --project .\nkiln feedback --project . --request tests/smoke.scenario.json --compact\nkiln test --project . --compact\nkiln play --project .\n```\n\n## Compare moves\n\nFind the controls, trace the change in status and try two moves just before the starter reaches the goal. The verified input tape is in `result.replay.scenario`.\n\n```bash\nkiln discover --kind action\nkiln {trace}\nkiln {fork}\n```\n"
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
            "context": format!("kiln context --project {project_display} --compact"),
            "why": format!("kiln {trace} --project {project_display}"),
            "branch": format!("kiln {fork} --project {project_display}"),
            "feedback": format!("kiln feedback --project {project_display} --request tests/smoke.scenario.json --compact"),
            "test": format!("kiln test --project {project_display} --compact"),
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
