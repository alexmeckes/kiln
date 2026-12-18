//! Zero-compile, bounded, symlink-safe scene built-in component validator
//! backing `kiln validate-scenes`, MCP `engine_validate_scenes`, and Pillar #1
//! of `kiln health`.

use crate::{CliError, project::confined_path, store::read_bounded};
use serde_json::{Value, json};
use std::{fs, path::Path};

const MAX_SCENE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ERRORS_PER_SCENE: usize = 64;

/// Validate all discovered project scenes (or one confined scene) against
/// Kiln's live built-in `ComponentRegistry` without compiling or booting
/// gameplay code. Custom game components (`mygame.*@1`) are skipped cleanly.
pub fn validate_project_scenes(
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

    let (scene_paths, scenes_truncated) = match scene_override {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(CliError::new(
                    "invalid_validate_scenes_options",
                    "scene must be a non-empty project-relative path",
                    json!({ "scene": raw }),
                ));
            }
            let candidate = confined_path(&root, trimmed, true)?;
            match fs::metadata(&candidate) {
                Ok(meta) if meta.is_file() => {}
                Ok(_) => {
                    return Err(CliError::new(
                        "validate_scene_not_found",
                        format!("Scene path is not a file: {trimmed}"),
                        json!({ "scene": trimmed }),
                    ));
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Err(CliError::new(
                        "validate_scene_not_found",
                        format!("Scene file not found: {trimmed}"),
                        json!({ "scene": trimmed }),
                    ));
                }
                Err(err) => return Err(CliError::io(&candidate, err)),
            }
            let _ = confined_path(&root, trimmed, false)?;
            (vec![trimmed.to_owned()], false)
        }
        None => {
            let entry_scene = crate::context::read_manifest_entry_scene(&root);
            crate::context::discover_project_scenes(&root, entry_scene.as_deref())
        }
    };

    let registries = crate::schema::builtin_registries()?;

    let mut total_errors = 0usize;
    let mut builtin_components_checked = 0usize;
    let mut custom_components_skipped = 0usize;
    let mut scene_reports = Vec::with_capacity(scene_paths.len());

    for scene_rel in &scene_paths {
        let mut errors: Vec<Value> = Vec::new();
        let mut scene_error_count = 0usize;
        let mut scene_builtin_checked = 0usize;
        let mut scene_custom_skipped = 0usize;

        let mut push_error = |entity_id: &str,
                              label: Option<&str>,
                              component: Option<&str>,
                              code: &str,
                              msg: String| {
            scene_error_count += 1;
            if errors.len() < MAX_ERRORS_PER_SCENE {
                errors.push(json!({
                    "entity_id": entity_id,
                    "label": label,
                    "component": component,
                    "code": code,
                    "message": msg,
                }));
            }
        };

        let parsed = confined_path(&root, scene_rel, false)
            .and_then(|abs| read_bounded(&abs, MAX_SCENE_BYTES))
            .and_then(|bytes| {
                serde_json::from_slice::<Value>(&bytes)
                    .map_err(|err| CliError::new("invalid_scene_json", err.to_string(), json!({})))
            });

        match parsed {
            Err(err) => {
                push_error("", None, None, &err.code, err.message);
            }
            Ok(doc) => {
                let Some(entities) = doc.get("entities").and_then(Value::as_object) else {
                    push_error(
                        "",
                        None,
                        None,
                        "invalid_scene_structure",
                        "Scene JSON must be an object with an 'entities' object".into(),
                    );
                    total_errors += scene_error_count;
                    scene_reports.push(json!({
                        "scene": scene_rel,
                        "ok": false,
                        "error_count": scene_error_count,
                        "builtin_components_checked": 0,
                        "custom_components_skipped": 0,
                        "errors": errors,
                    }));
                    continue;
                };

                let mut entity_ids: Vec<&String> = entities.keys().collect();
                entity_ids.sort_unstable();

                for entity_id in entity_ids {
                    let entity = &entities[entity_id];
                    let label = entity.get("label").and_then(Value::as_str);
                    let Some(components_val) = entity.get("components") else {
                        continue;
                    };
                    let Some(components) = components_val.as_object() else {
                        push_error(
                            entity_id,
                            label,
                            None,
                            "invalid_entity_components",
                            "Entity 'components' must be a JSON object".into(),
                        );
                        continue;
                    };

                    let mut kinds: Vec<&String> = components.keys().collect();
                    kinds.sort_unstable();

                    for kind in kinds {
                        if !registries.contains(kind) {
                            scene_custom_skipped += 1;
                            continue;
                        }
                        scene_builtin_checked += 1;
                        let payload = &components[kind];
                        for diag in registries.validate_component(kind, payload) {
                            let message = if diag.path.is_empty() {
                                diag.message
                            } else {
                                format!("{} ({})", diag.message, diag.path)
                            };
                            push_error(entity_id, label, Some(kind), &diag.code, message);
                        }
                    }
                }
            }
        }

        total_errors += scene_error_count;
        builtin_components_checked += scene_builtin_checked;
        custom_components_skipped += scene_custom_skipped;

        scene_reports.push(json!({
            "scene": scene_rel,
            "ok": scene_error_count == 0,
            "error_count": scene_error_count,
            "builtin_components_checked": scene_builtin_checked,
            "custom_components_skipped": scene_custom_skipped,
            "errors": errors,
        }));
    }

    let passed = total_errors == 0;
    Ok(json!({
        "passed": passed,
        "status": if passed { "ok" } else { "failed" },
        "scenes_scanned": scene_reports.len(),
        "scenes_truncated": scenes_truncated,
        "total_errors": total_errors,
        "builtin_components_checked": builtin_components_checked,
        "custom_components_skipped": custom_components_skipped,
        "scenes": scene_reports,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::Transform;

    #[test]
    fn validate_scenes_checks_builtins_skips_customs_and_catches_invalid_payloads() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("scenes")).unwrap();
        fs::write(
            root.join("engine.toml"),
            "format_version = 1\nname = \"ValidateDemo\"\nentry_scene = \"scenes/valid.scene.json\"\n",
        )
        .unwrap();

        // 1. Valid scene with built-in components + custom game component -> passes, skips custom.
        let valid_scene = json!({
            "schema_version": 1,
            "id": "e1000000-0000-4000-8000-000000000001",
            "label": "Valid",
            "entities": {
                "e1000000-0000-4000-8000-000000000002": {
                    "label": "Hero",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": json!(Transform::default()),
                        "engine.material@1": {
                            "color": [0.8, 0.4, 0.2],
                            "roughness": 0.4,
                            "metallic": 0.1,
                            "clearcoat": 0.5
                        },
                        "mygame.foo@1": { "arbitrary": [1, 2, 3], "hp": 100 }
                    }
                }
            }
        });
        fs::write(
            root.join("scenes/valid.scene.json"),
            serde_json::to_string_pretty(&valid_scene).unwrap(),
        )
        .unwrap();

        let ok = validate_project_scenes(root, None).unwrap();
        assert_eq!(ok["passed"], true, "{ok}");
        assert_eq!(ok["status"], "ok");
        assert_eq!(ok["scenes_scanned"], 1);
        assert_eq!(ok["total_errors"], 0);
        assert_eq!(ok["builtin_components_checked"], 2);
        assert_eq!(ok["custom_components_skipped"], 1);

        // 2. Scene with out-of-range built-in material + invalid tone_mapping -> fails with exact entity & component.
        let bad_scene = json!({
            "schema_version": 1,
            "id": "e2000000-0000-4000-8000-000000000001",
            "label": "BadBuiltins",
            "entities": {
                "e2000000-0000-4000-8000-000000000002": {
                    "label": "BadCoat",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": json!(Transform::default()),
                        "engine.material@1": {
                            "color": [0.5, 0.5, 0.5],
                            "roughness": 0.5,
                            "metallic": 0.0,
                            "clearcoat": 9.0
                        }
                    }
                },
                "e2000000-0000-4000-8000-000000000003": {
                    "label": "BadPipeline",
                    "parent": null,
                    "components": {
                        "engine.render_pipeline@1": {
                            "tone_mapping": "not_a_real_tonemapper"
                        }
                    }
                }
            }
        });
        fs::write(
            root.join("scenes/bad.scene.json"),
            serde_json::to_string_pretty(&bad_scene).unwrap(),
        )
        .unwrap();

        let bad_only = validate_project_scenes(root, Some("scenes/bad.scene.json")).unwrap();
        assert_eq!(bad_only["passed"], false);
        assert_eq!(bad_only["status"], "failed");
        assert_eq!(bad_only["scenes_scanned"], 1);
        assert!(bad_only["total_errors"].as_u64().unwrap() >= 2);
        let errs = bad_only["scenes"][0]["errors"].as_array().unwrap();
        assert!(errs.iter().any(|e| {
            e["entity_id"] == "e2000000-0000-4000-8000-000000000002"
                && e["label"] == "BadCoat"
                && e["component"] == "engine.material@1"
        }));
        assert!(errs.iter().any(|e| {
            e["entity_id"] == "e2000000-0000-4000-8000-000000000003"
                && e["label"] == "BadPipeline"
                && e["component"] == "engine.render_pipeline@1"
        }));

        // 3. Invalid JSON scene fails cleanly.
        fs::write(root.join("scenes/corrupt.scene.json"), "{ invalid json").unwrap();
        let corrupt = validate_project_scenes(root, Some("scenes/corrupt.scene.json")).unwrap();
        assert_eq!(corrupt["passed"], false);
        assert_eq!(
            corrupt["scenes"][0]["errors"][0]["code"],
            "invalid_scene_json"
        );

        // 4. Path traversal and missing scenes are rejected cleanly.
        assert_eq!(
            validate_project_scenes(root, Some("../outside.scene.json"))
                .unwrap_err()
                .code,
            "path_outside_project"
        );
        assert_eq!(
            validate_project_scenes(root, Some("scenes/missing.scene.json"))
                .unwrap_err()
                .code,
            "validate_scene_not_found"
        );
        assert_eq!(
            validate_project_scenes(root, Some("   ")).unwrap_err().code,
            "invalid_validate_scenes_options"
        );
    }

    #[test]
    fn validate_scenes_passes_cleanly_on_all_five_real_workspace_examples() {
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for example in [
            "examples/sky-citadel",
            "examples/action-game",
            "examples/tactics-game",
            "examples/workshop-game",
            "examples/neon-swarm",
        ] {
            let report = validate_project_scenes(&workspace_root.join(example), None).unwrap();
            assert_eq!(
                report["passed"], true,
                "expected {example} to pass built-in scene validation: {report}"
            );
            assert_eq!(report["status"], "ok", "{example}: {report}");
            assert_eq!(report["total_errors"], 0, "{example}: {report}");
            assert!(
                report["scenes_scanned"].as_u64().unwrap() >= 1,
                "{example}: expected >=1 scanned scene"
            );
            assert!(
                report["builtin_components_checked"].as_u64().unwrap() >= 1,
                "{example}: expected >=1 built-in component checked"
            );
        }
    }
}
