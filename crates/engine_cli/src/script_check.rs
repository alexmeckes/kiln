//! Re-export facade over [`engine_cli_inspect::script_check`] plus `Project`-scoped wrappers.

pub use engine_cli_inspect::script_check::*;

use crate::{CliError, project::Project};
use engine_features::ScriptValue;
use serde_json::Value;
use std::collections::BTreeMap;

/// MCP/HTTP entrypoint: confines `file` and `scene` strictly inside `project.root()`.
pub fn check_project_script(
    project: &Project,
    file: Option<&str>,
    source: Option<&str>,
    scene: Option<&str>,
    dry_run_ticks: u32,
    fuel_limit: Option<u32>,
    params: BTreeMap<String, ScriptValue>,
) -> Result<Value, CliError> {
    check_project_script_at_root(
        project.root(),
        file,
        source,
        scene,
        dry_run_ticks,
        fuel_limit,
        params,
    )
}

/// Options for single-target or whole-project (`all_scenes`) script checks.
pub struct ProjectScriptCheck<'a> {
    pub file: Option<&'a str>,
    pub source: Option<&'a str>,
    pub scene: Option<&'a str>,
    pub all_scenes: bool,
    pub dry_run_ticks: u32,
    pub fuel_limit: Option<u32>,
    pub params: BTreeMap<String, ScriptValue>,
}

/// MCP/HTTP entrypoint supporting single-target or whole-project (`all_scenes`) script checks.
pub fn check_project_script_with_all_scenes(
    project: &Project,
    request: ProjectScriptCheck<'_>,
) -> Result<Value, CliError> {
    check_project_script_with_all_scenes_at_root(
        project.root(),
        request.file,
        request.source,
        request.scene,
        request.all_scenes,
        request.dry_run_ticks,
        request.fuel_limit,
        request.params,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Command, execute};
    use clap::Parser;
    use engine_core::Transform;
    use engine_features::SCRIPT;
    use engine_model::{EntityDef, Scene};
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::TempDir;

    #[test]
    fn script_check_file_scene_confinement_and_cli_parsing() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::write(
            root.join("engine.toml"),
            "name = \"ScriptCheckFixture\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("scripts")).unwrap();
        fs::create_dir_all(root.join("scenes")).unwrap();
        fs::write(
            root.join("scripts/patrol.ks"),
            "let t = get_var(\"t\", 0.0) + dt(); set_var(\"t\", t); set_rotation(t);",
        )
        .unwrap();

        let scene = Scene {
            schema_version: 1,
            id: "d3000000-0000-4000-8000-000000000000".into(),
            label: "Script Scene".into(),
            entities: BTreeMap::from([
                (
                    "d3000000-0000-4000-8000-000000000001".into(),
                    EntityDef {
                        label: "Good".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (engine_model::TRANSFORM.into(), json!(Transform::default())),
                            (
                                SCRIPT.into(),
                                json!({
                                    "enabled": true,
                                    "source": "translate(0.5, 0.0, 0.0);",
                                    "fuel_limit": 256
                                }),
                            ),
                        ]),
                    },
                ),
                (
                    "d3000000-0000-4000-8000-000000000002".into(),
                    EntityDef {
                        label: "Broken".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (engine_model::TRANSFORM.into(), json!(Transform::default())),
                            (
                                SCRIPT.into(),
                                json!({
                                    "enabled": true,
                                    "source": "let bad = ;"
                                }),
                            ),
                        ]),
                    },
                ),
            ]),
        };
        fs::write(
            root.join("scenes/main.scene.json"),
            serde_json::to_string_pretty(&scene).unwrap(),
        )
        .unwrap();

        // CLI parser + execute with --file and --project confinement.
        let cli = Cli::try_parse_from([
            "kiln",
            "script-check",
            "--project",
            root.to_str().unwrap(),
            "--file",
            "scripts/patrol.ks",
            "--dry-run-ticks",
            "4",
            "--compact",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Command::ScriptCheck { compact: true, .. }
        ));
        let file_res = execute(cli).unwrap();
        assert_eq!(file_res["passed"], true);
        assert_eq!(file_res["report"]["ticks_run"], 4);

        // Scene mode checks every engine.script@1 entity and reports failures accurately.
        let scene_res = run_script_check(ScriptCheckOptions {
            project: Some(root.to_path_buf()),
            scene: Some(PathBuf::from("scenes/main.scene.json")),
            dry_run_ticks: 3,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(scene_res["passed"], false);
        assert_eq!(scene_res["scripts_checked"], 2);
        assert_eq!(scene_res["failed_count"], 1);
        assert_eq!(scene_res["scripts"][0]["report"]["valid"], true);
        assert_eq!(scene_res["scripts"][1]["report"]["valid"], false);

        // Path traversal is rejected under --project confinement.
        let escape = run_script_check(ScriptCheckOptions {
            project: Some(root.to_path_buf()),
            file: Some(PathBuf::from("../outside.ks")),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(escape.code, "path_outside_project");

        // Providing zero or multiple input modes is rejected.
        let none_err = run_script_check(ScriptCheckOptions::default()).unwrap_err();
        assert_eq!(none_err.code, "invalid_arguments");
        let both_err = run_script_check(ScriptCheckOptions {
            source: Some("let x = 1;".into()),
            file: Some(root.join("scripts/patrol.ks")),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(both_err.code, "invalid_arguments");
    }
}
