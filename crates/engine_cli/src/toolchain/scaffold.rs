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
                jobs: None,
                physics2d: false,
                physics3d: true,
            },
            Self::Game | Self::Horde2d | Self::Tactics2d => BuildSettings {
                jobs: None,
                physics2d: true,
                physics3d: false,
            },
        }
    }
}

/// SDK dependency resolution options for `kiln new`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScaffoldOptions {
    /// Explicit local SDK path (relative or absolute).
    pub sdk_path: Option<PathBuf>,
    /// Portable Git repository URL for Kiln crates instead of a local SDK path.
    pub sdk_git: Option<String>,
    /// Omit `app_web/` and Wasm dependencies to scaffold a pure-native desktop Rust project.
    pub native_only: bool,
}

fn portable_slash_path(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    if s.is_empty() { ".".into() } else { s }
}

/// Compute a portable relative path from `from` to `to` when they share a meaningful
/// non-root prefix (or `to` is an ancestor of `from`). Returns `None` across unrelated
/// roots (e.g., `/tmp` vs `/Users/...` or different Windows drives).
pub(super) fn portable_relative_path(from: &Path, to: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let from_parts: Vec<Component<'_>> = from.components().collect();
    let to_parts: Vec<Component<'_>> = to.components().collect();
    let mut common = 0usize;
    while common < from_parts.len()
        && common < to_parts.len()
        && from_parts[common] == to_parts[common]
    {
        common += 1;
    }
    let to_is_ancestor = common == to_parts.len();
    // Require at least one shared directory below the root (e.g. `/Users` or `C:\Users`)
    // unless `to` is directly an ancestor of `from`.
    let min_common = if matches!(from_parts.first(), Some(Component::Prefix(_))) {
        3
    } else {
        2
    };
    if !to_is_ancestor && common < min_common {
        return None;
    }
    let mut rel = PathBuf::new();
    for part in &from_parts[common..] {
        if matches!(part, Component::Normal(_)) {
            rel.push("..");
        }
    }
    for part in &to_parts[common..] {
        rel.push(part.as_os_str());
    }
    if rel.as_os_str().is_empty() {
        rel.push(".");
    }
    Some(rel)
}

fn validate_sdk_checkout(path: &Path) -> Result<PathBuf, CliError> {
    let canonical = fs::canonicalize(path).map_err(|e| CliError::io(path, e))?;
    if !canonical.join("crates/engine_core/Cargo.toml").is_file() {
        return Err(CliError::new(
            "invalid_sdk_path",
            format!(
                "SDK path '{}' does not contain crates/engine_core/Cargo.toml",
                path.display()
            ),
            json!({ "sdk_path": path }),
        ));
    }
    Ok(canonical)
}

pub fn scaffold(path: &Path) -> Result<Value, CliError> {
    scaffold_with_options(path, ScaffoldTemplate::Game, ScaffoldOptions::default())
}

pub fn scaffold_with_template(path: &Path, template: ScaffoldTemplate) -> Result<Value, CliError> {
    scaffold_with_options(path, template, ScaffoldOptions::default())
}

pub fn scaffold_with_options(
    path: &Path,
    template: ScaffoldTemplate,
    options: ScaffoldOptions,
) -> Result<Value, CliError> {
    if path.exists() {
        return Err(CliError::new(
            "path_exists",
            "Choose a new project directory",
            json!({"path":path}),
        ));
    }
    enum SdkRef {
        Local {
            manifest_path: PathBuf,
            crate_base: PathBuf,
        },
        Git {
            url: String,
        },
    }

    let sdk_git = match options.sdk_git {
        Some(raw) => {
            let trimmed = raw.trim().to_owned();
            if trimmed.is_empty() {
                return Err(CliError::new(
                    "invalid_sdk_git",
                    "--sdk-git must be a non-empty Git repository URL",
                    json!({ "sdk_git": raw }),
                ));
            }
            Some(trimmed)
        }
        None => None,
    };

    // Validate an explicit `--sdk-path` before creating the destination directory.
    let explicit_sdk = match options.sdk_path {
        Some(raw) => {
            let resolved = if raw.is_absolute() {
                validate_sdk_checkout(&raw)?
            } else {
                let cwd = std::env::current_dir().map_err(|e| CliError::io(&raw, e))?;
                validate_sdk_checkout(&cwd.join(&raw))?
            };
            Some((raw, resolved))
        }
        None => None,
    };

    let default_sdk = if sdk_git.is_none() && explicit_sdk.is_none() {
        let exe = std::env::current_exe().ok();
        let cwd = std::env::current_dir().ok();
        Some(resolve_sdk_root_from(
            Path::new(env!("CARGO_MANIFEST_DIR")),
            exe.as_deref(),
            cwd.as_deref(),
        )?)
    } else {
        None
    };

    fs::create_dir_all(path).map_err(|e| CliError::io(path, e))?;
    let root = fs::canonicalize(path).map_err(|e| CliError::io(path, e))?;
    let display_root = display_path(&root);

    let sdk_has_lock = match (&explicit_sdk, &default_sdk) {
        (Some((_, resolved)), _) => resolved.join("Cargo.lock").is_file(),
        (_, Some(resolved)) => resolved.join("Cargo.lock").is_file(),
        _ => false,
    };

    let sdk_ref = if let Some(url) = sdk_git {
        SdkRef::Git { url }
    } else if let Some((_raw, resolved)) = explicit_sdk {
        let manifest_path =
            portable_relative_path(&root, &resolved).unwrap_or_else(|| display_path(&resolved));
        let crate_base = if manifest_path.is_absolute() {
            manifest_path.clone()
        } else {
            Path::new("..").join(&manifest_path)
        };
        SdkRef::Local {
            manifest_path,
            crate_base,
        }
    } else {
        let resolved = default_sdk.expect("default sdk resolved");
        let manifest_path =
            portable_relative_path(&root, &resolved).unwrap_or_else(|| display_path(&resolved));
        let crate_base = if manifest_path.is_absolute() {
            manifest_path.clone()
        } else {
            Path::new("..").join(&manifest_path)
        };
        SdkRef::Local {
            manifest_path,
            crate_base,
        }
    };

    let (engine_path, engine_git, write_local_lock) = match &sdk_ref {
        SdkRef::Local { manifest_path, .. } => (
            PathBuf::from(portable_slash_path(manifest_path)),
            None,
            true,
        ),
        SdkRef::Git { url } => (PathBuf::new(), Some(url.clone()), false),
    };

    let manifest = Manifest {
        format_version: 1,
        runtime: Default::default(),
        name: display_root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into(),
        entry_scene: "scenes/main.scene.json".into(),
        game_crate: "game".into(),
        engine_path,
        engine_git,
        tests: vec!["tests/advance.scenario.json".into()],
        build: template.build_settings(),
    };
    let toml_quoted = |value: String| -> String {
        toml::to_string(&BTreeMap::from([("v", value)]))
            .unwrap()
            .trim()
            .strip_prefix("v = ")
            .unwrap()
            .to_owned()
    };
    let sdk_dep = |name: &str, extra: &str| -> String {
        let inner = match &sdk_ref {
            SdkRef::Local { crate_base, .. } => {
                let p = portable_slash_path(&crate_base.join("crates").join(name));
                format!("path = {}", toml_quoted(p))
            }
            SdkRef::Git { url } => format!("git = {}", toml_quoted(url.clone())),
        };
        if extra.is_empty() {
            format!("{name} = {{ {inner} }}")
        } else {
            format!("{name} = {{ {inner}, {extra} }}")
        }
    };
    let workspace_raw = include_str!("../../templates/workspace.toml");
    let workspace = if options.native_only {
        workspace_raw.replace(
            "members = [\"game\", \"app_native\", \"app_web\"]",
            "members = [\"game\", \"app_native\"]",
        )
    } else {
        workspace_raw.to_owned()
    };
    let package = |name: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n")
    };
    let mut game = format!(
        "{}[dependencies]\n{}\nserde = {{ version = \"1\", features = [\"derive\"] }}\nserde_json = {{ version = \"1\", features = [\"float_roundtrip\"] }}\nbevy_ecs = {{ version = \"=0.19.1\", default-features = false, features = [\"std\"] }}\n",
        package("game"),
        sdk_dep("engine_core", "")
    );
    game.push_str(&format!("{}\n", sdk_dep("engine_features", "")));
    if manifest.build.physics3d {
        game.push_str(&format!("{}\n", sdk_dep("engine_physics", "")));
    }
    if manifest.build.physics2d {
        game.push_str(&format!("{}\n", sdk_dep("engine_physics2d", "")));
    }
    game.push_str(&format!(
        "{}\nglam = {{ version = \"=0.30.10\", features = [\"scalar-math\", \"libm\"] }}\nlibm = \"=0.2.16\"\n",
        sdk_dep("engine_model", "")
    ));
    let native = format!(
        r#"{}[features]
default = ["full-cli"]
full-cli = ["engine_cli/full-cli"]
engine-feedback-worker = []

[[bin]]
name = "engine_project"
path = "src/main.rs"
required-features = ["full-cli"]

[[example]]
name = "engine_project"
path = "src/feedback.rs"
required-features = ["engine-feedback-worker"]

[[example]]
name = "engine_authoring"
path = "src/authoring.rs"
required-features = ["full-cli", "engine-feedback-worker"]

[dependencies]
game = {{ path = "../game" }}
{}
{}
"#,
        package("engine_project_native"),
        sdk_dep("engine_runtime", "default-features = false"),
        sdk_dep("engine_cli", "default-features = false")
    );
    let web = format!(
        "{}[lib]\ncrate-type = [\"cdylib\"]\n[dependencies]\ngame = {{ path = \"../game\" }}\n{}\n{}\nwasm-bindgen = \"={BINDGEN_VERSION}\"\n",
        package("engine_project_web"),
        sdk_dep("engine_runtime", "default-features = false"),
        sdk_dep(
            "engine_web",
            "default-features = false, features = [\"webgpu\", \"webgl\"]"
        )
    );
    let game_lib_rs = template_game_source(template);
    let mut files = BTreeMap::from([
        ("README.md", "# Game project\n\nRun `kiln feedback --project . --request tests/advance.scenario.json` for the first gameplay assertion, or play natively with live scene hot-reload via `kiln play --project . --hot-reload`. Build the native/Wasm pair with `kiln build --project . --profile dev` when you need Kiln Studio (`kiln dev --project .`) or cross-runtime verification.\n\nEdit a single scene field safely with `kiln set --project . --entity <UUID-or-label> --component <kind> --pointer </field> --value <json>`, and run the instant 5-pillar zero-compile health gate with `kiln health --project . --compact`.\n\nImport source art with `kiln asset-import --project . --path sources/asset.png`; use `result.asset_id` in components. `kiln sprites --project . --request REQUEST.json` supports guarded pixel-based setup.\n\nAfter edits finish, run `kiln verify --project . --output .engine/evidence/acceptance-01` (use a fresh output directory each time). This builds, tests, checks authored/live UI, compares native/Wasm simulation and save continuation, exports, and checks WebGL/WebGPU. Requires Python 3.9+, Node 22+, the SDK npm dependencies and Chromium.\n\nFor development, add `--mode iteration` to run dev build/tests/authored UI/native-Wasm parity/save checks without release export or a browser. Reports mark skipped coverage and `full_acceptance:false`. Full mode remains the default and requires both backends for full acceptance.\n\nOptional `verification.json` selects a project browser hook and UI viewports/explicit allowances. See the SDK's `docs/guides/game-verification.md`, `docs/reference/sprites.md`, and `docs/guides/agent-quickstart.md`. The default browser check proves startup; write a project hook to exercise gameplay.\n".into()),
        ("engine.toml", toml::to_string_pretty(&manifest).unwrap()),
        ("Cargo.toml", workspace),
        ("game/Cargo.toml", game),
        ("app_native/Cargo.toml", native),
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
            "rust-toolchain.toml",
            include_str!("../../../../rust-toolchain.toml").into(),
        ),
        (".gitignore", "/target/\n/.engine/\n/exports/\n".into()),
    ]);
    if !options.native_only {
        files.insert("app_web/Cargo.toml", web);
        files.insert(
            "app_web/src/lib.rs",
            include_str!("../../templates/web.rs").into(),
        );
    }
    if write_local_lock && !options.native_only {
        // Resolved from the SDK pins for these three workspace members. Native
        // feedback uses --locked even on the first request.
        files.insert(
            "Cargo.lock",
            include_str!("../../templates/game.Cargo.lock").into(),
        );
    }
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
    if options.native_only && write_local_lock && sdk_has_lock {
        // Seed from the SDK-pinned template lockfile first so transitive versions
        // (e.g. `wasm-bindgen = 0.2.129`) match the SDK exactly when `desktop.rs`
        // adds `engine_desktop`/`engine_render`, then let `cargo metadata --offline`
        // prune the omitted `app_web` member so `--locked` succeeds immediately.
        let lock_path = root.join("Cargo.lock");
        atomic_write_new(
            &lock_path,
            include_str!("../../templates/game.Cargo.lock").as_bytes(),
        )?;
        let status = std::process::Command::new("cargo")
            .args([
                prerequisites::rust_selector(),
                "metadata",
                "--offline",
                "--format-version",
                "1",
                "--config",
                r#"build.build-dir=".engine""#,
            ])
            .env_remove("CARGO_BUILD_BUILD_DIR")
            .current_dir(&root)
            .output();
        let _ = fs::remove_dir_all(root.join(".engine"));
        if let Ok(output) = status
            && !output.status.success()
        {
            let _ = fs::remove_file(&lock_path);
        }
    }
    Ok(
        json!({"project":display_root,"template":template.name(),"native_only":options.native_only,"manifest":manifest,"next":"kiln feedback --project <path> --request <path>/tests/advance.scenario.json","verify":"kiln verify --project <path> --output <path>/.engine/evidence/acceptance-01","trusted_code":"Building executes this project's Rust code and Cargo build scripts on this computer"}),
    )
}

fn template_game_source(template: ScaffoldTemplate) -> String {
    let settings = template.build_settings();
    let mut source = include_str!("../../templates/game.rs").to_owned();
    if !settings.physics3d {
        for line in [
            "    engine_physics::register_navigation_behaviors(&mut behaviors)?;\n",
            "    engine_physics::register_physics_behaviors(&mut behaviors)?;\n",
            "    builder.add_plugin(engine_physics::PhysicsPlugin)?;\n",
            "    builder.add_plugin(engine_physics::PhysicsNavigationPlugin)?;\n",
            "    builder.add_plugin(engine_physics::PhysicsBehaviorPlugin)?;\n",
        ] {
            source = source.replace(line, "");
        }
    }
    if !settings.physics2d {
        for line in [
            "    engine_physics2d::register_navigation2d_behaviors(&mut behaviors)?;\n",
            "    engine_physics2d::register_physics2d_behaviors(&mut behaviors)?;\n",
            "    builder.add_plugin(engine_physics2d::Physics2dPlugin)?;\n",
            "    builder.add_plugin(engine_physics2d::PhysicsNavigation2dPlugin)?;\n",
            "    builder.add_plugin(engine_physics2d::Physics2dBehaviorPlugin)?;\n",
        ] {
            source = source.replace(line, "");
        }
    }
    match template {
        ScaffoldTemplate::Game => source,
        ScaffoldTemplate::Action3d | ScaffoldTemplate::Horde2d | ScaffoldTemplate::Tactics2d => {
            source.replace(
                "    builder.add_plugin(engine_features::FeaturesPlugin)?;\n",
                "    builder.add_plugin(engine_features::FeaturesPlugin)?;\n    builder.add_plugin(engine_features::ScriptPlugin)?;\n",
            )
        }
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

            let game_toml = fs::read_to_string(root.join("game/Cargo.toml")).unwrap();
            assert_eq!(
                game_toml.contains("engine_physics "),
                expect_p3d,
                "{name} game/Cargo.toml:\n{game_toml}"
            );
            let game_lib = fs::read_to_string(root.join("game/src/lib.rs")).unwrap();
            assert_eq!(
                game_lib.contains("engine_physics::"),
                expect_p3d,
                "{name} game/src/lib.rs"
            );
            assert_eq!(
                game_lib.contains("engine_physics2d::"),
                expect_p2d,
                "{name} game/src/lib.rs"
            );
            let app_native_toml = fs::read_to_string(root.join("app_native/Cargo.toml")).unwrap();
            assert!(
                app_native_toml.contains("default = [\"full-cli\"]"),
                "{name}"
            );
            assert!(
                app_native_toml.contains("full-cli = [\"engine_cli/full-cli\"]"),
                "{name}"
            );
            assert!(
                app_native_toml
                    .contains("required-features = [\"full-cli\", \"engine-feedback-worker\"]"),
                "{name}"
            );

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

    #[test]
    fn scaffold_uses_portable_relative_paths_sdk_git_and_kiln_readme() {
        // 1. Portable relative path helper produces clean relative paths for sibling/nested dirs.
        assert_eq!(
            portable_relative_path(
                Path::new("/Users/dev/work/my-game"),
                Path::new("/Users/dev/work/kiln")
            ),
            Some(PathBuf::from("../kiln"))
        );
        assert_eq!(
            portable_relative_path(
                Path::new("/Users/dev/work/kiln/examples/demo"),
                Path::new("/Users/dev/work/kiln")
            ),
            Some(PathBuf::from("../.."))
        );
        assert_eq!(
            portable_relative_path(
                Path::new("/tmp/isolated"),
                Path::new("/Users/dev/work/kiln")
            ),
            None
        );

        // 2. Adjacent custom SDK checkout produces relative engine_path & Cargo paths (no absolute leak).
        let base = tempfile::tempdir().unwrap();
        let fake_sdk = base.path().join("kiln-sdk");
        fs::create_dir_all(fake_sdk.join("crates/engine_core")).unwrap();
        fs::write(
            fake_sdk.join("crates/engine_core/Cargo.toml"),
            "[package]\nname = \"engine_core\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let rel_project = base.path().join("my-game");
        scaffold_with_options(
            &rel_project,
            ScaffoldTemplate::Action3d,
            ScaffoldOptions {
                sdk_path: Some(fake_sdk.clone()),
                sdk_git: None,
                native_only: false,
            },
        )
        .unwrap();
        let engine_toml = fs::read_to_string(rel_project.join("engine.toml")).unwrap();
        assert!(
            engine_toml.contains("engine_path = \"../kiln-sdk\""),
            "expected portable relative engine_path in:\n{engine_toml}"
        );
        let game_toml = fs::read_to_string(rel_project.join("game/Cargo.toml")).unwrap();
        assert!(
            game_toml.contains("path = \"../../kiln-sdk/crates/engine_core\""),
            "expected relative crate path in:\n{game_toml}"
        );
        let readme = fs::read_to_string(rel_project.join("README.md")).unwrap();
        assert!(readme.contains("kiln feedback"));
        assert!(readme.contains("kiln set"));
        assert!(!readme.contains("`engine "));

        // 3. --sdk-git emits portable git dependencies, engine_git in engine.toml, and passes manifest + health.
        let git_project = base.path().join("git-game");
        let git_url = "https://github.com/alexmeckes/kiln.git";
        scaffold_with_options(
            &git_project,
            ScaffoldTemplate::Game,
            ScaffoldOptions {
                sdk_path: None,
                sdk_git: Some(git_url.into()),
                native_only: false,
            },
        )
        .unwrap();
        let git_manifest_text = fs::read_to_string(git_project.join("engine.toml")).unwrap();
        assert!(git_manifest_text.contains(&format!("engine_git = \"{git_url}\"")));
        assert!(!git_manifest_text.contains("engine_path"));
        assert!(!git_project.join("Cargo.lock").exists());
        let git_game_toml = fs::read_to_string(git_project.join("game/Cargo.toml")).unwrap();
        assert!(git_game_toml.contains(&format!("git = \"{git_url}\"")));
        assert!(!git_game_toml.contains("crates/engine_core"));
        let (_, parsed_git_manifest) = super::manifest(&git_project).unwrap();
        assert_eq!(parsed_git_manifest.engine_git.as_deref(), Some(git_url));
        assert!(parsed_git_manifest.engine_path.is_dir());
        let health = crate::health::build_project_health(&git_project, 10).unwrap();
        assert_eq!(health["passed"], true, "{health}");
    }

    #[test]
    fn scaffold_native_only_omits_app_web_and_resolves_locked_without_wasm() {
        let base = tempfile::tempdir().unwrap();
        let project = base.path().join("pure-native-game");
        let receipt = scaffold_with_options(
            &project,
            ScaffoldTemplate::Action3d,
            ScaffoldOptions {
                sdk_path: None,
                sdk_git: None,
                native_only: true,
            },
        )
        .unwrap();
        assert_eq!(receipt["native_only"], true);
        assert!(!project.join("app_web").exists());
        let workspace_toml = fs::read_to_string(project.join("Cargo.toml")).unwrap();
        assert!(workspace_toml.contains(r#"members = ["game", "app_native"]"#));
        assert!(!workspace_toml.contains("app_web"));
        assert!(project.join("Cargo.lock").is_file());
        let lock = fs::read_to_string(project.join("Cargo.lock")).unwrap();
        assert!(!lock.contains("name = \"engine_project_web\""));
        assert!(!lock.contains("name = \"engine_web\""));
        assert!(lock.contains("name = \"engine_project_native\""));
        // Pure-native project resolves cleanly with `cargo metadata --locked --offline`.
        let status = std::process::Command::new("cargo")
            .args([
                prerequisites::rust_selector(),
                "metadata",
                "--locked",
                "--offline",
                "--format-version",
                "1",
            ])
            .current_dir(&project)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&status.stderr)
        );
        // Native desktop player wrapper generation succeeds without `app_web/`.
        let (_, manifest) = super::manifest(&project).unwrap();
        let wrapper = super::desktop::native_wrapper_manifest(&project, &manifest.engine_path)
            .expect("native wrapper manifest for pure-native project");
        assert!(wrapper.contains("engine_desktop"));
        assert!(!wrapper.contains("engine_web"));

        // CLI flag `--native-only` parses cleanly on `kiln new`.
        use clap::Parser;
        let parsed = crate::Cli::try_parse_from([
            "kiln",
            "new",
            "my-desktop-game",
            "--template",
            "3d-action",
            "--native-only",
        ])
        .unwrap();
        let crate::Command::New { native_only, .. } = parsed.command else {
            panic!("expected New command");
        };
        assert!(native_only);
    }
}
