//! One-shot, zero-compile project health gate
//! backing `kiln health`, MCP `engine_project_health`, and HTTP `GET /api/health`.
//!
//! Combines five instant static checks into a single pass/fail triage report:
//! 1. Discovered scenes JSON integrity & built-in component validation (`validate_scenes::validate_project_scenes`),
//! 2. Whole-project `engine.script@1` validation & dry-run (`script_check::check_all_project_scenes`),
//! 3. Asset integrity & size audit (`asset_audit::audit_project_assets`),
//! 4. Build/physics performance readiness (`doctor::performance::audit`),
//! 5. Scene GPU & runtime resource budget gate (`budget::audit_project_budget`).

use crate::{CliError, doctor::performance};
use engine_features::script_vm::MAX_DRY_RUN_TICKS;
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::Path};

pub const DEFAULT_HEALTH_TICKS: u32 = 10;

const MAX_HEALTH_ISSUES: usize = 64;
const HEALTH_TOP_LARGEST_ASSETS: usize = 5;

/// Run all five zero-compile health checks against `project_root` and return a unified verdict.
pub fn build_project_health(project_root: &Path, dry_run_ticks: u32) -> Result<Value, CliError> {
    if dry_run_ticks > MAX_DRY_RUN_TICKS {
        return Err(CliError::new(
            "invalid_health_options",
            format!("dry_run_ticks {dry_run_ticks} exceeds maximum of {MAX_DRY_RUN_TICKS}"),
            json!({
                "dry_run_ticks": dry_run_ticks,
                "max_dry_run_ticks": MAX_DRY_RUN_TICKS,
            }),
        ));
    }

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

    let mut issues: Vec<Value> = Vec::new();
    let mut total_issues_recorded = 0usize;
    let mut push_issue = |category: &str, path: &str, message: String| {
        total_issues_recorded += 1;
        if issues.len() < MAX_HEALTH_ISSUES {
            issues.push(json!({
                "category": category,
                "path": path,
                "message": message,
            }));
        }
    };

    // 1. Scenes JSON integrity & live built-in component validation.
    let raw_validate = crate::validate_scenes::validate_project_scenes(&root, None)?;
    let scenes_checked = raw_validate["scenes_scanned"].as_u64().unwrap_or(0) as usize;
    let scenes_truncated = raw_validate["scenes_truncated"].as_bool().unwrap_or(false);
    let builtin_components_checked = raw_validate["builtin_components_checked"]
        .as_u64()
        .unwrap_or(0) as usize;
    let custom_components_skipped = raw_validate["custom_components_skipped"]
        .as_u64()
        .unwrap_or(0) as usize;
    let mut scene_errors: Vec<Value> = Vec::new();
    let mut scene_error_count = 0usize;
    let mut scene_error_paths: BTreeSet<String> = BTreeSet::new();

    if let Some(validated_scenes) = raw_validate["scenes"].as_array() {
        for scene_entry in validated_scenes {
            let scene_rel = scene_entry["scene"].as_str().unwrap_or("");
            if let Some(errs) = scene_entry["errors"].as_array() {
                for err in errs {
                    let component = err["component"].as_str();
                    // Pillar #2 (`scripts`) owns `engine.script@1` validation + dry-run
                    // diagnostics; skip duplicate script errors here so issue_count stays exact.
                    if component == Some(engine_features::script_vm::SCRIPT) {
                        continue;
                    }
                    let entity_id = err["entity_id"].as_str().unwrap_or("");
                    let code = err["code"].as_str().unwrap_or("invalid_component");
                    let message = err["message"]
                        .as_str()
                        .unwrap_or("Scene validation failed")
                        .to_owned();
                    if component.is_none() {
                        scene_error_paths.insert(scene_rel.to_owned());
                    }
                    let issue_msg = match component {
                        Some(comp) if !entity_id.is_empty() => {
                            format!("{entity_id} [{comp}]: {message}")
                        }
                        Some(comp) => format!("[{comp}]: {message}"),
                        None => message.clone(),
                    };
                    scene_error_count += 1;
                    push_issue("scene", scene_rel, issue_msg);
                    if scene_errors.len() < MAX_HEALTH_ISSUES {
                        scene_errors.push(json!({
                            "scene": scene_rel,
                            "entity_id": entity_id,
                            "component": component,
                            "error": code,
                            "message": message,
                        }));
                    }
                }
            }
        }
    }

    // 2. Whole-project script validation.
    let raw_scripts = crate::script_check::check_all_project_scenes(&root, dry_run_ticks)?;
    let scripts_ok = raw_scripts["ok"].as_bool().unwrap_or(false);
    let script_scenes_checked = raw_scripts["scenes_checked"].as_u64().unwrap_or(0) as usize;
    let total_scripts = raw_scripts["total_scripts"].as_u64().unwrap_or(0) as usize;
    let passed_scripts = raw_scripts["passed_scripts"].as_u64().unwrap_or(0) as usize;
    let failed_scripts = raw_scripts["failed_scripts"].as_u64().unwrap_or(0) as usize;

    let mut failing_scripts: Vec<Value> = Vec::new();
    if let Some(scene_entries) = raw_scripts["scenes"].as_array() {
        for scene_entry in scene_entries {
            let scene_rel = scene_entry["scene"].as_str().unwrap_or("");
            let mut reported_script_failure = false;
            if let Some(scripts) = scene_entry["scripts"].as_array() {
                for script in scripts {
                    if script["report"]["valid"].as_bool() == Some(false) {
                        reported_script_failure = true;
                        let entity_id = script["entity_id"].as_str().unwrap_or("");
                        let label = script["label"].as_str().unwrap_or("");
                        let first_diag = script["report"]["diagnostics"]
                            .as_array()
                            .and_then(|arr| arr.first())
                            .and_then(Value::as_str)
                            .unwrap_or("Script validation failed");
                        push_issue(
                            "script",
                            scene_rel,
                            format!("{label} ({entity_id}): {first_diag}"),
                        );
                        if failing_scripts.len() < MAX_HEALTH_ISSUES {
                            failing_scripts.push(json!({
                                "scene": scene_rel,
                                "entity_id": entity_id,
                                "label": label,
                                "diagnostics": script["report"]["diagnostics"],
                            }));
                        }
                    }
                }
            }
            if scene_entry["ok"].as_bool() == Some(false)
                && !reported_script_failure
                && !scene_error_paths.contains(scene_rel)
            {
                let msg = scene_entry["message"]
                    .as_str()
                    .unwrap_or("Scene script validation failed")
                    .to_owned();
                push_issue("script", scene_rel, msg);
            }
        }
    }

    // 3. Asset integrity & size audit.
    let assets = crate::asset_audit::audit_project_assets(&root, HEALTH_TOP_LARGEST_ASSETS)?;
    let missing_count = assets["missing_count"].as_u64().unwrap_or(0) as usize;
    let orphan_count = assets["orphan_count"].as_u64().unwrap_or(0) as usize;
    let orphan_bytes = assets["orphan_bytes"].as_u64().unwrap_or(0);
    let total_asset_bytes = assets["total_asset_bytes"].as_u64().unwrap_or(0);
    if let Some(missing_refs) = assets["missing_references"].as_array() {
        for missing in missing_refs {
            let asset_id = missing["asset_id"].as_str().unwrap_or("");
            let refs: Vec<&str> = missing["referenced_by"]
                .as_array()
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let first_path = refs.first().copied().unwrap_or("assets/");
            push_issue(
                "asset",
                first_path,
                format!(
                    "Missing asset {asset_id} (referenced by {})",
                    refs.join(", ")
                ),
            );
        }
    }

    // 4. Performance readiness.
    let perf = performance::audit(&root);

    // 5. Scene GPU & runtime resource budgets.
    let raw_budget = crate::budget::audit_project_budget(&root, None)?;
    let budget_passed = raw_budget["passed"].as_bool().unwrap_or(false);
    let budget_status = raw_budget["status"].as_str().unwrap_or("ok");
    let budget_scenes_scanned = raw_budget["scenes_scanned"].as_u64().unwrap_or(0) as usize;
    let budget_warnings = raw_budget["warnings_count"].as_u64().unwrap_or(0) as usize;
    let budget_exceeded = raw_budget["exceeded_count"].as_u64().unwrap_or(0) as usize;
    let mut budget_alerts: Vec<Value> = Vec::new();
    if let Some(budget_scenes) = raw_budget["scenes"].as_array() {
        for scene_entry in budget_scenes {
            let scene_rel = scene_entry["scene"].as_str().unwrap_or("");
            if let Some(alerts) = scene_entry["alerts"].as_array() {
                for alert in alerts {
                    let severity = alert["severity"].as_str().unwrap_or("warning");
                    let message = alert["message"]
                        .as_str()
                        .unwrap_or("Scene budget alert")
                        .to_owned();
                    if severity == "exceeded" {
                        push_issue("budget", scene_rel, message.clone());
                    }
                    if budget_alerts.len() < MAX_HEALTH_ISSUES {
                        budget_alerts.push(json!({
                            "scene": scene_rel,
                            "metric": alert["metric"],
                            "count": alert["count"],
                            "limit": alert["limit"],
                            "severity": severity,
                            "message": message,
                        }));
                    }
                }
            }
        }
    }

    let passed = scene_error_count == 0 && scripts_ok && missing_count == 0 && budget_passed;
    let mut issue_count = scene_error_count + failed_scripts + missing_count + budget_exceeded;
    if !passed && issue_count == 0 {
        issue_count = total_issues_recorded.max(1);
    }
    let advisory_count = perf.advisory_count + usize::from(orphan_count > 0) + budget_warnings;
    let status = if !passed {
        "failed"
    } else if advisory_count > 0 {
        "ok_with_advisories"
    } else {
        "ok"
    };

    Ok(json!({
        "passed": passed,
        "status": status,
        "issue_count": issue_count,
        "advisory_count": advisory_count,
        "issues_truncated": total_issues_recorded > issues.len(),
        "issues": issues,
        "scenes": {
            "checked": scenes_checked,
            "truncated": scenes_truncated,
            "error_count": scene_error_count,
            "builtin_components_checked": builtin_components_checked,
            "custom_components_skipped": custom_components_skipped,
            "errors": scene_errors,
        },
        "scripts": {
            "ok": scripts_ok,
            "dry_run_ticks": dry_run_ticks,
            "scenes_checked": script_scenes_checked,
            "total_scripts": total_scripts,
            "passed_scripts": passed_scripts,
            "failed_scripts": failed_scripts,
            "failing_scripts": failing_scripts,
        },
        "assets": {
            "status": assets["status"],
            "assets_scanned": assets["assets_scanned"],
            "total_asset_bytes": total_asset_bytes,
            "missing_count": missing_count,
            "missing_references": assets["missing_references"],
            "orphan_count": orphan_count,
            "orphan_bytes": orphan_bytes,
            "largest_assets": assets["largest_assets"],
        },
        "performance": perf,
        "budget": {
            "status": budget_status,
            "passed": budget_passed,
            "scenes_scanned": budget_scenes_scanned,
            "warnings_count": budget_warnings,
            "exceeded_count": budget_exceeded,
            "alerts": budget_alerts,
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::Transform;
    use engine_features::script_vm::SCRIPT;
    use engine_model::{EntityDef, Scene};
    use std::collections::BTreeMap;

    const ID_USED: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const ID_ORPHAN: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const ID_MISSING: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

    fn write_optimal_manifests(root: &Path) {
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = []\n\n[profile.release]\nopt-level = 3\nlto = \"thin\"\ncodegen-units = 1\nstrip = \"debuginfo\"\n\n[profile.wasm-release]\ninherits = \"release\"\nopt-level = \"s\"\nlto = true\ncodegen-units = 1\nstrip = \"symbols\"\n",
        )
        .unwrap();
        fs::write(
            root.join("engine.toml"),
            "format_version = 1\nname = \"HealthFixture\"\nentry_scene = \"scenes/main.scene.json\"\ngame_crate = \"game\"\nengine_path = \".\"\n\n[build]\nphysics2d = false\nphysics3d = true\n",
        )
        .unwrap();
    }

    fn write_valid_scene(root: &Path, rel: &str, script_source: &str, asset_id: Option<&str>) {
        let mut comps = BTreeMap::from([
            (engine_model::TRANSFORM.into(), json!(Transform::default())),
            (
                SCRIPT.into(),
                json!({
                    "enabled": true,
                    "source": script_source,
                    "fuel_limit": 256
                }),
            ),
        ]);
        if let Some(id) = asset_id {
            comps.insert("engine.mesh@1".into(), json!({ "asset": id }));
        }
        let scene = Scene {
            schema_version: 1,
            id: "d4000000-0000-4000-8000-000000000001".into(),
            label: "Health Scene".into(),
            entities: BTreeMap::from([(
                "d4000000-0000-4000-8000-000000000002".into(),
                EntityDef {
                    label: "Actor".into(),
                    parent: None,
                    components: comps,
                },
            )]),
        };
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, serde_json::to_string_pretty(&scene).unwrap()).unwrap();
    }

    #[test]
    fn health_distinguishes_ok_advisories_and_failed_states() {
        // 1. Clean zero-advisory project -> status: "ok", passed: true.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_optimal_manifests(root);
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(root.join(format!("assets/{ID_USED}.glb")), vec![0u8; 256]).unwrap();
        write_valid_scene(
            root,
            "scenes/main.scene.json",
            "let t = tick(); set_var(\"t\", t);",
            Some(ID_USED),
        );

        let clean = build_project_health(root, 5).unwrap();
        assert_eq!(clean["passed"], true);
        assert_eq!(clean["status"], "ok");
        assert_eq!(clean["issue_count"], 0);
        assert_eq!(clean["advisory_count"], 0);
        assert_eq!(clean["issues"], json!([]));
        assert_eq!(clean["scenes"]["checked"], 1);
        assert_eq!(clean["scenes"]["error_count"], 0);
        assert_eq!(clean["scripts"]["ok"], true);
        assert_eq!(clean["scripts"]["total_scripts"], 1);
        assert_eq!(clean["assets"]["missing_count"], 0);
        assert_eq!(clean["assets"]["orphan_count"], 0);

        // 2. Add an orphan asset -> status: "ok_with_advisories", passed: true.
        fs::write(root.join(format!("assets/{ID_ORPHAN}.wav")), vec![1u8; 64]).unwrap();
        let advisory = build_project_health(root, 5).unwrap();
        assert_eq!(advisory["passed"], true);
        assert_eq!(advisory["status"], "ok_with_advisories");
        assert_eq!(advisory["issue_count"], 0);
        assert_eq!(advisory["advisory_count"], 1);
        assert_eq!(advisory["assets"]["orphan_count"], 1);
        assert_eq!(advisory["assets"]["orphan_bytes"], 64);

        // 3. Add broken scene JSON, broken script, and missing asset -> status: "failed", passed: false.
        fs::write(root.join("scenes/corrupt.scene.json"), "{ not json").unwrap();
        write_valid_scene(
            root,
            "scenes/broken.scene.json",
            "let bad = ;",
            Some(ID_MISSING),
        );
        let failed = build_project_health(root, 3).unwrap();
        assert_eq!(failed["passed"], false);
        assert_eq!(failed["status"], "failed");
        assert_eq!(failed["issue_count"], 3);
        assert_eq!(failed["scenes"]["error_count"], 1);
        assert_eq!(failed["scripts"]["ok"], false);
        assert_eq!(failed["scripts"]["failed_scripts"], 1);
        assert_eq!(failed["assets"]["missing_count"], 1);
        let categories: Vec<&str> = failed["issues"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["category"].as_str().unwrap())
            .collect();
        assert!(categories.contains(&"scene"));
        assert!(categories.contains(&"script"));
        assert!(categories.contains(&"asset"));

        // 4. Out-of-bounds dry_run_ticks rejected cleanly.
        assert_eq!(
            build_project_health(root, MAX_DRY_RUN_TICKS + 1)
                .unwrap_err()
                .code,
            "invalid_health_options"
        );
    }

    #[test]
    fn health_passes_cleanly_on_real_workspace_examples() {
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");

        let citadel =
            build_project_health(&workspace_root.join("examples/sky-citadel"), 5).unwrap();
        assert_eq!(citadel["passed"], true, "{citadel}");
        assert_eq!(citadel["status"], "ok", "{citadel}");
        assert_eq!(citadel["issue_count"], 0);
        assert_eq!(citadel["advisory_count"], 0);
        assert_eq!(citadel["budget"]["status"], "ok");
        assert_eq!(citadel["budget"]["passed"], true);

        let action = build_project_health(&workspace_root.join("examples/action-game"), 5).unwrap();
        assert_eq!(action["passed"], true, "{action}");
        assert_eq!(action["status"], "ok", "{action}");
        assert_eq!(action["scenes"]["checked"], 4);
        assert_eq!(action["issue_count"], 0);
        assert_eq!(action["advisory_count"], 0);
        assert_eq!(action["budget"]["status"], "ok");
        assert_eq!(action["budget"]["scenes_scanned"], 4);
    }

    #[test]
    fn health_pillar_five_flags_budget_warnings_and_exceeded_limits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_optimal_manifests(root);
        fs::create_dir_all(root.join("scenes")).unwrap();

        let make_lights = |count: usize| {
            let mut entities = serde_json::Map::new();
            for i in 0..count {
                entities.insert(
                    format!("d4200000-0000-4000-8000-{i:012}"),
                    json!({
                        "label": format!("Light {i}"),
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": json!(Transform::default()),
                            "engine.light@1": {
                                "kind": "point",
                                "color": [1.0, 1.0, 1.0],
                                "intensity": 2.0,
                                "range": 10.0,
                                "cast_shadows": false
                            }
                        }
                    }),
                );
            }
            serde_json::to_string(&json!({
                "schema_version": 1,
                "id": "d4200000-0000-4000-8000-000000000000",
                "label": "BudgetHealth",
                "entities": entities
            }))
            .unwrap()
        };

        // 1. 13/16 local lights -> budget warning -> passed: true, status: "ok_with_advisories".
        fs::write(root.join("scenes/main.scene.json"), make_lights(13)).unwrap();
        let warn = build_project_health(root, 2).unwrap();
        assert_eq!(warn["passed"], true);
        assert_eq!(warn["status"], "ok_with_advisories");
        assert_eq!(warn["advisory_count"], 1);
        assert_eq!(warn["budget"]["status"], "warning");
        assert_eq!(warn["budget"]["warnings_count"], 1);
        assert_eq!(warn["budget"]["exceeded_count"], 0);

        // 2. 17/16 local lights -> budget exceeded -> passed: false, status: "failed", category: "budget".
        fs::write(root.join("scenes/main.scene.json"), make_lights(17)).unwrap();
        let fail = build_project_health(root, 2).unwrap();
        assert_eq!(fail["passed"], false);
        assert_eq!(fail["status"], "failed");
        assert_eq!(fail["issue_count"], 1);
        assert_eq!(fail["budget"]["status"], "exceeded");
        assert_eq!(fail["budget"]["passed"], false);
        assert_eq!(fail["budget"]["exceeded_count"], 1);
        assert_eq!(fail["issues"][0]["category"], "budget");
    }

    #[test]
    fn health_pillar_one_flags_invalid_builtin_components() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_optimal_manifests(root);
        fs::create_dir_all(root.join("scenes")).unwrap();
        fs::write(
            root.join("scenes/main.scene.json"),
            serde_json::to_string_pretty(&json!({
                "schema_version": 1,
                "id": "d4300000-0000-4000-8000-000000000001",
                "label": "InvalidBuiltinHealth",
                "entities": {
                    "d4300000-0000-4000-8000-000000000002": {
                        "label": "BadMaterial",
                        "parent": null,
                        "components": {
                            "engine.transform3d@1": json!(Transform::default()),
                            "engine.material@1": {
                                "color": [0.5, 0.5, 0.5],
                                "roughness": 0.5,
                                "metallic": 0.0,
                                "clearcoat": 5.0
                            },
                            "mygame.custom@1": { "ok": true }
                        }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let report = build_project_health(root, 2).unwrap();
        assert_eq!(report["passed"], false, "{report}");
        assert_eq!(report["status"], "failed");
        assert!(report["scenes"]["error_count"].as_u64().unwrap() >= 1);
        assert_eq!(report["scenes"]["custom_components_skipped"], 1);
        assert!(
            report["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["category"] == "scene"
                    && i["message"].as_str().unwrap().contains("engine.material@1"))
        );
    }
}
