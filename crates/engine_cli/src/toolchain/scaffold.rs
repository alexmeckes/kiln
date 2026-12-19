//! SDK root discovery and new manifest project scaffolding.
use super::*;

pub(super) fn find_sdk_root_in_ancestors(start: &Path) -> Option<PathBuf> {
    start.ancestors().find_map(|ancestor| {
        if ancestor.join("crates/engine_core/Cargo.toml").is_file() {
            fs::canonicalize(ancestor).ok()
        } else {
            None
        }
    })
}

pub(super) fn resolve_sdk_root_from(
    compiled_manifest_dir: &Path,
    exe_path: Option<&Path>,
    cwd: Option<&Path>,
) -> Result<PathBuf, CliError> {
    let compiled_sdk = compiled_manifest_dir.join("../..");
    if let Ok(sdk) = fs::canonicalize(&compiled_sdk)
        && sdk.join("crates/engine_core/Cargo.toml").is_file()
    {
        return Ok(sdk);
    }
    if let Some(exe) = exe_path
        && let Some(sdk) = find_sdk_root_in_ancestors(exe)
    {
        return Ok(sdk);
    }
    if let Some(dir) = cwd
        && let Some(sdk) = find_sdk_root_in_ancestors(dir)
    {
        return Ok(sdk);
    }
    fs::canonicalize(&compiled_sdk).map_err(|e| CliError::io(&compiled_sdk, e))
}

/// Supported Rust game starter templates for `kiln new --template <NAME>`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScaffoldTemplate {
    #[default]
    Game,
    Action3d,
    Horde2d,
    Tactics2d,
}

impl ScaffoldTemplate {
    pub const VALID_NAMES: &'static [&'static str] =
        &["scene", "game", "3d-action", "2d-horde", "2d-tactics"];

    pub fn name(self) -> &'static str {
        match self {
            Self::Game => "game",
            Self::Action3d => "3d-action",
            Self::Horde2d => "2d-horde",
            Self::Tactics2d => "2d-tactics",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CliError> {
        match raw.trim() {
            "game" => Ok(Self::Game),
            "3d-action" => Ok(Self::Action3d),
            "2d-horde" => Ok(Self::Horde2d),
            "2d-tactics" => Ok(Self::Tactics2d),
            other => {
                let lower = other.to_ascii_lowercase();
                let mut suggestions: Vec<&'static str> = Self::VALID_NAMES
                    .iter()
                    .copied()
                    .filter(|cand| {
                        cand.contains(&lower)
                            || lower.contains(cand)
                            || (lower.contains("3d") && cand.starts_with("3d"))
                            || (lower.contains("2d") && cand.starts_with("2d"))
                            || (lower.contains("action") && *cand == "3d-action")
                            || (lower.contains("horde") && *cand == "2d-horde")
                            || (lower.contains("tactic") && *cand == "2d-tactics")
                    })
                    .collect();
                if suggestions.is_empty() {
                    suggestions.extend_from_slice(Self::VALID_NAMES);
                }
                Err(CliError::new(
                    "unknown_template",
                    format!(
                        "Unknown template '{other}'; valid templates are: {}",
                        Self::VALID_NAMES.join(", ")
                    ),
                    json!({
                        "template": other,
                        "valid_templates": Self::VALID_NAMES,
                        "suggestions": suggestions,
                    }),
                ))
            }
        }
    }

    fn build_settings(self) -> BuildSettings {
        match self {
            Self::Action3d => BuildSettings {
                jobs: 2,
                physics2d: false,
                physics3d: true,
            },
            Self::Game | Self::Horde2d | Self::Tactics2d => BuildSettings {
                jobs: 2,
                physics2d: true,
                physics3d: false,
            },
        }
    }
}

pub fn scaffold(path: &Path) -> Result<Value, CliError> {
    scaffold_with_template(path, ScaffoldTemplate::Game)
}

pub fn scaffold_with_template(path: &Path, template: ScaffoldTemplate) -> Result<Value, CliError> {
    if path.exists() {
        return Err(CliError::new(
            "path_exists",
            "Choose a new project directory",
            json!({"path":path}),
        ));
    }
    let exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    let sdk = display_path(&resolve_sdk_root_from(
        Path::new(env!("CARGO_MANIFEST_DIR")),
        exe.as_deref(),
        cwd.as_deref(),
    )?);
    fs::create_dir_all(path).map_err(|e| CliError::io(path, e))?;
    let root = fs::canonicalize(path).map_err(|e| CliError::io(path, e))?;
    let display_root = display_path(&root);
    let manifest = Manifest {
        format_version: 1,
        name: display_root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into(),
        entry_scene: "scenes/main.scene.json".into(),
        game_crate: "game".into(),
        engine_path: sdk.clone(),
        tests: vec!["tests/advance.scenario.json".into()],
        build: template.build_settings(),
    };
    let sdk_crate = |name: &str| {
        toml::to_string(&BTreeMap::from([(
            "path",
            sdk.join("crates").join(name).to_string_lossy().into_owned(),
        )]))
        .unwrap()
        .trim()
        .strip_prefix("path = ")
        .unwrap()
        .to_owned()
    };
    let workspace = include_str!("../../templates/workspace.toml");
    let package = |name: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n")
    };
    let mut game = format!(
        "{}[dependencies]\nengine_core = {{ path = {} }}\nserde = {{ version = \"1\", features = [\"derive\"] }}\nserde_json = {{ version = \"1\", features = [\"float_roundtrip\"] }}\nbevy_ecs = {{ version = \"=0.19.1\", default-features = false, features = [\"std\"] }}\n",
        package("game"),
        sdk_crate("engine_core")
    );
    game.push_str(&format!(
        "engine_features = {{ path = {} }}\nengine_physics = {{ path = {} }}\n",
        sdk_crate("engine_features"),
        sdk_crate("engine_physics"),
    ));
    if manifest.build.physics2d {
        game.push_str(&format!(
            "engine_physics2d = {{ path = {} }}\n",
            sdk_crate("engine_physics2d"),
        ));
    }
    game.push_str(&format!(
        "engine_model = {{ path = {} }}\nglam = {{ version = \"=0.30.10\", features = [\"scalar-math\", \"libm\"] }}\nlibm = \"=0.2.16\"\n",
        sdk_crate("engine_model")
    ));
    let native = format!(
        r#"{}[[bin]]
name = "engine_project"
path = "src/main.rs"

[features]
engine-feedback-worker = []

[[example]]
name = "engine_project"
path = "src/feedback.rs"
required-features = ["engine-feedback-worker"]

[[example]]
name = "engine_authoring"
path = "src/authoring.rs"
required-features = ["engine-feedback-worker"]

[dependencies]
game = {{ path = "../game" }}
engine_runtime = {{ path = {}, default-features = false }}
engine_cli = {{ path = {}, default-features = false }}
"#,
        package("engine_project_native"),
        sdk_crate("engine_runtime"),
        sdk_crate("engine_cli")
    );
    let web = format!(
        "{}[lib]\ncrate-type = [\"cdylib\"]\n[dependencies]\ngame = {{ path = \"../game\" }}\nengine_runtime = {{ path = {}, default-features = false }}\nengine_web = {{ path = {}, default-features = false, features = [\"webgpu\", \"webgl\"] }}\nwasm-bindgen = \"={BINDGEN_VERSION}\"\n",
        package("engine_project_web"),
        sdk_crate("engine_runtime"),
        sdk_crate("engine_web")
    );
    let game_lib_rs = template_game_source(template);
    let mut files = BTreeMap::from([
        ("README.md", "# Game project\n\nRun `engine feedback --project . --request tests/advance.scenario.json` for the first gameplay assertion. Build the native/Wasm pair with `engine build --project . --profile dev` when you need Studio or cross-runtime verification.\n\nImport source art with `engine asset-import --project . --path sources/asset.png`; use `result.asset_id` in components. `engine sprites --project . --request REQUEST.json` supports guarded pixel-based setup.\n\nAfter edits finish, run `engine verify --project . --output .engine/evidence/acceptance-01` (use a fresh output directory each time). This builds, tests, checks authored/live UI, compares native/Wasm simulation and save continuation, exports, and checks WebGL/WebGPU. Requires Python 3.9+, Node 22+, the SDK npm dependencies and Chromium.\n\nFor development, add `--mode iteration` to run dev build/tests/authored UI/native-Wasm parity/save checks without release export or a browser. Reports mark skipped coverage and `full_acceptance:false`. Full mode remains the default and requires both backends for full acceptance.\n\nOptional `verification.json` selects a project browser hook and UI viewports/explicit allowances. See the SDK's `docs/game-verification.md`, `docs/sprites.md`, and `docs/agent-quickstart.md`. The default browser check proves startup; write a project hook to exercise gameplay.\n".into()),
        ("engine.toml", toml::to_string_pretty(&manifest).unwrap()),
        ("Cargo.toml", workspace.into()),
        // Resolved from the SDK pins for these three workspace members. Native
        // feedback uses --locked even on the first request.
        ("Cargo.lock", include_str!("../../templates/game.Cargo.lock").into()),
        ("game/Cargo.toml", game),
        ("app_native/Cargo.toml", native),
        ("app_web/Cargo.toml", web),
        ("game/src/lib.rs", game_lib_rs),
        (
            "app_native/src/main.rs",
            include_str!("../../templates/native.rs").into(),
        ),
        (
            "app_native/src/feedback.rs",
            include_str!("../../templates/feedback.rs").into(),
        ),
        (
            "app_native/src/authoring.rs",
            include_str!("../../templates/authoring.rs").into(),
        ),
        (
            "app_web/src/lib.rs",
            include_str!("../../templates/web.rs").into(),
        ),
        (
            "rust-toolchain.toml",
            include_str!("../../../../rust-toolchain.toml").into(),
        ),
        (".gitignore", "/target/\n/.engine/\n/exports/\n".into()),
    ]);
    let (scene, scenario) = template_scene_and_scenario(template);
    files.insert(
        "scenes/main.scene.json",
        serde_json::to_string_pretty(&scene).unwrap(),
    );
    files.insert(
        "tests/advance.scenario.json",
        serde_json::to_string_pretty(&scenario).unwrap(),
    );
    for (relative, text) in files {
        let target = root.join(relative);
        fs::create_dir_all(target.parent().unwrap()).map_err(|e| CliError::io(&target, e))?;
        atomic_write_new(&target, text.as_bytes())?;
    }
    Ok(
        json!({"project":display_root,"template":template.name(),"manifest":manifest,"next":"engine feedback --project <path> --request <path>/tests/advance.scenario.json","verify":"engine verify --project <path> --output <path>/.engine/evidence/acceptance-01","trusted_code":"Building executes this project's Rust code and Cargo build scripts on this computer"}),
    )
}

fn template_game_source(template: ScaffoldTemplate) -> String {
    let base = include_str!("../../templates/game.rs");
    match template {
        ScaffoldTemplate::Game => base.to_owned(),
        ScaffoldTemplate::Action3d => base
            .replace(
                "    engine_physics2d::register_navigation2d_behaviors(&mut behaviors)?;\n",
                "",
            )
            .replace(
                "    engine_physics2d::register_physics2d_behaviors(&mut behaviors)?;\n",
                "",
            )
            .replace(
                "    builder.add_plugin(engine_physics2d::Physics2dPlugin)?;\n",
                "",
            )
            .replace(
                "    builder.add_plugin(engine_physics2d::PhysicsNavigation2dPlugin)?;\n",
                "",
            )
            .replace(
                "    builder.add_plugin(engine_physics2d::Physics2dBehaviorPlugin)?;\n",
                "",
            )
            .replace(
                "    builder.add_plugin(engine_features::FeaturesPlugin)?;\n",
                "    builder.add_plugin(engine_features::FeaturesPlugin)?;\n    builder.add_plugin(engine_features::ScriptPlugin)?;\n",
            ),
        ScaffoldTemplate::Horde2d | ScaffoldTemplate::Tactics2d => base.replace(
            "    builder.add_plugin(engine_features::FeaturesPlugin)?;\n",
            "    builder.add_plugin(engine_features::FeaturesPlugin)?;\n    builder.add_plugin(engine_features::ScriptPlugin)?;\n",
        ),
    }
}

fn template_scene_and_scenario(template: ScaffoldTemplate) -> (Value, Value) {
    let identity_transform = |tx: f64, ty: f64, tz: f64, sx: f64, sy: f64, sz: f64| {
        json!({
            "translation": [tx, ty, tz],
            "rotation": [0, 0, 0, 1],
            "scale": [sx, sy, sz]
        })
    };
    let input_map = json!({
        "bindings": [
            {"kind": "keyboard", "code": "ArrowRight", "action": "advance", "value": 1.0},
            {"kind": "keyboard", "code": "KeyD", "action": "advance", "value": 1.0},
            {"kind": "keyboard", "code": "KeyP", "action": "pause", "value": 1.0},
            {"kind": "keyboard", "code": "Escape", "action": "pause", "value": 1.0}
        ]
    });

    let (counter_entity, scene) = match template {
        ScaffoldTemplate::Game => {
            let entity = Uuid::new_v4().to_string();
            let scene = json!({
                "schema_version": 1,
                "id": Uuid::new_v4().to_string(),
                "label": "Independent game",
                "entities": {
                    entity.clone(): {
                        "label": "Custom counter",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": identity_transform(0.0, 0.0, 0.0, 1.0, 1.0, 1.0),
                            "engine.shape@1": {
                                "kind": "box",
                                "color": [0.2, 0.7, 0.8]
                            },
                            "my_game.counter@1": {
                                "value": 0.0,
                                "speed": 1.0
                            },
                            "engine.input_map@1": {
                                "bindings": [
                                    {"kind": "keyboard", "code": "ArrowRight", "action": "advance", "value": 1.0},
                                    {"kind": "keyboard", "code": "KeyP", "action": "pause", "value": 1.0},
                                    {"kind": "keyboard", "code": "Escape", "action": "pause", "value": 1.0}
                                ]
                            }
                        }
                    }
                }
            });
            (entity, scene)
        }
        ScaffoldTemplate::Action3d => {
            let director = Uuid::new_v4().to_string();
            let floor = Uuid::new_v4().to_string();
            let beacon = Uuid::new_v4().to_string();
            let accent_light = Uuid::new_v4().to_string();
            let scene = json!({
                "schema_version": 1,
                "id": Uuid::new_v4().to_string(),
                "label": "3D Action Starter",
                "entities": {
                    director: {
                        "label": "Action Director",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": identity_transform(0.0, 0.0, 0.0, 1.0, 1.0, 1.0),
                            "engine.input_map@1": input_map,
                            "engine.render_pipeline@1": {
                                "hdr": "auto",
                                "transparency": "sorted",
                                "views": [],
                                "environment": {
                                    "ambient": [0.22, 0.28, 0.40],
                                    "clear_color": [0.10, 0.16, 0.28],
                                    "exposure": 1.05,
                                    "light_color": [4.4, 4.0, 3.5],
                                    "light_direction": [-0.45, 0.82, 0.35],
                                    "shadows": true,
                                    "shadow": {
                                        "bounds": { "center": [0.0, 1.0, 0.0], "radius": 14.0 },
                                        "cascades": 2,
                                        "cascade_split": 0.35,
                                        "cascade_blend": 0.1,
                                        "map_size": 1024,
                                        "pcf_radius": 2.0,
                                        "snap": true
                                    },
                                    "sky": {
                                        "enabled": true,
                                        "zenith_color": [0.10, 0.24, 0.58],
                                        "horizon_color": [0.46, 0.64, 0.88],
                                        "ground_color": [0.14, 0.16, 0.22],
                                        "sun_disc_intensity": 4.2,
                                        "sun_disc_size": 1.5,
                                        "cloud_coverage": 0.35,
                                        "cloud_density": 0.8,
                                        "cloud_speed": 0.1
                                    }
                                },
                                "post": {
                                    "tone_mapping": "agx",
                                    "exposure": 1.0,
                                    "bloom": {
                                        "enabled": true,
                                        "threshold": 1.0,
                                        "knee": 0.35,
                                        "strength": 0.35,
                                        "radius": 3.0
                                    },
                                    "fxaa": true,
                                    "dither": true,
                                    "vignette": 0.15
                                }
                            }
                        }
                    },
                    floor: {
                        "label": "Arena Floor",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": identity_transform(0.0, -0.5, 0.0, 14.0, 1.0, 14.0),
                            "engine.shape@1": { "kind": "box", "color": [0.38, 0.42, 0.48] },
                            "engine.material@1": {
                                "color": [0.38, 0.42, 0.48],
                                "roughness": 0.8,
                                "metallic": 0.05
                            }
                        }
                    },
                    beacon.clone(): {
                        "label": "Signal Beacon",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": identity_transform(0.0, 1.0, 0.0, 1.0, 1.0, 1.0),
                            "engine.shape@1": { "kind": "box", "color": [0.2, 0.78, 0.95] },
                            "engine.material@1": {
                                "color": [0.2, 0.78, 0.95],
                                "roughness": 0.28,
                                "metallic": 0.15,
                                "clearcoat": 0.35,
                                "emissive": [0.2, 0.65, 1.0]
                            },
                            "engine.script@1": {
                                "enabled": true,
                                "fuel_limit": 512,
                                "source": "let phase = get_var(\"phase\", 0.0) + dt(); set_var(\"phase\", phase); set_pos(cos(phase) * 2.0, 1.0 + sin(phase * 2.0) * 0.25, sin(phase) * 2.0);"
                            },
                            "my_game.counter@1": { "value": 0.0, "speed": 1.0 }
                        }
                    },
                    accent_light: {
                        "label": "Beacon Accent Light",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": identity_transform(0.0, 3.0, 1.5, 1.0, 1.0, 1.0),
                            "engine.light@1": {
                                "kind": "point",
                                "color": [0.35, 0.82, 1.0],
                                "intensity": 6.0,
                                "range": 12.0,
                                "cast_shadows": false
                            }
                        }
                    }
                }
            });
            (beacon, scene)
        }
        ScaffoldTemplate::Horde2d => {
            let director = Uuid::new_v4().to_string();
            let spawner = Uuid::new_v4().to_string();
            let scene = json!({
                "schema_version": 1,
                "id": Uuid::new_v4().to_string(),
                "label": "2D Horde Starter",
                "entities": {
                    director: {
                        "label": "Arena Director",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": identity_transform(0.0, 0.0, 0.0, 1.0, 1.0, 1.0),
                            "engine.camera2d@1": {
                                "height": 18.0,
                                "minimum_width": 30.0,
                                "viewport_insets": [16, 16, 16, 16]
                            },
                            "engine.light2d_environment@1": {
                                "ambient": [0.16, 0.18, 0.26]
                            },
                            "engine.input_map@1": input_map
                        }
                    },
                    spawner.clone(): {
                        "label": "Wave Spawner",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": identity_transform(0.0, 0.0, 0.0, 1.0, 1.0, 1.0),
                            "engine.shape@1": { "kind": "box", "color": [0.25, 0.95, 1.0] },
                            "engine.light2d_receiver@1": {
                                "emissive_color": [0.25, 0.95, 1.0],
                                "emissive_intensity": 1.2,
                                "mask": 1,
                                "shininess": 32.0,
                                "specular_intensity": 0.7
                            },
                            "engine.script@1": {
                                "enabled": true,
                                "fuel_limit": 512,
                                "source": "let wave = get_var(\"wave\", 0.0) + dt(); set_var(\"wave\", wave); let n = get_global(\"spawns\", 0) + 1; set_global(\"spawns\", n); set_pos(cos(wave) * 3.0, sin(wave) * 2.0, 0.0);"
                            },
                            "my_game.counter@1": { "value": 0.0, "speed": 1.0 }
                        }
                    }
                }
            });
            (spawner, scene)
        }
        ScaffoldTemplate::Tactics2d => {
            let board = Uuid::new_v4().to_string();
            let hero = Uuid::new_v4().to_string();
            let sentry = Uuid::new_v4().to_string();
            // 8x6 tactical grid: 1 = walkable, 0 = cover pillar.
            let mut costs = vec![1u16; 48];
            costs[2 * 8 + 3] = 0;
            costs[2 * 8 + 4] = 0;
            costs[3 * 8 + 4] = 0;
            let scene = json!({
                "schema_version": 1,
                "id": Uuid::new_v4().to_string(),
                "label": "2D Tactics Starter",
                "entities": {
                    board.clone(): {
                        "label": "Tactical Board",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": identity_transform(0.0, 0.0, 0.0, 1.0, 1.0, 1.0),
                            "engine.camera2d@1": {
                                "height": 14.0,
                                "minimum_width": 22.0,
                                "viewport_insets": [16, 16, 16, 16]
                            },
                            "engine.grid_map@1": {
                                "width": 8,
                                "height": 6,
                                "costs": costs
                            },
                            "engine.input_map@1": input_map
                        }
                    },
                    hero.clone(): {
                        "label": "Vanguard Marker",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": identity_transform(-3.0, -1.0, 0.0, 0.8, 0.8, 0.8),
                            "engine.shape@1": { "kind": "box", "color": [0.2, 0.85, 0.95] },
                            "engine.grid_occupant@1": {
                                "map": board,
                                "cell": [1, 2],
                                "blocking": true
                            },
                            "engine.script@1": {
                                "enabled": true,
                                "fuel_limit": 256,
                                "source": "let turn = get_var(\"turn\", 0) + 1; set_var(\"turn\", turn);"
                            },
                            "my_game.counter@1": { "value": 0.0, "speed": 1.0 }
                        }
                    },
                    sentry: {
                        "label": "Sentry Marker",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": identity_transform(2.0, 1.0, 0.0, 0.8, 0.8, 0.8),
                            "engine.shape@1": { "kind": "box", "color": [0.95, 0.45, 0.25] },
                            "engine.grid_occupant@1": {
                                "map": board,
                                "cell": [6, 3],
                                "blocking": true
                            }
                        }
                    }
                }
            });
            (hero, scene)
        }
    };

    let scenario = json!({
        "path": "scenes/main.scene.json",
        "ticks": 60,
        "seed": 17,
        "actions": vec![
            json!({
                "actions": {
                    "advance": 1.0
                }
            }); 60
        ],
        "assertions": [
            {
                "path": format!("/scene/entities/{counter_entity}/components/my_game.counter@1/value"),
                "op": "gt",
                "value": 0.99
            },
            {
                "path": "/tick",
                "op": "eq",
                "value": 60
            }
        ]
    });
    (scene, scenario)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_four_game_templates_scaffold_cleanly_and_pass_five_pillar_health() {
        for (name, expect_p2d, expect_p3d) in [
            ("game", true, false),
            ("3d-action", false, true),
            ("2d-horde", true, false),
            ("2d-tactics", true, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join(format!("proj-{name}"));
            let template = ScaffoldTemplate::parse(name).unwrap();
            let res = scaffold_with_template(&root, template).unwrap();
            assert_eq!(res["template"], name);

            let (_, parsed_manifest) = super::manifest(&root).unwrap();
            assert_eq!(parsed_manifest.build.physics2d, expect_p2d, "{name}");
            assert_eq!(parsed_manifest.build.physics3d, expect_p3d, "{name}");

            let health = crate::health::build_project_health(&root, 10).unwrap();
            assert_eq!(health["passed"], true, "{name}: {health}");
            assert_eq!(health["status"], "ok", "{name}: {health}");
            assert_eq!(health["issue_count"], 0, "{name}: {health}");
            assert_eq!(health["advisory_count"], 0, "{name}: {health}");
            assert_eq!(
                health["performance"]["advisory_count"], 0,
                "{name}: {health}"
            );
            assert_eq!(health["scenes"]["error_count"], 0, "{name}: {health}");
            assert_eq!(health["budget"]["passed"], true, "{name}: {health}");
        }

        // Invalid template returns structured unknown_template error with suggestions.
        let err = ScaffoldTemplate::parse("3d-shooter").unwrap_err();
        assert_eq!(err.code, "unknown_template");
        assert!(
            err.details["valid_templates"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "3d-action")
        );
        assert!(
            err.details["suggestions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "3d-action")
        );
    }
}
