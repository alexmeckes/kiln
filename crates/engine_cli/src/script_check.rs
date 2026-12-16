//! Zero-game-startup `engine.script@1` validator and deterministic fuel profiler
//! backing `kiln script-check` and MCP `engine_script_check`.

use crate::CliError;
use crate::project::{Project, confined_path};
use engine_features::script_vm::{
    DEFAULT_SCRIPT_FUEL, MAX_DRY_RUN_TICKS, MAX_SCRIPT_FUEL, MAX_SCRIPT_SOURCE_BYTES,
    MIN_SCRIPT_FUEL, SCRIPT, ScriptComponent, ScriptDryRunReport, ScriptValue, dry_run_script,
};
use engine_model::{MAX_JSON_BYTES, Scene, parse_unique_json};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Options for checking inline source, a script file, or all scripts in a scene JSON.
#[derive(Clone, Debug, Default)]
pub struct ScriptCheckOptions {
    pub project: Option<PathBuf>,
    pub file: Option<PathBuf>,
    pub source: Option<String>,
    pub scene: Option<PathBuf>,
    pub dry_run_ticks: u32,
    pub fuel_limit: Option<u32>,
    pub params: BTreeMap<String, ScriptValue>,
}

#[derive(Clone, Debug, Serialize)]
struct SceneScriptEntry {
    entity_id: String,
    label: String,
    enabled: bool,
    report: ScriptDryRunReport,
}

fn validate_common_options(dry_run_ticks: u32, fuel_limit: Option<u32>) -> Result<(), CliError> {
    if dry_run_ticks > MAX_DRY_RUN_TICKS {
        return Err(CliError::new(
            "invalid_script_check_options",
            format!("dry_run_ticks {dry_run_ticks} exceeds maximum of {MAX_DRY_RUN_TICKS}"),
            json!({
                "dry_run_ticks": dry_run_ticks,
                "max_dry_run_ticks": MAX_DRY_RUN_TICKS
            }),
        ));
    }
    if let Some(limit) = fuel_limit
        && !(MIN_SCRIPT_FUEL..=MAX_SCRIPT_FUEL).contains(&limit)
    {
        return Err(CliError::new(
            "invalid_script_check_options",
            format!("fuel_limit {limit} must be within {MIN_SCRIPT_FUEL}..={MAX_SCRIPT_FUEL}"),
            json!({
                "fuel_limit": limit,
                "min_fuel_limit": MIN_SCRIPT_FUEL,
                "max_fuel_limit": MAX_SCRIPT_FUEL
            }),
        ));
    }
    Ok(())
}

fn read_regular_text(path: &Path, role: &str, max_bytes: usize) -> Result<String, CliError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(CliError::new(
                "script_check_missing_file",
                format!("Script check '{role}' file not found: {}", path.display()),
                json!({ "role": role, "path": path }),
            ));
        }
        Err(error) => {
            return Err(CliError::new(
                "script_check_io",
                format!(
                    "Could not inspect '{role}' file {}: {error}",
                    path.display()
                ),
                json!({ "role": role, "path": path }),
            ));
        }
    };
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(CliError::new(
            "invalid_script_check_path",
            format!(
                "Script check '{role}' path must be an ordinary regular file (not a symlink or directory)"
            ),
            json!({ "role": role, "path": path }),
        ));
    }
    if meta.len() as usize > max_bytes {
        return Err(CliError::new(
            "script_check_file_too_large",
            format!(
                "Script check '{role}' file exceeds {max_bytes} bytes ({} bytes)",
                meta.len()
            ),
            json!({ "role": role, "path": path, "max_bytes": max_bytes }),
        ));
    }
    fs::read_to_string(path).map_err(|error| {
        CliError::new(
            "script_check_io",
            format!("Could not read '{role}' file {}: {error}", path.display()),
            json!({ "role": role, "path": path }),
        )
    })
}

fn resolve_input_path(project: Option<&Path>, raw: &Path) -> Result<PathBuf, CliError> {
    if let Some(root) = project {
        let rel = raw.to_str().ok_or_else(|| {
            CliError::new(
                "invalid_arguments",
                "Path must be valid UTF-8 when --project confinement is active",
                json!({}),
            )
        })?;
        confined_path(root, rel, false)
    } else {
        Ok(raw.to_path_buf())
    }
}

fn check_scene_source(
    scene_text: &str,
    display_path: &str,
    dry_run_ticks: u32,
    fuel_override: Option<u32>,
) -> Result<Value, CliError> {
    let raw_json = parse_unique_json(scene_text, MAX_JSON_BYTES).map_err(|err| {
        CliError::new(
            "invalid_scene_json",
            format!("Could not parse scene JSON '{display_path}': {err}"),
            json!({ "scene": display_path }),
        )
    })?;
    let scene: Scene = serde_json::from_value(raw_json).map_err(|err| {
        CliError::new(
            "invalid_scene_json",
            format!("Scene '{display_path}' does not match Scene schema: {err}"),
            json!({ "scene": display_path }),
        )
    })?;

    let mut entries = Vec::new();
    let mut failed_count = 0usize;
    for (entity_id, entity) in &scene.entities {
        let Some(raw_script) = entity.components.get(SCRIPT) else {
            continue;
        };
        match serde_json::from_value::<ScriptComponent>(raw_script.clone()) {
            Ok(component) => {
                let effective_fuel = fuel_override.unwrap_or(component.fuel_limit);
                let report = dry_run_script(
                    &component.source,
                    component.params,
                    effective_fuel,
                    dry_run_ticks,
                );
                if !report.valid {
                    failed_count += 1;
                }
                entries.push(SceneScriptEntry {
                    entity_id: entity_id.clone(),
                    label: entity.label.clone(),
                    enabled: component.enabled,
                    report,
                });
            }
            Err(err) => {
                failed_count += 1;
                entries.push(SceneScriptEntry {
                    entity_id: entity_id.clone(),
                    label: entity.label.clone(),
                    enabled: false,
                    report: ScriptDryRunReport {
                        valid: false,
                        diagnostics: vec![format!("invalid {SCRIPT} component: {err}")],
                        source_bytes: 0,
                        fuel_limit: fuel_override.unwrap_or(DEFAULT_SCRIPT_FUEL),
                        ticks_run: 0,
                        total_fuel_used: 0,
                        max_tick_fuel: 0,
                        events: Vec::new(),
                        signals: Vec::new(),
                        cues: Vec::new(),
                        vars: BTreeMap::new(),
                        final_pos: [0.0, 0.0, 0.0],
                    },
                });
            }
        }
    }

    Ok(json!({
        "passed": failed_count == 0,
        "mode": "scene",
        "path": display_path,
        "scripts_checked": entries.len(),
        "failed_count": failed_count,
        "scripts": entries
    }))
}

/// CLI entrypoint for `kiln script-check`.
pub fn run_script_check(options: ScriptCheckOptions) -> Result<Value, CliError> {
    validate_common_options(options.dry_run_ticks, options.fuel_limit)?;
    let count = usize::from(options.file.is_some())
        + usize::from(options.source.is_some())
        + usize::from(options.scene.is_some());
    if count != 1 {
        return Err(CliError::new(
            "invalid_arguments",
            "Provide exactly one of --file, --source, or --scene",
            json!({
                "hint": "Use --source '<code...>', --file <path>, or --scene <scene.json>."
            }),
        ));
    }

    let project_root = options
        .project
        .as_deref()
        .map(Project::open)
        .transpose()?
        .map(|project| project.root().to_path_buf());

    if let Some(source) = options.source {
        let fuel_limit = options.fuel_limit.unwrap_or(DEFAULT_SCRIPT_FUEL);
        let report = dry_run_script(&source, options.params, fuel_limit, options.dry_run_ticks);
        return Ok(json!({
            "passed": report.valid,
            "mode": "source",
            "report": report
        }));
    }

    if let Some(file) = options.file {
        let abs = resolve_input_path(project_root.as_deref(), &file)?;
        let source = read_regular_text(&abs, "file", MAX_SCRIPT_SOURCE_BYTES)?;
        let fuel_limit = options.fuel_limit.unwrap_or(DEFAULT_SCRIPT_FUEL);
        let report = dry_run_script(&source, options.params, fuel_limit, options.dry_run_ticks);
        return Ok(json!({
            "passed": report.valid,
            "mode": "file",
            "path": file.display().to_string(),
            "report": report
        }));
    }

    if let Some(scene_path) = options.scene {
        let abs = resolve_input_path(project_root.as_deref(), &scene_path)?;
        let text = read_regular_text(&abs, "scene", MAX_JSON_BYTES)?;
        return check_scene_source(
            &text,
            &scene_path.display().to_string(),
            options.dry_run_ticks,
            options.fuel_limit,
        );
    }

    unreachable!("validated single input mode")
}

/// MCP entrypoint: confines `file` and `scene` strictly inside `project.root()`.
pub fn check_project_script(
    project: &Project,
    file: Option<&str>,
    source: Option<&str>,
    scene: Option<&str>,
    dry_run_ticks: u32,
    fuel_limit: Option<u32>,
    params: BTreeMap<String, ScriptValue>,
) -> Result<Value, CliError> {
    validate_common_options(dry_run_ticks, fuel_limit)?;
    let count =
        usize::from(file.is_some()) + usize::from(source.is_some()) + usize::from(scene.is_some());
    if count != 1 {
        return Err(CliError::new(
            "invalid_arguments",
            "Provide exactly one of file, source, or scene",
            json!({}),
        ));
    }

    if let Some(source) = source {
        let fuel = fuel_limit.unwrap_or(DEFAULT_SCRIPT_FUEL);
        let report = dry_run_script(source, params, fuel, dry_run_ticks);
        return Ok(json!({
            "passed": report.valid,
            "mode": "source",
            "report": report
        }));
    }

    if let Some(file_rel) = file {
        let abs = confined_path(project.root(), file_rel, false)?;
        let source_text = read_regular_text(&abs, "file", MAX_SCRIPT_SOURCE_BYTES)?;
        let fuel = fuel_limit.unwrap_or(DEFAULT_SCRIPT_FUEL);
        let report = dry_run_script(&source_text, params, fuel, dry_run_ticks);
        return Ok(json!({
            "passed": report.valid,
            "mode": "file",
            "path": file_rel,
            "report": report
        }));
    }

    if let Some(scene_rel) = scene {
        let abs = confined_path(project.root(), scene_rel, false)?;
        let text = read_regular_text(&abs, "scene", MAX_JSON_BYTES)?;
        return check_scene_source(&text, scene_rel, dry_run_ticks, fuel_limit);
    }

    unreachable!("validated single input mode")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Command, execute};
    use clap::Parser;
    use engine_core::Transform;
    use engine_model::EntityDef;
    use tempfile::TempDir;

    #[test]
    fn script_check_source_and_dry_run_profile_fuel_and_detect_errors() {
        let ok = run_script_check(ScriptCheckOptions {
            source: Some(
                "let c = get_var(\"c\", 0) + 1; set_var(\"c\", c); translate(1.0, 0.0, 0.0); play_cue(\"step\");"
                    .into(),
            ),
            dry_run_ticks: 5,
            fuel_limit: Some(512),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(ok["passed"], true);
        assert_eq!(ok["mode"], "source");
        assert_eq!(ok["report"]["ticks_run"], 5);
        assert!(ok["report"]["total_fuel_used"].as_u64().unwrap() > 0);
        assert_eq!(ok["report"]["vars"]["c"], 5);
        assert_eq!(ok["report"]["final_pos"], json!([5.0, 0.0, 0.0]));
        assert_eq!(ok["report"]["cues"].as_array().unwrap().len(), 5);

        // Syntax error fails cleanly with line:col diagnostic.
        let bad_syntax = run_script_check(ScriptCheckOptions {
            source: Some("let x = 1 +\n;".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(bad_syntax["passed"], false);
        assert!(
            bad_syntax["report"]["diagnostics"][0]
                .as_str()
                .unwrap()
                .contains("2:1")
        );

        // Infinite loop halts deterministically during dry-run.
        let infinite = run_script_check(ScriptCheckOptions {
            source: Some("while true {}".into()),
            dry_run_ticks: 2,
            fuel_limit: Some(128),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(infinite["passed"], false);
        assert!(
            infinite["report"]["diagnostics"][0]
                .as_str()
                .unwrap()
                .contains("script_fuel_exhausted")
        );
    }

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
