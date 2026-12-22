//! Zero-compile, bounded, symlink-safe scene & project GPU/runtime resource budget audit
//! backing `kiln budget`, MCP `engine_scene_budget`, and HTTP `GET /api/budget`.

use crate::{CliError, project::confined_path, store::read_bounded};
use serde_json::{Value, json};
use std::{fs, path::Path};

pub const MAX_LOCAL_LIGHTS: usize = 16;
pub const MAX_LOCAL_SHADOW_FACES: usize = 12;
pub const MAX_SCRIPT_ENTITIES: usize = 256;
pub const MAX_RENDER_VIEWS: usize = 4;
pub const MAX_POST_EFFECTS: usize = 4;

const MAX_SCENE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Default)]
struct SceneCounts {
    entities: usize,
    local_lights: usize,
    local_shadow_faces: usize,
    scripts: usize,
    render_views: usize,
    post_effects: usize,
    meshes: usize,
    sprites: usize,
    transparent_materials: usize,
    colliders: usize,
    particle_emitters: usize,
    ui_nodes: usize,
}

/// Audit discovered project scenes (or one confined scene) against Kiln's GPU & runtime ceilings
/// without compiling or booting gameplay code.
pub fn audit_project_budget(
    project_root: &Path,
    scene_override: Option<&str>,
) -> Result<Value, CliError> {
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

    let (scene_paths, scenes_truncated, strict_errors) = match scene_override {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(CliError::new(
                    "invalid_budget_options",
                    "scene must be a non-empty project-relative path",
                    json!({ "scene": raw }),
                ));
            }
            let candidate = confined_path(&root, trimmed, true)?;
            match fs::metadata(&candidate) {
                Ok(meta) if meta.is_file() => {}
                Ok(_) => {
                    return Err(CliError::new(
                        "budget_scene_not_found",
                        format!("Scene path is not a file: {trimmed}"),
                        json!({ "scene": trimmed }),
                    ));
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Err(CliError::new(
                        "budget_scene_not_found",
                        format!("Scene file not found: {trimmed}"),
                        json!({ "scene": trimmed }),
                    ));
                }
                Err(err) => return Err(CliError::io(&candidate, err)),
            }
            let _ = confined_path(&root, trimmed, false)?;
            (vec![trimmed.to_owned()], false, true)
        }
        None => {
            let entry_scene = crate::context::read_manifest_entry_scene(&root);
            let (discovered, truncated) =
                crate::context::discover_project_scenes(&root, entry_scene.as_deref());
            (discovered, truncated, false)
        }
    };

    let mut scenes_scanned = 0usize;
    let mut warnings_count = 0usize;
    let mut exceeded_count = 0usize;
    let mut scene_reports = Vec::with_capacity(scene_paths.len());

    for scene_rel in &scene_paths {
        let confined = match confined_path(&root, scene_rel, false) {
            Ok(path) => path,
            Err(err) if strict_errors => return Err(err),
            Err(_) => continue,
        };
        let bytes = match read_bounded(&confined, MAX_SCENE_BYTES) {
            Ok(bytes) => bytes,
            Err(err) if strict_errors => return Err(err),
            Err(_) => continue,
        };
        let doc: Value = match serde_json::from_slice(&bytes) {
            Ok(val) => val,
            Err(err) if strict_errors => {
                return Err(CliError::new(
                    "invalid_scene_json",
                    err.to_string(),
                    json!({ "scene": scene_rel }),
                ));
            }
            Err(_) => continue,
        };

        scenes_scanned += 1;
        let counts = count_scene_resources(&doc);
        let (scene_status, scene_warnings, scene_exceeded, alerts) = evaluate_scene_budget(&counts);
        warnings_count += scene_warnings;
        exceeded_count += scene_exceeded;

        scene_reports.push(json!({
            "scene": scene_rel,
            "status": scene_status,
            "counts": {
                "entities": counts.entities,
                "local_lights": counts.local_lights,
                "local_shadow_faces": counts.local_shadow_faces,
                "scripts": counts.scripts,
                "render_views": counts.render_views,
                "post_effects": counts.post_effects,
                "meshes": counts.meshes,
                "sprites": counts.sprites,
                "transparent_materials": counts.transparent_materials,
                "colliders": counts.colliders,
                "particle_emitters": counts.particle_emitters,
                "ui_nodes": counts.ui_nodes,
            },
            "alerts": alerts,
        }));
    }

    let passed = exceeded_count == 0;
    let status = if exceeded_count > 0 {
        "exceeded"
    } else if warnings_count > 0 {
        "warning"
    } else {
        "ok"
    };

    Ok(json!({
        "passed": passed,
        "status": status,
        "scenes_scanned": scenes_scanned,
        "scenes_truncated": scenes_truncated,
        "warnings_count": warnings_count,
        "exceeded_count": exceeded_count,
        "limits": {
            "local_lights": MAX_LOCAL_LIGHTS,
            "local_shadow_faces": MAX_LOCAL_SHADOW_FACES,
            "scripts": MAX_SCRIPT_ENTITIES,
            "render_views": MAX_RENDER_VIEWS,
            "post_effects": MAX_POST_EFFECTS,
        },
        "scenes": scene_reports,
    }))
}

fn count_scene_resources(doc: &Value) -> SceneCounts {
    let mut counts = SceneCounts::default();
    let Some(entities) = doc.get("entities").and_then(Value::as_object) else {
        return counts;
    };
    counts.entities = entities.len();

    for entity in entities.values() {
        let Some(comps) = entity.get("components").and_then(Value::as_object) else {
            continue;
        };

        if let Some(light) = comps.get("engine.light@1") {
            let enabled = light
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if enabled {
                counts.local_lights += 1;
                let casts_shadows = light
                    .get("cast_shadows")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if casts_shadows {
                    let kind = light.get("kind").and_then(Value::as_str).unwrap_or("point");
                    counts.local_shadow_faces += match kind {
                        "spot" => 1,
                        "point" => 6,
                        _ => 0,
                    };
                }
            }
        }

        if comps.contains_key("engine.script@1") {
            counts.scripts += 1;
        }

        if let Some(pipeline) = comps.get("engine.render_pipeline@1") {
            if let Some(views) = pipeline.get("views").and_then(Value::as_array) {
                counts.render_views += views.len();
            }
            if let Some(effects) = pipeline
                .get("post")
                .and_then(|p| p.get("effects"))
                .and_then(Value::as_array)
            {
                counts.post_effects += effects.len();
            }
        }

        if let Some(mat) = comps.get("engine.material@1")
            && mat.get("alpha_mode").and_then(Value::as_str) == Some("blend")
        {
            counts.transparent_materials += 1;
        }

        if comps.contains_key("engine.mesh@1") || comps.contains_key("engine.shape@1") {
            counts.meshes += 1;
        }

        if comps.keys().any(|k| k.contains("sprite")) {
            counts.sprites += 1;
        }

        if comps.contains_key("engine.collider@1") || comps.contains_key("engine.collider2d@1") {
            counts.colliders += 1;
        }

        if comps.keys().any(|k| k.contains("particle_emitter")) {
            counts.particle_emitters += 1;
        }

        if comps.contains_key("engine.ui@1") || comps.contains_key("engine.ui_layout@1") {
            counts.ui_nodes += 1;
        }
    }

    counts
}

fn evaluate_scene_budget(counts: &SceneCounts) -> (&'static str, usize, usize, Vec<Value>) {
    let checks = [
        ("local_lights", counts.local_lights, MAX_LOCAL_LIGHTS),
        (
            "local_shadow_faces",
            counts.local_shadow_faces,
            MAX_LOCAL_SHADOW_FACES,
        ),
        ("scripts", counts.scripts, MAX_SCRIPT_ENTITIES),
        ("render_views", counts.render_views, MAX_RENDER_VIEWS),
        ("post_effects", counts.post_effects, MAX_POST_EFFECTS),
    ];

    let mut warnings = 0usize;
    let mut exceeded = 0usize;
    let mut alerts = Vec::new();

    for (metric, count, limit) in checks {
        if count > limit {
            exceeded += 1;
            alerts.push(json!({
                "metric": metric,
                "count": count,
                "limit": limit,
                "severity": "exceeded",
                "message": format!("{metric} ({count}) exceeds ceiling of {limit}"),
            }));
        } else if count.saturating_mul(100) >= limit.saturating_mul(80) {
            warnings += 1;
            alerts.push(json!({
                "metric": metric,
                "count": count,
                "limit": limit,
                "severity": "warning",
                "message": format!("{metric} ({count}/{limit}) is at or above 80% of ceiling"),
            }));
        }
    }

    let status = if exceeded > 0 {
        "exceeded"
    } else if warnings > 0 {
        "warning"
    } else {
        "ok"
    };
    (status, warnings, exceeded, alerts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

    #[test]
    fn budget_classifies_ok_warning_exceeded_override_and_confinement() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("scenes")).unwrap();
        fs::write(
            root.join("engine.toml"),
            "format_version = 1\nname = \"BudgetFixture\"\nentry_scene = \"scenes/clean.scene.json\"\n",
        )
        .unwrap();

        // 1. Clean scene -> status: "ok", passed: true.
        fs::write(
            root.join("scenes/clean.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "e1": {
                        "label": "Lamp",
                        "components": {
                            "engine.light@1": { "kind": "spot", "cast_shadows": true, "enabled": true },
                            "engine.material@1": { "alpha_mode": "blend" },
                            "engine.mesh@1": {},
                            "engine.collider@1": {},
                            "engine.ui@1": {}
                        }
                    },
                    "e2": {
                        "label": "Pipeline",
                        "components": {
                            "engine.render_pipeline@1": {
                                "views": [{}],
                                "post": { "effects": [{}] }
                            }
                        }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let clean = audit_project_budget(root, Some("scenes/clean.scene.json")).unwrap();
        assert_eq!(clean["passed"], true);
        assert_eq!(clean["status"], "ok");
        assert_eq!(clean["warnings_count"], 0);
        assert_eq!(clean["exceeded_count"], 0);
        let c = &clean["scenes"][0]["counts"];
        assert_eq!(c["entities"], 2);
        assert_eq!(c["local_lights"], 1);
        assert_eq!(c["local_shadow_faces"], 1);
        assert_eq!(c["render_views"], 1);
        assert_eq!(c["post_effects"], 1);
        assert_eq!(c["transparent_materials"], 1);
        assert_eq!(c["meshes"], 1);
        assert_eq!(c["colliders"], 1);
        assert_eq!(c["ui_nodes"], 1);

        // 2. Warning threshold: 13/16 local lights (>= 80% of 16) -> status: "warning", passed: true.
        let mut warn_entities = Map::new();
        for i in 0..13 {
            warn_entities.insert(
                format!("l{i:02}"),
                json!({
                    "label": format!("Light {i}"),
                    "components": {
                        "engine.light@1": { "kind": "point", "cast_shadows": false }
                    }
                }),
            );
        }
        fs::write(
            root.join("scenes/warn.scene.json"),
            serde_json::to_string(&json!({ "schema_version": 1, "entities": warn_entities }))
                .unwrap(),
        )
        .unwrap();

        let warn = audit_project_budget(root, Some("scenes/warn.scene.json")).unwrap();
        assert_eq!(warn["passed"], true);
        assert_eq!(warn["status"], "warning");
        assert_eq!(warn["warnings_count"], 1);
        assert_eq!(warn["exceeded_count"], 0);
        assert_eq!(warn["scenes"][0]["alerts"][0]["metric"], "local_lights");
        assert_eq!(warn["scenes"][0]["alerts"][0]["severity"], "warning");

        // 3. Exceeded threshold: 3 shadow-casting point lights = 18/12 shadow faces -> "exceeded", passed: false.
        let mut bad_entities = Map::new();
        for i in 0..3 {
            bad_entities.insert(
                format!("p{i}"),
                json!({
                    "label": format!("PointShadow {i}"),
                    "components": {
                        "engine.light@1": { "kind": "point", "cast_shadows": true }
                    }
                }),
            );
        }
        fs::write(
            root.join("scenes/exceeded.scene.json"),
            serde_json::to_string(&json!({ "schema_version": 1, "entities": bad_entities }))
                .unwrap(),
        )
        .unwrap();

        let bad = audit_project_budget(root, Some("scenes/exceeded.scene.json")).unwrap();
        assert_eq!(bad["passed"], false);
        assert_eq!(bad["status"], "exceeded");
        assert_eq!(bad["exceeded_count"], 1);
        assert_eq!(
            bad["scenes"][0]["alerts"][0]["metric"],
            "local_shadow_faces"
        );
        assert_eq!(bad["scenes"][0]["alerts"][0]["count"], 18);
        assert_eq!(bad["scenes"][0]["alerts"][0]["limit"], 12);

        // Whole-project scan picks up all 3 scenes and rolls up exceeded + warning.
        let whole = audit_project_budget(root, None).unwrap();
        assert_eq!(whole["scenes_scanned"], 3);
        assert_eq!(whole["passed"], false);
        assert_eq!(whole["status"], "exceeded");
        assert_eq!(whole["warnings_count"], 1);
        assert_eq!(whole["exceeded_count"], 1);

        // Confinement & missing scene rejections.
        assert_eq!(
            audit_project_budget(root, Some("../outside.scene.json"))
                .unwrap_err()
                .code,
            "path_outside_project"
        );
        assert_eq!(
            audit_project_budget(root, Some("scenes/missing.scene.json"))
                .unwrap_err()
                .code,
            "budget_scene_not_found"
        );
        assert_eq!(
            audit_project_budget(root, Some("   ")).unwrap_err().code,
            "invalid_budget_options"
        );
    }

    #[test]
    fn budget_passes_cleanly_on_real_workspace_examples() {
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");

        let citadel =
            audit_project_budget(&workspace_root.join("examples/sky-citadel"), None).unwrap();
        assert_eq!(citadel["passed"], true, "{citadel}");
        assert_eq!(citadel["status"], "ok", "{citadel}");
        assert_eq!(citadel["scenes_scanned"], 1);

        let action =
            audit_project_budget(&workspace_root.join("examples/action-game"), None).unwrap();
        assert_eq!(action["passed"], true, "{action}");
        assert_eq!(action["status"], "ok", "{action}");
        assert_eq!(action["scenes_scanned"], 4);
    }
}
