//! Zero-compile, bounded, symlink-safe cross-scene entity search
//! backing `kiln find`, MCP `engine_find_entities`, and HTTP `GET /api/find`.

use crate::{CliError, project::confined_path, store::read_bounded};
use serde_json::{Value, json};
use std::{fs, path::Path};

pub const DEFAULT_FIND_LIMIT: usize = 64;
pub const MAX_FIND_LIMIT: usize = 256;

const MAX_SCENE_BYTES: u64 = 16 * 1024 * 1024;

/// Query options for cross-scene entity discovery.
#[derive(Clone, Debug)]
pub struct FindOptions<'a> {
    pub label: Option<&'a str>,
    pub component: Option<&'a str>,
    pub scene: Option<&'a str>,
    pub limit: usize,
}

impl Default for FindOptions<'_> {
    fn default() -> Self {
        Self {
            label: None,
            component: None,
            scene: None,
            limit: DEFAULT_FIND_LIMIT,
        }
    }
}

/// Search authored entities across one confined scene or all discovered project scenes
/// without compiling or booting gameplay code.
pub fn find_project_entities(
    project_root: &Path,
    options: &FindOptions<'_>,
) -> Result<Value, CliError> {
    if options.limit == 0 || options.limit > MAX_FIND_LIMIT {
        return Err(CliError::new(
            "invalid_find_options",
            format!(
                "limit must be between 1 and {MAX_FIND_LIMIT} (got {})",
                options.limit
            ),
            json!({
                "limit": options.limit,
                "min": 1,
                "max": MAX_FIND_LIMIT,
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

    let label_filter = options.label.map(str::trim).filter(|s| !s.is_empty());
    let label_needle = label_filter.map(str::to_lowercase);
    let component_filter = options.component.map(str::trim).filter(|s| !s.is_empty());

    let (scenes, scenes_truncated, explicit_scene) = match options.scene {
        Some(raw_scene) => {
            let trimmed = raw_scene.trim();
            if trimmed.is_empty() {
                return Err(CliError::new(
                    "invalid_find_options",
                    "scene must be a non-empty project-relative path",
                    json!({ "scene": raw_scene }),
                ));
            }
            let candidate = confined_path(&root, trimmed, true)?;
            match fs::metadata(&candidate) {
                Ok(meta) if meta.is_file() => {}
                Ok(_) => {
                    return Err(CliError::new(
                        "find_scene_not_found",
                        format!("Scene path is not a file: {trimmed}"),
                        json!({ "scene": trimmed }),
                    ));
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Err(CliError::new(
                        "find_scene_not_found",
                        format!("Scene file not found: {trimmed}"),
                        json!({ "scene": trimmed }),
                    ));
                }
                Err(err) => return Err(CliError::io(&candidate, err)),
            }
            let _ = confined_path(&root, trimmed, false)?;
            (vec![trimmed.to_owned()], false, Some(trimmed.to_owned()))
        }
        None => {
            let entry_scene = crate::context::read_manifest_entry_scene(&root);
            let (discovered, truncated) =
                crate::context::discover_project_scenes(&root, entry_scene.as_deref());
            (discovered, truncated, None)
        }
    };

    let strict_scene_errors = explicit_scene.is_some();
    let mut scenes_scanned = 0usize;
    let mut total_matches = 0usize;
    let mut matches = Vec::with_capacity(options.limit.min(32));

    for scene_rel in &scenes {
        let confined = match confined_path(&root, scene_rel, false) {
            Ok(path) => path,
            Err(err) if strict_scene_errors => return Err(err),
            Err(_) => continue,
        };
        let bytes = match read_bounded(&confined, MAX_SCENE_BYTES) {
            Ok(bytes) => bytes,
            Err(err) if strict_scene_errors => return Err(err),
            Err(_) => continue,
        };
        let scene: Value = match serde_json::from_slice(&bytes) {
            Ok(val) => val,
            Err(err) if strict_scene_errors => {
                return Err(CliError::new(
                    "invalid_scene_json",
                    err.to_string(),
                    json!({ "scene": scene_rel }),
                ));
            }
            Err(_) => continue,
        };

        scenes_scanned += 1;

        let mut entity_entries: Vec<(&String, &Value)> = scene
            .get("entities")
            .and_then(Value::as_object)
            .map(|map| map.iter().collect())
            .unwrap_or_default();
        entity_entries.sort_by_key(|(id, _)| *id);

        for (id, entity) in entity_entries {
            let mut components: Vec<&str> = entity
                .get("components")
                .and_then(Value::as_object)
                .map(|c| c.keys().map(String::as_str).collect())
                .unwrap_or_default();
            components.sort_unstable();

            if let Some(required_kind) = component_filter
                && !components.contains(&required_kind)
            {
                continue;
            }

            let label = entity.get("label").and_then(Value::as_str);
            if let Some(needle) = label_needle.as_deref() {
                let label_hit = label.is_some_and(|l| l.to_lowercase().contains(needle));
                let id_hit = id.to_lowercase().contains(needle);
                if !label_hit && !id_hit {
                    continue;
                }
            }

            total_matches += 1;
            if matches.len() < options.limit {
                matches.push(json!({
                    "scene": scene_rel,
                    "id": id,
                    "label": label,
                    "components": components,
                }));
            }
        }
    }

    Ok(json!({
        "query": {
            "label": label_filter,
            "component": component_filter,
            "scene": explicit_scene,
            "limit": options.limit,
        },
        "scenes_scanned": scenes_scanned,
        "scenes_truncated": scenes_truncated,
        "total_matches": total_matches,
        "truncated": total_matches > matches.len(),
        "matches": matches,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_filters_by_label_component_and_scene_with_bounds_and_confinement() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("scenes")).unwrap();
        fs::write(
            root.join("engine.toml"),
            "format_version = 1\nname = \"FindFixture\"\nentry_scene = \"scenes/hub.scene.json\"\n",
        )
        .unwrap();
        fs::write(
            root.join("scenes/hub.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "e2": {
                        "label": "Gate Sentinel",
                        "components": { "engine.transform3d@1": {}, "engine.script@1": { "source": "tick();" } }
                    },
                    "e1": {
                        "label": "Hero Spawn",
                        "components": { "engine.transform3d@1": {} }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            root.join("scenes/boss.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "b1": {
                        "label": "Boss Sentinel",
                        "components": { "engine.light@1": {}, "engine.script@1": { "source": "tick();" } }
                    },
                    "b2": {
                        "label": "Altar Pillar",
                        "components": { "engine.shape@1": {} }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        // 1. Unfiltered browse returns all 4 entities across both scenes deterministically.
        let all = find_project_entities(root, &FindOptions::default()).unwrap();
        assert_eq!(all["scenes_scanned"], 2);
        assert_eq!(all["scenes_truncated"], false);
        assert_eq!(all["total_matches"], 4);
        assert_eq!(all["truncated"], false);
        assert_eq!(all["matches"].as_array().unwrap().len(), 4);
        assert_eq!(all["matches"][0]["scene"], "scenes/boss.scene.json");
        assert_eq!(all["matches"][0]["id"], "b1");

        // 2. Case-insensitive label filter across scenes.
        let by_label = find_project_entities(
            root,
            &FindOptions {
                label: Some("  sentinel "),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(by_label["total_matches"], 2);
        assert_eq!(by_label["query"]["label"], "sentinel");
        assert_eq!(by_label["matches"][0]["label"], "Boss Sentinel");
        assert_eq!(by_label["matches"][1]["label"], "Gate Sentinel");

        // 3. Exact component filter + limit truncation.
        let by_comp = find_project_entities(
            root,
            &FindOptions {
                component: Some("engine.script@1"),
                limit: 1,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(by_comp["total_matches"], 2);
        assert_eq!(by_comp["truncated"], true);
        assert_eq!(by_comp["matches"].as_array().unwrap().len(), 1);
        assert_eq!(
            by_comp["matches"][0]["components"],
            json!(["engine.light@1", "engine.script@1"])
        );

        // 4. Combined label + component AND filter + single-scene override.
        let combined = find_project_entities(
            root,
            &FindOptions {
                label: Some("gate"),
                component: Some("engine.script@1"),
                scene: Some("scenes/hub.scene.json"),
                limit: 16,
            },
        )
        .unwrap();
        assert_eq!(combined["scenes_scanned"], 1);
        assert_eq!(combined["total_matches"], 1);
        assert_eq!(combined["matches"][0]["id"], "e2");
        assert_eq!(combined["matches"][0]["scene"], "scenes/hub.scene.json");

        // 5. Validation & confinement checks.
        assert_eq!(
            find_project_entities(
                root,
                &FindOptions {
                    limit: 0,
                    ..Default::default()
                }
            )
            .unwrap_err()
            .code,
            "invalid_find_options"
        );
        assert_eq!(
            find_project_entities(
                root,
                &FindOptions {
                    limit: MAX_FIND_LIMIT + 1,
                    ..Default::default()
                }
            )
            .unwrap_err()
            .code,
            "invalid_find_options"
        );
        assert_eq!(
            find_project_entities(
                root,
                &FindOptions {
                    scene: Some("../outside.scene.json"),
                    ..Default::default()
                }
            )
            .unwrap_err()
            .code,
            "path_outside_project"
        );
        assert_eq!(
            find_project_entities(
                root,
                &FindOptions {
                    scene: Some("scenes/missing.scene.json"),
                    ..Default::default()
                }
            )
            .unwrap_err()
            .code,
            "find_scene_not_found"
        );
        assert_eq!(
            find_project_entities(
                root,
                &FindOptions {
                    scene: Some("   "),
                    ..Default::default()
                }
            )
            .unwrap_err()
            .code,
            "invalid_find_options"
        );
    }

    #[test]
    fn find_scans_real_workspace_examples() {
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");

        let citadel_scripts = find_project_entities(
            &workspace_root.join("examples/sky-citadel"),
            &FindOptions {
                component: Some("engine.script@1"),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(citadel_scripts["scenes_scanned"].as_u64().unwrap() >= 1);
        assert!(citadel_scripts["total_matches"].as_u64().unwrap() >= 1);

        let action_all = find_project_entities(
            &workspace_root.join("examples/action-game"),
            &FindOptions::default(),
        )
        .unwrap();
        assert_eq!(action_all["scenes_scanned"], 4);
        assert_eq!(action_all["scenes_truncated"], false);
        assert!(action_all["total_matches"].as_u64().unwrap() >= 4);
    }
}
