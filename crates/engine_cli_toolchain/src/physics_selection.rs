//! Resolve the project's physics choice without overriding game feature flags.
use super::{BuildSettings, Manifest, cargo::CargoPhase};
use crate::{CliError, store::read_bounded};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub const OPTIONAL_WASM_FEATURES: &[&str] = &[
    "compressed-audio",
    "gltf-3d",
    "shader-compiler",
    "text-shaping",
];

const MAX_SCAN_FILES: usize = 2048;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct WasmFeatureSelection {
    /// Optional `engine_web` capabilities detected from project scenes and assets.
    pub detected: Vec<String>,
    /// Optional `engine_web` capabilities explicitly listed in `app_web/Cargo.toml`.
    pub explicit: Vec<String>,
    /// Optional `engine_web` features passed on the Cargo command line (`engine_web/<feat>`).
    pub auto_enabled: Vec<String>,
    /// Effective enabled optional `engine_web` features (union of `explicit` and `auto_enabled`,
    /// or all optional features when `app_web` keeps `engine_web` default features enabled).
    pub enabled: Vec<String>,
    /// Optional `engine_web` features omitted from this Wasm build.
    pub pruned: Vec<String>,
    /// Whether `app_web/Cargo.toml` sets `default-features = false` on `engine_web`.
    pub app_web_prunable: bool,
    /// Human-readable evidence strings explaining why each feature was detected.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub reasons: BTreeMap<String, Vec<String>>,
}

impl WasmFeatureSelection {
    /// Cargo `--features` argument payload (`engine_web/a,engine_web/b`) for auto-enabled
    /// scene-driven capabilities, or `None` when none need to be added on the command line.
    pub fn cargo_feature_arg(&self) -> Option<String> {
        if self.auto_enabled.is_empty() {
            return None;
        }
        Some(
            self.auto_enabled
                .iter()
                .map(|feat| format!("engine_web/{feat}"))
                .collect::<Vec<_>>()
                .join(","),
        )
    }
}

/// Inspect authored scenes (`entry_scene`, `scenes/**/*.scene.json`, root `*.scene.json`),
/// `assets/`, and `app_web/Cargo.toml` to determine which optional `engine_web` features
/// (`compressed-audio`, `gltf-3d`, `shader-compiler`, `text-shaping`) are needed.
pub fn detect_wasm_features(
    root: &Path,
    manifest: &Manifest,
) -> Result<WasmFeatureSelection, CliError> {
    let mut reasons: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut record = |feature: &str, reason: String| {
        let set = reasons.entry(feature.to_owned()).or_default();
        if set.len() < 8 {
            set.insert(reason);
        }
    };

    // 1. Scan `assets/` for glTF meshes, compressed audio, custom shaders, and vector fonts.
    let assets_dir = root.join("assets");
    if assets_dir.is_dir() {
        let mut asset_files = Vec::new();
        collect_files_bounded(&assets_dir, &mut asset_files, MAX_SCAN_FILES);
        for path in asset_files {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let file_name_lower = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let ext_lower = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();

            if matches!(ext_lower.as_str(), "glb" | "gltf") {
                record("gltf-3d", format!("asset:{rel}"));
            } else if matches!(
                ext_lower.as_str(),
                "mp3" | "aac" | "m4a" | "ogg" | "oga" | "flac" | "opus"
            ) {
                record("compressed-audio", format!("asset:{rel}"));
            } else if file_name_lower.ends_with(".program.json")
                || file_name_lower.ends_with(".shader.json")
                || ext_lower == "wgsl"
            {
                record("shader-compiler", format!("asset:{rel}"));
            } else if matches!(ext_lower.as_str(), "ttf" | "otf" | "woff" | "woff2") {
                record("text-shaping", format!("asset:{rel}"));
            }
        }
    }

    // 2. Scan authored scenes (`entry_scene`, `scenes/**/*.scene.json`, root `*.scene.json`).
    let scene_paths = collect_scene_paths(root, manifest);
    for scene_path in scene_paths {
        let Ok(bytes) = read_bounded(&scene_path, super::MAX_SOURCE_BYTES) else {
            continue;
        };
        let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let rel = scene_path
            .strip_prefix(root)
            .unwrap_or(&scene_path)
            .to_string_lossy()
            .replace('\\', "/");
        inspect_scene_value(&doc, &rel, &mut record);
    }

    // 3. Inspect `app_web/Cargo.toml` so explicit features are always preserved and
    // non-prunable manifests (keeping default features on `engine_web`) are reported accurately.
    let (app_web_prunable, explicit_set) = inspect_app_web_manifest(root);

    let detected: Vec<String> = OPTIONAL_WASM_FEATURES
        .iter()
        .filter(|feat| reasons.contains_key(**feat))
        .map(|feat| (*feat).to_owned())
        .collect();
    let explicit: Vec<String> = OPTIONAL_WASM_FEATURES
        .iter()
        .filter(|feat| explicit_set.contains(**feat))
        .map(|feat| (*feat).to_owned())
        .collect();

    let mut auto_enabled = Vec::new();
    let mut enabled_set = BTreeSet::new();
    if !app_web_prunable {
        for feat in OPTIONAL_WASM_FEATURES {
            enabled_set.insert((*feat).to_owned());
        }
    } else {
        for feat in &explicit {
            enabled_set.insert(feat.clone());
        }
        for feat in &detected {
            if !enabled_set.contains(feat)
                && supports_feature(&manifest.engine_path, "engine_web", feat)?
            {
                auto_enabled.push(feat.clone());
                enabled_set.insert(feat.clone());
            }
        }
    }

    let enabled: Vec<String> = OPTIONAL_WASM_FEATURES
        .iter()
        .filter(|feat| enabled_set.contains(**feat))
        .map(|feat| (*feat).to_owned())
        .collect();
    let pruned: Vec<String> = OPTIONAL_WASM_FEATURES
        .iter()
        .filter(|feat| !enabled_set.contains(**feat))
        .map(|feat| (*feat).to_owned())
        .collect();
    let reasons_out = reasons
        .into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect();

    Ok(WasmFeatureSelection {
        detected,
        explicit,
        auto_enabled,
        enabled,
        pruned,
        app_web_prunable,
        reasons: reasons_out,
    })
}

fn collect_files_bounded(dir: &Path, out: &mut Vec<PathBuf>, limit: usize) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        if out.len() >= limit {
            break;
        }
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with('.') {
                    return None;
                }
                let kind = entry.file_type().ok()?;
                if kind.is_symlink() {
                    return None;
                }
                Some(entry.path())
            })
            .collect();
        children.sort();
        for child in children {
            if out.len() >= limit {
                break;
            }
            if child.is_dir() {
                stack.push(child);
            } else if child.is_file() {
                out.push(child);
            }
        }
    }
    out.sort();
}

fn collect_scene_paths(root: &Path, manifest: &Manifest) -> Vec<PathBuf> {
    let mut set = BTreeSet::new();
    if !manifest.entry_scene.is_empty() {
        let entry = root.join(&manifest.entry_scene);
        if entry.is_file() {
            set.insert(entry);
        }
    }
    let scenes_dir = root.join("scenes");
    if scenes_dir.is_dir() {
        let mut files = Vec::new();
        collect_files_bounded(&scenes_dir, &mut files, MAX_SCAN_FILES);
        for file in files {
            if file
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".scene.json") || n == "scene.json")
            {
                set.insert(file);
            }
        }
    }
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(".scene.json") || n == "scene.json")
            {
                set.insert(path);
            }
        }
    }
    set.into_iter().collect()
}

fn inspect_scene_value(doc: &Value, scene_rel: &str, record: &mut impl FnMut(&str, String)) {
    let Some(entities) = doc.get("entities").and_then(Value::as_object) else {
        return;
    };
    for entity in entities.values() {
        let Some(components) = entity.get("components").and_then(Value::as_object) else {
            continue;
        };
        for (comp_name, comp_val) in components {
            match comp_name.as_str() {
                "engine.mesh_asset@1"
                | "engine.mesh@1"
                | "engine.mesh_lod@1"
                | "engine.skin@1"
                | "engine.morph@1" => {
                    record("gltf-3d", format!("scene:{scene_rel}:{comp_name}"));
                }
                "engine.material_program@1" => {
                    record("shader-compiler", format!("scene:{scene_rel}:{comp_name}"));
                }
                "engine.material@1" if comp_val.get("program").is_some_and(|v| !v.is_null()) => {
                    record(
                        "shader-compiler",
                        format!("scene:{scene_rel}:material.program"),
                    );
                }
                "engine.render_pipeline@1" if has_material_program_field(comp_val) => {
                    record(
                        "shader-compiler",
                        format!("scene:{scene_rel}:render_pipeline.program"),
                    );
                }
                "engine.ui_font@1" | "engine.ui_locale@1" | "engine.ui_localized@1" => {
                    record("text-shaping", format!("scene:{scene_rel}:{comp_name}"));
                }
                "engine.ui_text@1" if ui_text_needs_shaping(comp_val) => {
                    record("text-shaping", format!("scene:{scene_rel}:ui_text"));
                }
                _ => {}
            }
            if has_mesh_asset_reference(comp_val) {
                record(
                    "gltf-3d",
                    format!("scene:{scene_rel}:{comp_name}.mesh_asset"),
                );
            }
        }
    }
}

fn has_mesh_asset_reference(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    if obj.get("mesh_asset").is_some_and(|v| !v.is_null()) {
        return true;
    }
    if let Some(mesh_str) = obj.get("mesh").and_then(Value::as_str) {
        let lower = mesh_str.to_ascii_lowercase();
        if lower.ends_with(".glb")
            || lower.ends_with(".gltf")
            || (mesh_str.len() == 64 && mesh_str.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return true;
        }
    }
    false
}

fn has_material_program_field(val: &Value) -> bool {
    match val {
        Value::Object(map) => {
            if map.get("material_program").is_some_and(|v| !v.is_null())
                || map.get("program").is_some_and(|v| v.is_string())
            {
                return true;
            }
            map.values().any(has_material_program_field)
        }
        Value::Array(items) => items.iter().any(has_material_program_field),
        _ => false,
    }
}

fn ui_text_needs_shaping(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    if obj
        .get("text")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_ascii())
    {
        return true;
    }
    if obj
        .get("font")
        .and_then(Value::as_str)
        .is_some_and(|f| !f.trim().is_empty() && !f.eq_ignore_ascii_case("builtin"))
    {
        return true;
    }
    if obj
        .get("direction")
        .and_then(Value::as_str)
        .is_some_and(|d| d.eq_ignore_ascii_case("rtl") || d.eq_ignore_ascii_case("auto"))
    {
        return true;
    }
    false
}

fn inspect_app_web_manifest(root: &Path) -> (bool, BTreeSet<String>) {
    let path = root.join("app_web/Cargo.toml");
    let Ok(bytes) = read_bounded(&path, super::MAX_SOURCE_BYTES) else {
        return (false, BTreeSet::new());
    };
    let Ok(source) = std::str::from_utf8(&bytes) else {
        return (false, BTreeSet::new());
    };
    let Ok(cargo) = toml::from_str::<toml::Value>(source) else {
        return (false, BTreeSet::new());
    };
    let Some(dep) = cargo.get("dependencies").and_then(|d| d.get("engine_web")) else {
        return (false, BTreeSet::new());
    };
    let default_features = dep
        .get("default-features")
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);
    let mut explicit = BTreeSet::new();
    if let Some(features) = dep.get("features").and_then(toml::Value::as_array) {
        for item in features {
            if let Some(name) = item.as_str() {
                explicit.insert(name.to_owned());
            }
        }
    }
    (!default_features, explicit)
}

pub fn supports_feature(sdk: &Path, package: &str, feature: &str) -> Result<bool, CliError> {
    // Frozen SDKs used by comparison tools predate some optional features. Their
    // default build remains valid; disabled builds still pass the graph check.
    let path = sdk.join("crates").join(package).join("Cargo.toml");
    if !path.is_file() {
        return Ok(false);
    }
    let bytes = read_bounded(&path, super::MAX_SOURCE_BYTES)?;
    let invalid =
        |message: String| CliError::new("invalid_manifest", message, json!({"path":path}));
    let source = std::str::from_utf8(&bytes).map_err(|e| invalid(e.to_string()))?;
    let cargo: toml::Value = toml::from_str(source).map_err(|e| invalid(e.to_string()))?;
    Ok(cargo.get("features").and_then(|v| v.get(feature)).is_some())
}

pub fn metadata_features(manifest: &Manifest, command: &mut Command) -> Result<(), CliError> {
    let mut features = Vec::new();
    if manifest.build.physics3d
        && supports_feature(&manifest.engine_path, "engine_cli", "physics3d")?
    {
        features.push("engine_cli/physics3d");
        features.push("engine_web/physics3d");
    }
    if manifest.build.physics2d
        && supports_feature(&manifest.engine_path, "engine_cli", "physics2d")?
    {
        features.push("engine_cli/physics2d");
        features.push("engine_web/physics2d");
    }
    if !features.is_empty() {
        command.args(["--features", &features.join(",")]);
    }
    Ok(())
}

pub fn build_features(
    manifest: &Manifest,
    phase: CargoPhase,
    command: &mut Command,
) -> Result<(), CliError> {
    let mut features = Vec::new();
    match phase {
        CargoPhase::NativeBuild | CargoPhase::RustTests => {
            if manifest.build.physics3d
                && supports_feature(&manifest.engine_path, "engine_cli", "physics3d")?
            {
                features.push("engine_cli/physics3d");
            }
            if manifest.build.physics2d
                && supports_feature(&manifest.engine_path, "engine_cli", "physics2d")?
            {
                features.push("engine_cli/physics2d");
            }
        }
        CargoPhase::WasmBuild => {
            if manifest.build.physics3d
                && supports_feature(&manifest.engine_path, "engine_web", "physics3d")?
            {
                features.push("engine_web/physics3d");
            }
            if manifest.build.physics2d
                && supports_feature(&manifest.engine_path, "engine_web", "physics2d")?
            {
                features.push("engine_web/physics2d");
            }
        }
        CargoPhase::DesktopBuild => {}
    }
    if !features.is_empty() {
        command.args(["--features", &features.join(",")]);
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum DisabledPhysics {
    Physics2d,
    Physics3d,
}

fn forbidden_physics_package(settings: BuildSettings, package: &str) -> Option<DisabledPhysics> {
    if !settings.physics2d && matches!(package, "engine_physics2d" | "rapier2d" | "parry2d") {
        return Some(DisabledPhysics::Physics2d);
    }
    if !settings.physics3d && matches!(package, "engine_physics" | "rapier3d" | "parry3d") {
        return Some(DisabledPhysics::Physics3d);
    }
    None
}

pub fn validate(settings: BuildSettings, graph: &Value) -> Result<(), CliError> {
    if settings.physics2d && settings.physics3d {
        return Ok(());
    }
    let packages: BTreeMap<_, _> = graph["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["id"].as_str()?, p)))
        .collect();
    let nodes: BTreeMap<_, _> = graph["resolve"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| Some((n["id"].as_str()?, n)))
        .collect();
    let mut pending: Vec<_> = packages
        .iter()
        .filter(|(_, p)| {
            matches!(
                p["name"].as_str(),
                Some("engine_project_native" | "engine_project_web")
            )
        })
        .map(|(id, _)| (*id, vec![*id]))
        .collect();
    let mut visited = BTreeSet::new();
    while let Some((id, chain)) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        if let Some(package) = packages.get(id)
            && let Some(name) = package["name"].as_str()
            && let Some(disabled) = forbidden_physics_package(settings, name)
        {
            let dependencies: Vec<_> = chain
                .iter()
                .filter_map(|id| packages.get(id))
                .map(|p| json!({"package": p["name"], "manifest": p["manifest_path"]}))
                .collect();
            return Err(dependency_conflict(disabled, dependencies));
        }
        if let Some(node) = nodes.get(id) {
            for dependency in node["deps"].as_array().into_iter().flatten() {
                let used = dependency["dep_kinds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|kind| kind["kind"] != "dev");
                if used && let Some(next) = dependency["pkg"].as_str() {
                    let mut chain = chain.clone();
                    chain.push(next);
                    pending.push((next, chain));
                }
            }
        }
    }
    Ok(())
}

/// Cargo metadata unifies dev features into ordinary dependency nodes. Confirm
/// potential conflicts against Cargo's production edges before refusing a build.
pub fn validate_project(root: &Path, manifest: &Manifest, graph: &Value) -> Result<(), CliError> {
    if validate(manifest.build, graph).is_ok() {
        return Ok(());
    }
    let mut command = Command::new("cargo");
    command
        .arg(super::prerequisites::rust_selector())
        .args([
            "tree",
            "--locked",
            "--edges",
            "normal,build",
            "--prefix",
            "depth",
            "--format",
            "|{p}",
            "--color",
            "never",
            "--target",
            "all",
        ])
        .env_remove(super::cache_seed::SOURCE_VARIABLE)
        .current_dir(root);
    manifest.build.apply(&mut command);
    for package in graph["packages"].as_array().into_iter().flatten() {
        if let Some(name @ ("engine_project_native" | "engine_project_web")) =
            package["name"].as_str()
        {
            command.args(["-p", name]);
        }
    }
    let output = command
        .output()
        .map_err(|error| super::prerequisites::start_error("cargo_tree", &command, error))?;
    if !output.status.success() {
        return Err(CliError::new(
            "build_failed",
            "Cargo could not check the selected physics dependencies",
            json!({"exit_code":output.status.code(),
                "stderr":super::output::capture_stream(output.stderr.as_slice(), 16 * 1024)}),
        ));
    }
    validate_production_tree(manifest.build, &String::from_utf8_lossy(&output.stdout))
}

fn validate_production_tree(settings: BuildSettings, tree: &str) -> Result<(), CliError> {
    let invalid = || {
        CliError::new(
            "dependency_graph_invalid",
            "Cargo returned an unreadable production dependency tree",
            json!({}),
        )
    };
    if tree.trim().is_empty() {
        return Err(invalid());
    }
    let mut chain = Vec::new();
    for line in tree.lines().filter(|line| !line.trim().is_empty()) {
        let (depth, package) = line.split_once('|').ok_or_else(invalid)?;
        let depth = depth.parse::<usize>().map_err(|_| invalid())?;
        let package = package.split_whitespace().next().ok_or_else(invalid)?;
        if depth > chain.len() {
            return Err(invalid());
        }
        chain.truncate(depth);
        chain.push(json!({"package":package}));
        if let Some(disabled) = forbidden_physics_package(settings, package) {
            return Err(dependency_conflict(disabled, chain));
        }
    }
    Ok(())
}

fn dependency_conflict(disabled: DisabledPhysics, chain: Vec<Value>) -> CliError {
    match disabled {
        DisabledPhysics::Physics2d => CliError::new(
            "physics2d_dependency_enabled",
            "build.physics2d is false, but an application dependency still enables 2D physics. Set default-features=false on runtime and host dependencies, and remove explicit 2D dependencies or feature selections from the game.",
            json!({"path":"engine.toml", "field":"build.physics2d", "actual":false, "dependency_chain":chain}),
        ),
        DisabledPhysics::Physics3d => CliError::new(
            "physics3d_dependency_enabled",
            "build.physics3d is false, but an application dependency still enables 3D physics. Set default-features=false on runtime and host dependencies, and remove explicit 3D dependencies or feature selections from the game.",
            json!({"path":"engine.toml", "field":"build.physics3d", "actual":false, "dependency_chain":chain}),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_dependency_trees_cannot_pass_the_check() {
        let off_both = BuildSettings {
            physics2d: false,
            physics3d: false,
            ..Default::default()
        };
        for tree in ["", "changed cargo format", "0|\n", "2|engine_runtime v1"] {
            assert_eq!(
                validate_production_tree(off_both, tree).unwrap_err().code,
                "dependency_graph_invalid"
            );
        }
        validate_production_tree(
            off_both,
            "0|engine_project_native v1\n1|engine_runtime v1\n",
        )
        .unwrap();
        assert_eq!(
            validate_production_tree(
                off_both,
                "0|engine_project_native v1\n1|engine_physics2d v1"
            )
            .unwrap_err()
            .code,
            "physics2d_dependency_enabled"
        );
        assert_eq!(
            validate_production_tree(off_both, "0|engine_project_native v1\n1|engine_physics v1")
                .unwrap_err()
                .code,
            "physics3d_dependency_enabled"
        );
        // When physics3d is enabled, engine_physics is allowed even if physics2d is false.
        let p3d_only = BuildSettings {
            physics2d: false,
            physics3d: true,
            ..Default::default()
        };
        validate_production_tree(p3d_only, "0|engine_project_native v1\n1|engine_physics v1")
            .unwrap();
    }

    #[test]
    fn selects_matching_host_features_and_retains_legacy_sdk_defaults() {
        let sdk = tempfile::tempdir().unwrap();
        for pkg in ["engine_cli", "engine_web"] {
            let directory = sdk.path().join("crates").join(pkg);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(
                directory.join("Cargo.toml"),
                "[features]\nphysics2d=[]\nphysics3d=[]\n",
            )
            .unwrap();
        }
        let mut manifest = Manifest {
            format_version: 1,
            runtime: Default::default(),
            name: "test".into(),
            entry_scene: "scene.json".into(),
            game_crate: "game".into(),
            engine_path: sdk.path().into(),
            engine_git: None,
            tests: vec![],
            build: Default::default(),
            limits: Default::default(),
        };
        for (phase, expected_both, expected_p3d, expected_p2d) in [
            (
                CargoPhase::NativeBuild,
                "engine_cli/physics3d,engine_cli/physics2d",
                "engine_cli/physics3d",
                "engine_cli/physics2d",
            ),
            (
                CargoPhase::RustTests,
                "engine_cli/physics3d,engine_cli/physics2d",
                "engine_cli/physics3d",
                "engine_cli/physics2d",
            ),
            (
                CargoPhase::WasmBuild,
                "engine_web/physics3d,engine_web/physics2d",
                "engine_web/physics3d",
                "engine_web/physics2d",
            ),
        ] {
            manifest.build.physics3d = true;
            manifest.build.physics2d = true;
            let mut command = Command::new("cargo");
            build_features(&manifest, phase, &mut command).unwrap();
            assert_eq!(
                command.get_args().collect::<Vec<_>>(),
                ["--features", expected_both]
            );

            manifest.build.physics2d = false;
            let mut command = Command::new("cargo");
            build_features(&manifest, phase, &mut command).unwrap();
            assert_eq!(
                command.get_args().collect::<Vec<_>>(),
                ["--features", expected_p3d]
            );

            manifest.build.physics3d = false;
            manifest.build.physics2d = true;
            let mut command = Command::new("cargo");
            build_features(&manifest, phase, &mut command).unwrap();
            assert_eq!(
                command.get_args().collect::<Vec<_>>(),
                ["--features", expected_p2d]
            );

            manifest.build.physics2d = false;
            let mut command = Command::new("cargo");
            build_features(&manifest, phase, &mut command).unwrap();
            metadata_features(&manifest, &mut command).unwrap();
            assert_eq!(command.get_args().count(), 0);
        }
        manifest.build.physics3d = true;
        manifest.build.physics2d = true;
        for pkg in ["engine_cli", "engine_web"] {
            std::fs::write(
                sdk.path().join("crates").join(pkg).join("Cargo.toml"),
                "[features]\ndefault=[]\n",
            )
            .unwrap();
        }
        let mut command = Command::new("cargo");
        build_features(&manifest, CargoPhase::NativeBuild, &mut command).unwrap();
        metadata_features(&manifest, &mut command).unwrap();
        assert_eq!(command.get_args().count(), 0);
    }

    #[test]
    fn production_resolution_excludes_dev_only_feature_unification() {
        // Real Cargo metadata merges the dev feature into the ordinary runtime
        // node. Cargo's production tree must make the final admission decision.
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        std::fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers=['native','web','runtime','physics']\nresolver='3'\n",
        )
        .unwrap();
        for (directory, name, extra) in [
            (
                "native",
                "engine_project_native",
                "[dependencies]\nengine_runtime={path='../runtime',default-features=false}\n[dev-dependencies]\nengine_runtime={path='../runtime'}\n",
            ),
            (
                "web",
                "engine_project_web",
                "[dependencies]\nengine_runtime={path='../runtime',default-features=false}\n",
            ),
            (
                "runtime",
                "engine_runtime",
                "[dependencies]\nengine_physics2d={path='../physics',optional=true}\n[features]\ndefault=['physics2d']\nphysics2d=['dep:engine_physics2d']\n",
            ),
            ("physics", "engine_physics2d", ""),
        ] {
            let package = root.join(directory);
            std::fs::create_dir_all(package.join("src")).unwrap();
            std::fs::write(package.join("src/lib.rs"), "").unwrap();
            std::fs::write(
                package.join("Cargo.toml"),
                format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2024'\n{extra}"),
            )
            .unwrap();
        }
        let metadata = |locked: bool| {
            let mut command = Command::new("cargo");
            command
                .arg(super::super::prerequisites::rust_selector())
                .args(["metadata", "--offline", "--format-version", "1"])
                .current_dir(root);
            if locked {
                command.arg("--locked");
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "fixture metadata failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice::<Value>(&output.stdout).unwrap()
        };
        let manifest = Manifest {
            format_version: 1,
            runtime: Default::default(),
            name: "physics-selection regression".into(),
            entry_scene: "scene.json".into(),
            game_crate: "game".into(),
            engine_path: root.into(),
            engine_git: None,
            tests: vec![],
            build: BuildSettings {
                physics2d: false,
                ..Default::default()
            },
            limits: Default::default(),
        };
        let graph = metadata(false);
        assert_eq!(
            validate(manifest.build, &graph).unwrap_err().code,
            "physics2d_dependency_enabled",
            "the fixture must reproduce metadata's dev feature union"
        );
        validate_project(root, &manifest, &graph).unwrap();

        // Move the same enabling dependency onto a production edge. The lock
        // still contains the identical packages, so locked metadata must work.
        std::fs::write(
            root.join("native/Cargo.toml"),
            "[package]\nname='engine_project_native'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nengine_runtime={path='../runtime'}\n",
        )
        .unwrap();
        let graph = metadata(true);
        let error = validate_project(root, &manifest, &graph).unwrap_err();
        assert_eq!(error.code, "physics2d_dependency_enabled");
        assert_eq!(error.details["field"], "build.physics2d");
        let chain: Vec<_> = error.details["dependency_chain"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["package"].as_str().unwrap())
            .collect();
        assert_eq!(
            chain,
            [
                "engine_project_native",
                "engine_runtime",
                "engine_physics2d"
            ]
        );
        assert!(!root.join("target").exists(), "the check must not compile");
    }

    #[test]
    fn reports_transitive_physics_but_ignores_dev_only_and_unselected_roots() {
        let mut graph = json!({
            "packages": [
                {"id":"app","name":"engine_project_native","manifest_path":"app_native/Cargo.toml"},
                {"id":"runtime","name":"engine_runtime","manifest_path":"sdk/runtime/Cargo.toml"},
                {"id":"physics2d","name":"engine_physics2d","manifest_path":"sdk/physics2d/Cargo.toml"},
                {"id":"physics3d","name":"engine_physics","manifest_path":"sdk/physics3d/Cargo.toml"}
            ],
            "resolve":{"nodes":[
                {"id":"app","deps":[{"pkg":"runtime","dep_kinds":[{"kind":null}]}]},
                {"id":"runtime","deps":[
                    {"pkg":"physics2d","dep_kinds":[{"kind":null}]},
                    {"pkg":"physics3d","dep_kinds":[{"kind":null}]}
                ]}
            ]}
        });
        let off_2d = BuildSettings {
            physics2d: false,
            physics3d: true,
            ..Default::default()
        };
        let off_3d = BuildSettings {
            physics2d: true,
            physics3d: false,
            ..Default::default()
        };
        validate(BuildSettings::default(), &graph).unwrap();
        let error = validate(off_2d, &graph).unwrap_err();
        assert_eq!(error.code, "physics2d_dependency_enabled");
        assert_eq!(
            error.details["dependency_chain"].as_array().unwrap().len(),
            3
        );
        let error = validate(off_3d, &graph).unwrap_err();
        assert_eq!(error.code, "physics3d_dependency_enabled");
        assert_eq!(error.details["field"], "build.physics3d");
        assert_eq!(
            error.details["dependency_chain"].as_array().unwrap().len(),
            3
        );
        graph["resolve"]["nodes"][1]["deps"][0]["dep_kinds"][0]["kind"] = json!("dev");
        validate(off_2d, &graph).unwrap();
        graph["resolve"]["nodes"][1]["deps"][1]["dep_kinds"][0]["kind"] = json!("dev");
        validate(off_3d, &graph).unwrap();
        graph["resolve"]["nodes"][1]["deps"][0]["dep_kinds"][0]["kind"] = Value::Null;
        graph["resolve"]["nodes"][1]["deps"][1]["dep_kinds"][0]["kind"] = Value::Null;
        graph["packages"][0]["name"] = json!("unselected_tool");
        validate(off_2d, &graph).unwrap();
        validate(off_3d, &graph).unwrap();
    }

    #[test]
    fn scene_driven_wasm_feature_pruning_detects_and_prunes_accurately() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let sdk = root.join("sdk");
        let web_crate = sdk.join("crates/engine_web");
        fs::create_dir_all(&web_crate).unwrap();
        fs::write(
            web_crate.join("Cargo.toml"),
            "[features]\nphysics2d=[]\nphysics3d=[]\ncompressed-audio=[]\ngltf-3d=[]\nshader-compiler=[]\ntext-shaping=[]\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("app_web")).unwrap();
        fs::write(
            root.join("app_web/Cargo.toml"),
            "[package]\nname='engine_project_web'\n[dependencies]\nengine_web={path='../sdk/crates/engine_web',default-features=false,features=['webgpu','webgl']}\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("scenes")).unwrap();
        fs::create_dir_all(root.join("assets")).unwrap();
        // Pure procedural ASCII scene + wav audio -> ALL 4 optional features pruned!
        fs::write(root.join("assets/jump.wav"), b"RIFF\x00\x00\x00\x00WAVE").unwrap();
        fs::write(
            root.join("scenes/main.scene.json"),
            serde_json::to_vec(&json!({
                "schema_version": 1,
                "id": "10000000-0000-4000-8000-000000000001",
                "label": "Minimal",
                "entities": {
                    "10000000-0000-4000-8000-000000000002": {
                        "label": "HUD",
                        "components": {
                            "engine.ui_text@1": { "text": "SCORE: 100" }
                        }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let manifest = Manifest {
            format_version: 1,
            runtime: Default::default(),
            name: "minimal".into(),
            entry_scene: "scenes/main.scene.json".into(),
            game_crate: "game".into(),
            engine_path: sdk.clone(),
            engine_git: None,
            tests: vec![],
            build: Default::default(),
            limits: Default::default(),
        };
        let sel = detect_wasm_features(root, &manifest).unwrap();
        assert!(sel.app_web_prunable);
        assert!(sel.detected.is_empty());
        assert!(sel.auto_enabled.is_empty());
        assert!(sel.enabled.is_empty());
        assert_eq!(
            sel.pruned,
            vec![
                "compressed-audio",
                "gltf-3d",
                "shader-compiler",
                "text-shaping"
            ]
        );
        assert_eq!(sel.cargo_feature_arg(), None);

        // Add `.glb`, `.ogg`, `.program.json`, and non-ASCII UI text -> all 4 auto-enabled!
        fs::write(root.join("assets/hero.glb"), b"glTF").unwrap();
        fs::write(root.join("assets/music.ogg"), b"OggS").unwrap();
        fs::create_dir_all(root.join("assets/shaders")).unwrap();
        fs::write(root.join("assets/shaders/glow.program.json"), b"{}").unwrap();
        fs::write(
            root.join("scenes/main.scene.json"),
            serde_json::to_vec(&json!({
                "schema_version": 1,
                "id": "10000000-0000-4000-8000-000000000001",
                "label": "Full",
                "entities": {
                    "10000000-0000-4000-8000-000000000002": {
                        "label": "HUD",
                        "components": {
                            "engine.ui_text@1": { "text": "スコア: 100" }
                        }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let full = detect_wasm_features(root, &manifest).unwrap();
        assert_eq!(
            full.detected,
            vec![
                "compressed-audio",
                "gltf-3d",
                "shader-compiler",
                "text-shaping"
            ]
        );
        assert_eq!(full.auto_enabled, full.detected);
        assert!(full.pruned.is_empty());
        assert_eq!(
            full.cargo_feature_arg().as_deref(),
            Some(
                "engine_web/compressed-audio,engine_web/gltf-3d,engine_web/shader-compiler,engine_web/text-shaping"
            )
        );

        // Explicit `gltf-3d` in app_web/Cargo.toml is preserved even if `.glb` is removed,
        // and not duplicated in `auto_enabled`.
        fs::remove_file(root.join("assets/hero.glb")).unwrap();
        fs::write(
            root.join("app_web/Cargo.toml"),
            "[package]\nname='engine_project_web'\n[dependencies]\nengine_web={path='../sdk/crates/engine_web',default-features=false,features=['webgpu','webgl','gltf-3d']}\n",
        )
        .unwrap();
        let mixed = detect_wasm_features(root, &manifest).unwrap();
        assert_eq!(mixed.explicit, vec!["gltf-3d"]);
        assert!(!mixed.auto_enabled.contains(&"gltf-3d".to_owned()));
        assert!(mixed.enabled.contains(&"gltf-3d".to_owned()));
    }

    #[test]
    fn real_repo_examples_prune_unused_optional_wasm_features() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for (example, expected_enabled, expected_pruned) in [
            (
                "sky-citadel",
                &[][..],
                &[
                    "compressed-audio",
                    "gltf-3d",
                    "shader-compiler",
                    "text-shaping",
                ][..],
            ),
            (
                "tactics-game",
                &[][..],
                &[
                    "compressed-audio",
                    "gltf-3d",
                    "shader-compiler",
                    "text-shaping",
                ][..],
            ),
            (
                "neon-swarm",
                &["shader-compiler"][..],
                &["compressed-audio", "gltf-3d", "text-shaping"][..],
            ),
            (
                "action-game",
                &["gltf-3d"][..],
                &["compressed-audio", "shader-compiler", "text-shaping"][..],
            ),
            (
                "workshop-game",
                &["gltf-3d"][..],
                &["compressed-audio", "shader-compiler", "text-shaping"][..],
            ),
        ] {
            let root = repo_root.join("examples").join(example);
            let (canonical_root, manifest) = super::super::manifest(&root).unwrap();
            let sel = detect_wasm_features(&canonical_root, &manifest).unwrap();
            assert!(
                sel.app_web_prunable,
                "{example}: expected app_web default-features=false"
            );
            assert_eq!(sel.enabled, expected_enabled, "{example}: enabled mismatch");
            assert_eq!(sel.pruned, expected_pruned, "{example}: pruned mismatch");
        }
    }
}
