//! Zero-game-startup `engine.script@1` validator and deterministic fuel profiler
//! backing `kiln script-check` and MCP `engine_script_check`.

use crate::CliError;
use crate::project::confined_path;
use engine_features::script_vm::{
    DEFAULT_SCRIPT_FUEL, MAX_DRY_RUN_TICKS, MAX_SCRIPT_FUEL, MAX_SCRIPT_SOURCE_BYTES,
    MIN_SCRIPT_FUEL, SCRIPT, SceneScriptChecker, ScriptComponent, ScriptDryRunReport, ScriptValue,
    dry_run_script,
};
use engine_model::{MAX_JSON_BYTES, Scene, parse_unique_json};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Options for checking inline source, a script file, one scene JSON, or all discovered scenes.
#[derive(Clone, Debug, Default)]
pub struct ScriptCheckOptions {
    pub project: Option<PathBuf>,
    pub file: Option<PathBuf>,
    pub source: Option<String>,
    pub scene: Option<PathBuf>,
    pub all_scenes: bool,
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
        engine_cli_core::fs::InputScope::LocalArgument.resolve(root, rel)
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

    let mut checks = SceneScriptChecker::new(&scene);
    let mut entries = Vec::new();
    let mut failed_count = 0usize;
    for (entity_id, entity) in &scene.entities {
        let Some(raw_script) = entity.components.get(SCRIPT) else {
            continue;
        };
        match serde_json::from_value::<ScriptComponent>(raw_script.clone()) {
            Ok(mut component) => {
                let enabled = component.enabled;
                if let Some(limit) = fuel_override {
                    component.fuel_limit = limit;
                }
                let report = checks.check(entity_id, component, dry_run_ticks);
                if !report.valid {
                    failed_count += 1;
                }
                entries.push(SceneScriptEntry {
                    entity_id: entity_id.clone(),
                    label: entity.label.clone(),
                    enabled,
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
                        effects: None,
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

/// Discover and validate all `engine.script@1` scripts across every discovered project scene.
pub fn check_all_project_scenes(
    project_root: &Path,
    dry_run_ticks: u32,
) -> Result<Value, CliError> {
    check_all_project_scenes_with_fuel(project_root, dry_run_ticks, None)
}

/// Discover and validate all `engine.script@1` scripts across every discovered project scene,
/// with an optional per-tick fuel override.
pub fn check_all_project_scenes_with_fuel(
    project_root: &Path,
    dry_run_ticks: u32,
    fuel_limit: Option<u32>,
) -> Result<Value, CliError> {
    validate_common_options(dry_run_ticks, fuel_limit)?;
    let root = fs::canonicalize(project_root).map_err(|err| CliError::io(project_root, err))?;
    if !root.is_dir() {
        return Err(CliError::new(
            "invalid_project_root",
            format!(
                "Project root is not a directory: {}",
                project_root.display()
            ),
            json!({ "project": project_root }),
        ));
    }

    let entry_scene = crate::context::read_manifest_entry_scene(&root);
    let (discovered_scenes, scenes_truncated) =
        crate::context::discover_project_scenes(&root, entry_scene.as_deref());

    let mut all_ok = true;
    let mut total_scripts = 0usize;
    let mut total_passed = 0usize;
    let mut total_failed = 0usize;
    let mut scene_reports = Vec::with_capacity(discovered_scenes.len());

    for scene_rel in discovered_scenes {
        let checked = confined_path(&root, &scene_rel, false)
            .and_then(|abs| read_regular_text(&abs, "scene", MAX_JSON_BYTES))
            .and_then(|text| check_scene_source(&text, &scene_rel, dry_run_ticks, fuel_limit));
        match checked {
            Ok(report) => {
                let script_count = report["scripts_checked"].as_u64().unwrap_or(0) as usize;
                let failed_scripts = report["failed_count"].as_u64().unwrap_or(0) as usize;
                let passed_scripts = script_count.saturating_sub(failed_scripts);
                let scene_ok = report["passed"].as_bool().unwrap_or(false);
                all_ok &= scene_ok;
                total_scripts += script_count;
                total_passed += passed_scripts;
                total_failed += failed_scripts;
                scene_reports.push(json!({
                    "scene": scene_rel,
                    "ok": scene_ok,
                    "script_count": script_count,
                    "passed_scripts": passed_scripts,
                    "failed_scripts": failed_scripts,
                    "scripts": report["scripts"],
                }));
            }
            Err(err) => {
                all_ok = false;
                scene_reports.push(json!({
                    "scene": scene_rel,
                    "ok": false,
                    "script_count": 0,
                    "passed_scripts": 0,
                    "failed_scripts": 0,
                    "scripts": [],
                    "error": err.code,
                    "message": err.message,
                }));
            }
        }
    }

    Ok(json!({
        "mode": "all_scenes",
        "ok": all_ok,
        "passed": all_ok,
        "scenes_checked": scene_reports.len(),
        "scenes_truncated": scenes_truncated,
        "total_scripts": total_scripts,
        "passed_scripts": total_passed,
        "failed_scripts": total_failed,
        "scenes": scene_reports,
    }))
}

/// CLI entrypoint for `kiln script-check`.
pub fn run_script_check(options: ScriptCheckOptions) -> Result<Value, CliError> {
    validate_common_options(options.dry_run_ticks, options.fuel_limit)?;
    let count = usize::from(options.file.is_some())
        + usize::from(options.source.is_some())
        + usize::from(options.scene.is_some())
        + usize::from(options.all_scenes);
    if count != 1 {
        return Err(CliError::new(
            "invalid_arguments",
            "Provide exactly one of --file, --source, --scene, or --all-scenes",
            json!({
                "hint": "Use --source '<code...>', --file <path>, --scene <scene.json>, or --all-scenes."
            }),
        ));
    }

    if options.all_scenes {
        let root = options.project.as_deref().unwrap_or_else(|| Path::new("."));
        return check_all_project_scenes_with_fuel(root, options.dry_run_ticks, options.fuel_limit);
    }

    let project_root = options
        .project
        .as_deref()
        .map(|path| -> Result<PathBuf, CliError> {
            let root = fs::canonicalize(path).map_err(|e| CliError::io(path, e))?;
            if !root.is_dir() {
                return Err(CliError::new(
                    "invalid_project",
                    "Project root must be a directory",
                    json!({"path": path}),
                ));
            }
            Ok(root)
        })
        .transpose()?;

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

/// MCP/HTTP entrypoint: confines `file` and `scene` strictly inside `root`.
pub fn check_project_script_at_root(
    root: &Path,
    file: Option<&str>,
    source: Option<&str>,
    scene: Option<&str>,
    dry_run_ticks: u32,
    fuel_limit: Option<u32>,
    params: BTreeMap<String, ScriptValue>,
) -> Result<Value, CliError> {
    check_project_script_with_all_scenes_at_root(
        root,
        ProjectScriptCheck {
            file,
            source,
            scene,
            all_scenes: false,
            dry_run_ticks,
            fuel_limit,
            params,
        },
    )
}

/// MCP/HTTP entrypoint supporting single-target or whole-project (`all_scenes`) script checks.
pub fn check_project_script_with_all_scenes_at_root(
    root: &Path,
    request: ProjectScriptCheck<'_>,
) -> Result<Value, CliError> {
    let ProjectScriptCheck {
        file,
        source,
        scene,
        all_scenes,
        dry_run_ticks,
        fuel_limit,
        params,
    } = request;
    validate_common_options(dry_run_ticks, fuel_limit)?;
    let count = usize::from(file.is_some())
        + usize::from(source.is_some())
        + usize::from(scene.is_some())
        + usize::from(all_scenes);
    if count != 1 {
        return Err(CliError::new(
            "invalid_arguments",
            "Provide exactly one of file, source, scene, or all_scenes",
            json!({}),
        ));
    }

    if all_scenes {
        return check_all_project_scenes_with_fuel(root, dry_run_ticks, fuel_limit);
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
        let abs = confined_path(root, file_rel, false)?;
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
        let abs = confined_path(root, scene_rel, false)?;
        let text = read_regular_text(&abs, "scene", MAX_JSON_BYTES)?;
        return check_scene_source(&text, scene_rel, dry_run_ticks, fuel_limit);
    }

    unreachable!("validated single input mode")
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn scene_checks_resolve_the_authored_hud_and_keep_scripts_isolated() {
        let player = "d3100000-0000-4000-8000-000000000001";
        let hud = "d3100000-0000-4000-8000-000000000002";
        let script = r#"let h = find_entity_by_label("Score");
            set_var("wrote", set_ui_text(h, "42"));
            set_var("source", h);
            set_entity_pos(h, 11.0, 0.0, 0.0);
            game_set("changed", 1);
            translate(1.0, 0.0, 0.0);"#;
        let mut scene = json!({
            "schema_version":1, "id":"d3100000-0000-4000-8000-000000000010", "label":"Game",
            "entities":{
                (player):{"label":"Player","parent":null,"components":{
                    (engine_model::TRANSFORM): Transform { translation:[2.0,0.0,0.0], ..Transform::default() },
                    (SCRIPT):{"source":script}
                }},
                (hud):{"label":"Score","parent":null,"components":{
                    (engine_model::TRANSFORM): Transform::default(),
                    "engine.ui@1":{"kind":"text","text":"0"},
                    (SCRIPT):{"source":"while true {}","fuel_limit":256}
                }}
            }
        });
        let check = |scene: &Value, ticks| {
            check_scene_source(&scene.to_string(), "game.scene.json", ticks, Some(512)).unwrap()
        };
        let result = check(&scene, 3);
        assert_eq!(result["failed_count"], 1, "{result}");
        let report = &result["scripts"][0]["report"];
        assert_eq!(report["valid"], true, "{report}");
        assert_eq!(report["vars"]["wrote"], true);
        assert_eq!(report["vars"]["source"], hud);
        let effects = &report["effects"];
        assert!(effects["writes"].as_array().unwrap().contains(&json!("ui")));
        assert_eq!(
            &check(&scene, 0)["scripts"][0]["report"]["effects"],
            effects
        );
        assert_eq!(report["final_pos"], json!([5.0, 0.0, 0.0]));
        assert_eq!(report["fuel_limit"], 512);
        assert!(report["total_fuel_used"].as_u64().unwrap() > 0);
        assert!(
            result["scripts"][1]["report"]["diagnostics"][0]
                .as_str()
                .unwrap()
                .contains("script_fuel_exhausted")
        );

        // Reusing the scene must never carry a previous script, its writes or its globals.
        scene["entities"][hud]["components"][SCRIPT] = json!({
            "enabled":false, "source":r#"let p = find_entity_by_label("Player");
                set_var("start", get_pos_x(p));
                set_var("changed", game_get("changed", 0));"#
        });
        let isolated = check(&scene, 3);
        assert_eq!(isolated["passed"], true, "{isolated}");
        assert_eq!(&isolated["scripts"][0]["report"], report);
        let peer = &isolated["scripts"][1];
        assert_eq!(peer["enabled"], false);
        assert_eq!(peer["report"]["vars"]["start"], 2.0);
        assert_eq!(peer["report"]["vars"]["changed"], 0);
        assert_eq!(peer["report"]["final_pos"], json!([0.0, 0.0, 0.0]));

        // Neither query writes a HUD. Both still need their neighbors.
        // entity_count counts only entities with a transform.
        for (source, expected) in [
            (
                r#"fn population() { return entity_count(); } set_var("seen", population());"#,
                json!(2),
            ),
            (
                r#"let id = find_entity_by_label("Score"); set_var("seen", id);"#,
                json!(hud),
            ),
        ] {
            scene["entities"][player]["components"][SCRIPT]["source"] = json!(source);
            let report = check(&scene, 1);
            assert_eq!(
                report["scripts"][0]["report"]["vars"]["seen"], expected,
                "{report}"
            );
        }
        scene["entities"][player]["components"][SCRIPT]["source"] = json!(script);
        scene["entities"].as_object_mut().unwrap().remove(hud);
        assert_eq!(check(&scene, 0)["passed"], true);
        let missing = check(&scene, 1);
        assert_eq!(missing["passed"], false);
        assert!(
            missing["scripts"][0]["report"]["diagnostics"][0]
                .as_str()
                .unwrap()
                .contains("set_ui_text")
        );
    }

    #[test]
    fn script_check_all_scenes_aggregates_pass_fail_empty_and_real_examples() {
        let make_scene = |id: &str, label: &str, source: &str| {
            serde_json::to_string_pretty(&Scene {
                schema_version: 1,
                id: id.into(),
                label: label.into(),
                entities: BTreeMap::from([(
                    "d3100000-0000-4000-8000-000000000001".into(),
                    EntityDef {
                        label: label.into(),
                        parent: None,
                        components: BTreeMap::from([
                            (engine_model::TRANSFORM.into(), json!(Transform::default())),
                            (
                                SCRIPT.into(),
                                json!({
                                    "enabled": true,
                                    "source": source,
                                    "fuel_limit": 256
                                }),
                            ),
                        ]),
                    },
                )]),
            })
            .unwrap()
        };

        // 1. Empty project -> 0 scenes, ok: true.
        let empty_dir = TempDir::new().unwrap();
        let empty_res = check_all_project_scenes(empty_dir.path(), 0).unwrap();
        assert_eq!(empty_res["mode"], "all_scenes");
        assert_eq!(empty_res["ok"], true);
        assert_eq!(empty_res["scenes_checked"], 0);
        assert_eq!(empty_res["scenes_truncated"], false);
        assert_eq!(empty_res["total_scripts"], 0);
        assert_eq!(empty_res["scenes"], json!([]));

        // 2. Multi-scene project with 2 passing scenes.
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("scenes")).unwrap();
        fs::write(
            root.join("engine.toml"),
            "name = \"AllScenesFixture\"\nentry_scene = \"scenes/a.scene.json\"\n",
        )
        .unwrap();
        fs::write(
            root.join("scenes/a.scene.json"),
            make_scene(
                "d3100000-0000-4000-8000-000000000010",
                "Alpha",
                "translate(0.5, 0.0, 0.0);",
            ),
        )
        .unwrap();
        fs::write(
            root.join("scenes/b.scene.json"),
            make_scene(
                "d3100000-0000-4000-8000-000000000020",
                "Beta",
                "let t = tick(); set_var(\"t\", t);",
            ),
        )
        .unwrap();

        let pass_res = check_all_project_scenes(root, 4).unwrap();
        assert_eq!(pass_res["mode"], "all_scenes");
        assert_eq!(pass_res["ok"], true);
        assert_eq!(pass_res["passed"], true);
        assert_eq!(pass_res["scenes_checked"], 2);
        assert_eq!(pass_res["scenes_truncated"], false);
        assert_eq!(pass_res["total_scripts"], 2);
        assert_eq!(pass_res["passed_scripts"], 2);
        assert_eq!(pass_res["failed_scripts"], 0);
        assert_eq!(pass_res["scenes"][0]["scene"], "scenes/a.scene.json");
        assert_eq!(pass_res["scenes"][1]["scene"], "scenes/b.scene.json");

        // 3. Broken script in one scene reports per-scene failure accurately.
        fs::write(
            root.join("scenes/b.scene.json"),
            make_scene(
                "d3100000-0000-4000-8000-000000000020",
                "BetaBroken",
                "let broken = ;",
            ),
        )
        .unwrap();
        let fail_res = check_all_project_scenes(root, 2).unwrap();
        assert_eq!(fail_res["ok"], false);
        assert_eq!(fail_res["passed"], false);
        assert_eq!(fail_res["scenes_checked"], 2);
        assert_eq!(fail_res["total_scripts"], 2);
        assert_eq!(fail_res["passed_scripts"], 1);
        assert_eq!(fail_res["failed_scripts"], 1);
        assert_eq!(fail_res["scenes"][0]["ok"], true);
        assert_eq!(fail_res["scenes"][1]["ok"], false);
        assert_eq!(fail_res["scenes"][1]["failed_scripts"], 1);

        // 4. Conflicting options reject cleanly.
        let conflict = run_script_check(ScriptCheckOptions {
            project: Some(root.to_path_buf()),
            source: Some("let x = 1;".into()),
            all_scenes: true,
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(conflict.code, "invalid_arguments");

        // 5. Real workspace examples (`sky-citadel` & `action-game`).
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let citadel =
            check_all_project_scenes(&workspace_root.join("examples/sky-citadel"), 5).unwrap();
        assert_eq!(citadel["ok"], true);
        assert!(citadel["scenes_checked"].as_u64().unwrap() >= 1);
        assert!(citadel["total_scripts"].as_u64().unwrap() >= 1);
        assert_eq!(citadel["failed_scripts"], 0);

        let action =
            check_all_project_scenes(&workspace_root.join("examples/action-game"), 5).unwrap();
        assert_eq!(action["ok"], true);
        assert_eq!(action["scenes_checked"], 4);
        assert_eq!(action["failed_scripts"], 0);
    }
}
