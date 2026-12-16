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

pub fn scaffold(path: &Path) -> Result<Value, CliError> {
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
        build: Default::default(),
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
    let game = format!(
        "{}[dependencies]\nengine_core = {{ path = {} }}\nserde = {{ version = \"1\", features = [\"derive\"] }}\nserde_json = {{ version = \"1\", features = [\"float_roundtrip\"] }}\nbevy_ecs = {{ version = \"=0.19.1\", default-features = false, features = [\"std\"] }}\n",
        package("game"),
        sdk_crate("engine_core")
    );
    let game = format!(
        "{game}engine_features = {{ path = {} }}\nengine_physics = {{ path = {} }}\nengine_physics2d = {{ path = {} }}\n",
        sdk_crate("engine_features"),
        sdk_crate("engine_physics"),
        sdk_crate("engine_physics2d")
    );
    let game = format!(
        "{game}engine_model = {{ path = {} }}\nglam = {{ version = \"=0.30.10\", features = [\"scalar-math\", \"libm\"] }}\nlibm = \"=0.2.16\"\n",
        sdk_crate("engine_model")
    );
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
        (
            "game/src/lib.rs",
            include_str!("../../templates/game.rs").into(),
        ),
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
                    "engine.transform3d@1": {
                        "translation": [
                            0,
                            0,
                            0
                        ],
                        "rotation": [
                            0,
                            0,
                            0,
                            1
                        ],
                        "scale": [
                            1,
                            1,
                            1
                        ]
                    },
                    "engine.shape@1": {
                        "kind": "box",
                        "color": [
                            0.2,
                            0.7,
                            0.8
                        ]
                    },
                    "my_game.counter@1": {
                        "value": 0.0,
                        "speed": 1.0
                    },
                    "engine.input_map@1": {
                        "bindings": [
                            {
                                "kind": "keyboard",
                                "code": "ArrowRight",
                                "action": "advance",
                                "value": 1.0
                            },
                            {"kind":"keyboard", "code":"KeyP", "action":"pause", "value":1.0},
                            {"kind":"keyboard", "code":"Escape", "action":"pause", "value":1.0}
                        ]
                    }
                }
            }
        }
    });
    files.insert(
        "scenes/main.scene.json",
        serde_json::to_string_pretty(&scene).unwrap(),
    );
    let scenario = json!({
        "path": "scenes/main.scene.json",
        "ticks": 60,
        "seed": 17,
        "actions": vec![
            json!({
                "actions": {
                    "advance": 1.0
                }
            });60
        ],
        "assertions": [
            {
                "path": format!("/scene/entities/{entity}/components/my_game.counter@1/value"),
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
        json!({"project":display_root,"manifest":manifest,"next":"engine feedback --project <path> --request <path>/tests/advance.scenario.json","verify":"engine verify --project <path> --output <path>/.engine/evidence/acceptance-01","trusted_code":"Building executes this project's Rust code and Cargo build scripts on this computer"}),
    )
}
