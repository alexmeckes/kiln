//! Resolve the project's physics choice without overriding game feature flags.
use super::{BuildSettings, Manifest, cargo::CargoPhase};
use crate::{CliError, store::read_bounded};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    process::Command,
};

pub(super) fn supports_physics2d(sdk: &Path, package: &str) -> Result<bool, CliError> {
    // Frozen SDKs used by comparison tools predate this feature. Their default
    // build remains valid; disabled builds still have to pass the graph check.
    let path = sdk.join("crates").join(package).join("Cargo.toml");
    if !path.is_file() {
        return Ok(false);
    }
    let bytes = read_bounded(&path, super::MAX_SOURCE_BYTES)?;
    let invalid =
        |message: String| CliError::new("invalid_manifest", message, json!({"path":path}));
    let source = std::str::from_utf8(&bytes).map_err(|e| invalid(e.to_string()))?;
    let cargo: toml::Value = toml::from_str(source).map_err(|e| invalid(e.to_string()))?;
    Ok(cargo
        .get("features")
        .and_then(|v| v.get("physics2d"))
        .is_some())
}

pub(super) fn metadata_features(
    manifest: &Manifest,
    command: &mut Command,
) -> Result<(), CliError> {
    if manifest.build.physics2d && supports_physics2d(&manifest.engine_path, "engine_cli")? {
        command.args(["--features", "engine_cli/physics2d,engine_web/physics2d"]);
    }
    Ok(())
}

pub(super) fn build_features(
    manifest: &Manifest,
    phase: CargoPhase,
    command: &mut Command,
) -> Result<(), CliError> {
    if manifest.build.physics2d && supports_physics2d(&manifest.engine_path, "engine_cli")? {
        match phase {
            CargoPhase::NativeBuild | CargoPhase::RustTests => {
                command.args(["--features", "engine_cli/physics2d"]);
            }
            CargoPhase::WasmBuild => {
                command.args(["--features", "engine_web/physics2d"]);
            }
            CargoPhase::DesktopBuild => {}
        }
    }
    Ok(())
}

pub(super) fn validate(settings: BuildSettings, graph: &Value) -> Result<(), CliError> {
    if settings.physics2d {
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
            && matches!(
                package["name"].as_str(),
                Some("engine_physics2d" | "rapier2d" | "parry2d")
            )
        {
            let dependencies: Vec<_> = chain
                .iter()
                .filter_map(|id| packages.get(id))
                .map(|p| json!({"package": p["name"], "manifest": p["manifest_path"]}))
                .collect();
            return Err(dependency_conflict(dependencies));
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
pub(super) fn validate_project(
    root: &Path,
    manifest: &Manifest,
    graph: &Value,
) -> Result<(), CliError> {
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
    validate_production_tree(&String::from_utf8_lossy(&output.stdout))
}

fn validate_production_tree(tree: &str) -> Result<(), CliError> {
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
        if matches!(package, "engine_physics2d" | "rapier2d" | "parry2d") {
            return Err(dependency_conflict(chain));
        }
    }
    Ok(())
}

fn dependency_conflict(chain: Vec<Value>) -> CliError {
    CliError::new(
        "physics2d_dependency_enabled",
        "build.physics2d is false, but an application dependency still enables 2D physics. Set default-features=false on runtime and host dependencies, and remove explicit 2D dependencies or feature selections from the game.",
        json!({"path":"engine.toml", "field":"build.physics2d", "actual":false, "dependency_chain":chain}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_dependency_trees_cannot_pass_the_check() {
        for tree in ["", "changed cargo format", "0|\n", "2|engine_runtime v1"] {
            assert_eq!(
                validate_production_tree(tree).unwrap_err().code,
                "dependency_graph_invalid"
            );
        }
        validate_production_tree("0|engine_project_native v1\n1|engine_runtime v1\n").unwrap();
        assert_eq!(
            validate_production_tree("0|engine_project_native v1\n1|engine_physics2d v1")
                .unwrap_err()
                .code,
            "physics2d_dependency_enabled"
        );
    }

    #[test]
    fn selects_matching_host_features_and_retains_legacy_sdk_defaults() {
        let sdk = tempfile::tempdir().unwrap();
        let directory = sdk.path().join("crates/engine_cli");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("Cargo.toml");
        std::fs::write(&path, "[features]\nphysics2d=[]\n").unwrap();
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
        };
        for (phase, expected) in [
            (CargoPhase::NativeBuild, "engine_cli/physics2d"),
            (CargoPhase::RustTests, "engine_cli/physics2d"),
            (CargoPhase::WasmBuild, "engine_web/physics2d"),
        ] {
            let mut command = Command::new("cargo");
            build_features(&manifest, phase, &mut command).unwrap();
            assert_eq!(
                command.get_args().collect::<Vec<_>>(),
                ["--features", expected]
            );
            manifest.build.physics2d = false;
            let mut command = Command::new("cargo");
            build_features(&manifest, phase, &mut command).unwrap();
            metadata_features(&manifest, &mut command).unwrap();
            assert_eq!(command.get_args().count(), 0);
            manifest.build.physics2d = true;
        }
        std::fs::write(&path, "[features]\ndefault=[]\n").unwrap();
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
                {"id":"physics","name":"engine_physics2d","manifest_path":"sdk/physics/Cargo.toml"}
            ],
            "resolve":{"nodes":[
                {"id":"app","deps":[{"pkg":"runtime","dep_kinds":[{"kind":null}]}]},
                {"id":"runtime","deps":[{"pkg":"physics","dep_kinds":[{"kind":null}]}]}
            ]}
        });
        let off = BuildSettings {
            physics2d: false,
            ..Default::default()
        };
        validate(BuildSettings::default(), &graph).unwrap();
        let error = validate(off, &graph).unwrap_err();
        assert_eq!(error.code, "physics2d_dependency_enabled");
        assert_eq!(
            error.details["dependency_chain"].as_array().unwrap().len(),
            3
        );
        graph["resolve"]["nodes"][1]["deps"][0]["dep_kinds"][0]["kind"] = json!("dev");
        validate(off, &graph).unwrap();
        graph["resolve"]["nodes"][1]["deps"][0]["dep_kinds"][0]["kind"] = Value::Null;
        graph["packages"][0]["name"] = json!("unselected_tool");
        validate(off, &graph).unwrap();
    }
}
