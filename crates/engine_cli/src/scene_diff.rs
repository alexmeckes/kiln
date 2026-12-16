//! Deterministic, token-efficient structural diff between two authored scene files.
//!
//! Designed for AI agents and CLI workflows: produces exact summary counters,
//! sorted entity additions/removals/modifications, and bounded RFC 6901 JSON-pointer
//! component changes with large leaf values summarized by byte length + SHA-256 so
//! huge scenes never blow up token budgets.
use crate::{
    CliError,
    project::Project,
    scenario::semantic_equal,
    store::{MAX_DOCUMENT_BYTES, digest, read_bounded},
};
use engine_model::{EntityDef, Scene};
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

/// Default maximum component-level JSON pointer changes retained across a diff.
pub const DEFAULT_MAX_CHANGES: usize = 64;
/// Upper bound for configurable `max_changes`.
pub const MAX_CHANGES_LIMIT: usize = 512;
/// Maximum serialized JSON byte length kept inline for a single leaf `from`/`to` value.
pub const MAX_VALUE_BYTES: usize = 256;
/// Maximum JSON nodes visited across component diffs to guarantee bounded runtime.
pub const MAX_VISITED_NODES: usize = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneDiffOptions {
    pub max_changes: usize,
}

impl Default for SceneDiffOptions {
    fn default() -> Self {
        Self {
            max_changes: DEFAULT_MAX_CHANGES,
        }
    }
}

impl SceneDiffOptions {
    pub fn validate(self) -> Result<Self, CliError> {
        if !(1..=MAX_CHANGES_LIMIT).contains(&self.max_changes) {
            return Err(CliError::new(
                "invalid_scene_diff_options",
                "max_changes must be within 1..=512",
                json!({
                    "max_changes": self.max_changes,
                    "minimum": 1,
                    "maximum": MAX_CHANGES_LIMIT,
                }),
            ));
        }
        Ok(self)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SceneDiffSummary {
    pub added_entities: usize,
    pub removed_entities: usize,
    pub modified_entities: usize,
    pub added_components: usize,
    pub removed_components: usize,
    pub changed_components: usize,
    pub unchanged_entities: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EntitySnapshot {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub components: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FieldChange {
    pub from: Value,
    pub to: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PointerChange {
    pub path: String,
    pub from: Value,
    pub to: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ComponentDiff {
    pub component: String,
    pub changes: Vec<PointerChange>,
    #[serde(skip_serializing_if = "is_false")]
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EntityDiff {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<FieldChange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<FieldChange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub components_added: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub components_removed: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub components_changed: Vec<ComponentDiff>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SceneDiffReport {
    pub summary: SceneDiffSummary,
    pub entities_added: Vec<EntitySnapshot>,
    pub entities_removed: Vec<EntitySnapshot>,
    pub entities_modified: Vec<EntityDiff>,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_path: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn entity_snapshot(id: &str, entity: &EntityDef) -> EntitySnapshot {
    EntitySnapshot {
        id: id.to_owned(),
        label: entity.label.clone(),
        parent: entity.parent.clone(),
        components: entity.components.keys().cloned().collect(),
    }
}

/// Computes a deterministic structural diff between two parsed scenes.
pub fn diff_scenes(
    from: &Scene,
    to: &Scene,
    options: SceneDiffOptions,
) -> Result<SceneDiffReport, CliError> {
    let options = options.validate()?;
    let mut summary = SceneDiffSummary::default();
    let mut entities_added = Vec::new();
    let mut entities_removed = Vec::new();
    let mut entities_modified = Vec::new();
    let mut truncated = false;
    let mut budget = PointerBudget {
        remaining_changes: options.max_changes,
        remaining_nodes: MAX_VISITED_NODES,
    };

    let all_ids: BTreeSet<&str> = from
        .entities
        .keys()
        .chain(to.entities.keys())
        .map(String::as_str)
        .collect();

    for id in all_ids {
        match (from.entities.get(id), to.entities.get(id)) {
            (None, Some(after)) => {
                summary.added_entities += 1;
                entities_added.push(entity_snapshot(id, after));
            }
            (Some(before), None) => {
                summary.removed_entities += 1;
                entities_removed.push(entity_snapshot(id, before));
            }
            (Some(before), Some(after)) => {
                let label = (before.label != after.label).then(|| FieldChange {
                    from: json!(before.label),
                    to: json!(after.label),
                });
                let parent = (before.parent != after.parent).then(|| FieldChange {
                    from: json!(before.parent),
                    to: json!(after.parent),
                });

                let mut components_added = Vec::new();
                let mut components_removed = Vec::new();
                let mut components_changed = Vec::new();

                let comp_keys: BTreeSet<&str> = before
                    .components
                    .keys()
                    .chain(after.components.keys())
                    .map(String::as_str)
                    .collect();

                for key in comp_keys {
                    match (before.components.get(key), after.components.get(key)) {
                        (None, Some(_)) => {
                            summary.added_components += 1;
                            components_added.push(key.to_owned());
                        }
                        (Some(_), None) => {
                            summary.removed_components += 1;
                            components_removed.push(key.to_owned());
                        }
                        (Some(left), Some(right)) => {
                            if !semantic_equal(left, right) {
                                summary.changed_components += 1;
                                let mut changes = Vec::new();
                                let mut comp_truncated = false;
                                collect_pointer_changes(
                                    "",
                                    Some(left),
                                    Some(right),
                                    &mut budget,
                                    &mut changes,
                                    &mut comp_truncated,
                                );
                                if comp_truncated {
                                    truncated = true;
                                }
                                components_changed.push(ComponentDiff {
                                    component: key.to_owned(),
                                    changes,
                                    truncated: comp_truncated,
                                });
                            }
                        }
                        (None, None) => {}
                    }
                }

                let changed = label.is_some()
                    || parent.is_some()
                    || !components_added.is_empty()
                    || !components_removed.is_empty()
                    || !components_changed.is_empty();
                if changed {
                    summary.modified_entities += 1;
                    entities_modified.push(EntityDiff {
                        id: id.to_owned(),
                        label,
                        parent,
                        components_added,
                        components_removed,
                        components_changed,
                    });
                } else {
                    summary.unchanged_entities += 1;
                }
            }
            (None, None) => {}
        }
    }

    Ok(SceneDiffReport {
        summary,
        entities_added,
        entities_removed,
        entities_modified,
        truncated,
        from_path: None,
        to_path: None,
    })
}

/// Loads two scene files with bounded reads and returns their serialized structural diff.
pub fn diff_files(from: &Path, to: &Path, options: SceneDiffOptions) -> Result<Value, CliError> {
    let options = options.validate()?;
    let from_scene = load_scene_file(from)?;
    let to_scene = load_scene_file(to)?;
    let mut report = diff_scenes(&from_scene, &to_scene, options)?;
    report.from_path = Some(from.display().to_string());
    report.to_path = Some(to.display().to_string());
    serde_json::to_value(report).map_err(crate::serialization_error)
}

/// Computes a structural diff between two project-confined scene paths.
pub fn diff_project_scenes(
    project: &Project,
    from: &str,
    to: &str,
    options: SceneDiffOptions,
) -> Result<Value, CliError> {
    let options = options.validate()?;
    let from_abs = project.scene_path(from)?;
    let to_abs = project.scene_path(to)?;
    let from_scene = load_scene_file(&from_abs)?;
    let to_scene = load_scene_file(&to_abs)?;
    let mut report = diff_scenes(&from_scene, &to_scene, options)?;
    report.from_path = Some(from.to_owned());
    report.to_path = Some(to.to_owned());
    serde_json::to_value(report).map_err(crate::serialization_error)
}

fn load_scene_file(path: &Path) -> Result<Scene, CliError> {
    let bytes = read_bounded(path, MAX_DOCUMENT_BYTES)?;
    let text = std::str::from_utf8(&bytes).map_err(|error| {
        CliError::new(
            "invalid_scene",
            format!("Scene file is not valid UTF-8: {error}"),
            json!({ "path": path }),
        )
    })?;
    let value = engine_model::parse_unique_json(text, MAX_DOCUMENT_BYTES as usize)
        .map_err(|message| CliError::new("invalid_scene", message, json!({ "path": path })))?;
    serde_json::from_value::<Scene>(value).map_err(|error| {
        CliError::new(
            "invalid_scene",
            format!("Failed to parse scene document: {error}"),
            json!({ "path": path }),
        )
    })
}

struct PointerBudget {
    remaining_changes: usize,
    remaining_nodes: usize,
}

fn collect_pointer_changes(
    path: &str,
    before: Option<&Value>,
    after: Option<&Value>,
    budget: &mut PointerBudget,
    out: &mut Vec<PointerChange>,
    truncated: &mut bool,
) {
    if budget.remaining_nodes == 0 {
        *truncated = true;
        return;
    }
    budget.remaining_nodes -= 1;

    match (before, after) {
        (Some(a), Some(b)) if semantic_equal(a, b) => {}
        (Some(Value::Object(a)), Some(Value::Object(b))) => {
            let keys: BTreeSet<&str> = a.keys().chain(b.keys()).map(String::as_str).collect();
            for key in keys {
                let child_path = format!("{path}/{}", escape_pointer_segment(key));
                collect_pointer_changes(
                    &child_path,
                    a.get(key),
                    b.get(key),
                    budget,
                    out,
                    truncated,
                );
                if *truncated {
                    return;
                }
            }
        }
        (Some(Value::Array(a)), Some(Value::Array(b))) => {
            let len = a.len().max(b.len());
            for idx in 0..len {
                let child_path = format!("{path}/{idx}");
                collect_pointer_changes(
                    &child_path,
                    a.get(idx),
                    b.get(idx),
                    budget,
                    out,
                    truncated,
                );
                if *truncated {
                    return;
                }
            }
        }
        (left, right) => {
            if budget.remaining_changes == 0 {
                *truncated = true;
                return;
            }
            budget.remaining_changes -= 1;
            out.push(PointerChange {
                path: path.to_owned(),
                from: left.map(compact_value).unwrap_or(Value::Null),
                to: right.map(compact_value).unwrap_or(Value::Null),
            });
        }
    }
}

fn escape_pointer_segment(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

fn compact_value(value: &Value) -> Value {
    match serde_json::to_vec(value) {
        Ok(bytes) if bytes.len() <= MAX_VALUE_BYTES => value.clone(),
        Ok(bytes) => json!({
            "omitted": true,
            "bytes": bytes.len(),
            "sha256": digest(&bytes),
        }),
        Err(_) => json!({ "omitted": true }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Command};
    use clap::Parser;
    use std::fs;

    const E1: &str = "11111111-1111-4111-8111-111111111111";
    const E2: &str = "22222222-2222-4222-8222-222222222222";
    const E3: &str = "33333333-3333-4333-8333-333333333333";
    const E4: &str = "44444444-4444-4444-8444-444444444444";

    fn scene_value(entities: Value) -> Value {
        json!({
            "schema_version": 1,
            "id": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "label": "Test Scene",
            "entities": entities,
        })
    }

    #[test]
    fn diff_scenes_reports_added_removed_modified_and_unchanged_entities_deterministically() {
        let from: Scene = serde_json::from_value(scene_value(json!({
            E1: {
                "label": "player",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {"translation": [1.0, 2.0, 3.0], "scale": [1, 1, 1]},
                    "game.health@1": {"hp": 100}
                }
            },
            E2: {
                "label": "unchanged",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {"translation": [0, 0, 0]}
                }
            },
            E3: {
                "label": "removed_prop",
                "parent": E1,
                "components": {
                    "engine.transform3d@1": {"translation": [5.0, 0.0, 0.0]}
                }
            }
        })))
        .unwrap();

        let to: Scene = serde_json::from_value(scene_value(json!({
            E1: {
                "label": "hero",
                "parent": E2,
                "components": {
                    // 1.0 vs 1 is semantically equal; only translation[0] changed.
                    "engine.transform3d@1": {"translation": [4.5, 2.0, 3.0], "scale": [1.0, 1.0, 1.0]},
                    "game.shield@1": {"value": 50}
                }
            },
            E2: {
                "label": "unchanged",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {"translation": [0.0, 0.0, 0.0]}
                }
            },
            E4: {
                "label": "new_enemy",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {"translation": [9.0, 0.0, 0.0]}
                }
            }
        })))
        .unwrap();

        let report = diff_scenes(&from, &to, SceneDiffOptions::default()).unwrap();
        assert!(!report.truncated);
        assert_eq!(
            report.summary,
            SceneDiffSummary {
                added_entities: 1,
                removed_entities: 1,
                modified_entities: 1,
                added_components: 1,
                removed_components: 1,
                changed_components: 1,
                unchanged_entities: 1,
            }
        );
        assert_eq!(report.entities_added.len(), 1);
        assert_eq!(report.entities_added[0].id, E4);
        assert_eq!(report.entities_removed.len(), 1);
        assert_eq!(report.entities_removed[0].id, E3);

        let modified = &report.entities_modified[0];
        assert_eq!(modified.id, E1);
        assert_eq!(
            modified.label,
            Some(FieldChange {
                from: json!("player"),
                to: json!("hero")
            })
        );
        assert_eq!(
            modified.parent,
            Some(FieldChange {
                from: Value::Null,
                to: json!(E2)
            })
        );
        assert_eq!(modified.components_added, vec!["game.shield@1"]);
        assert_eq!(modified.components_removed, vec!["game.health@1"]);
        assert_eq!(modified.components_changed.len(), 1);
        let comp = &modified.components_changed[0];
        assert_eq!(comp.component, "engine.transform3d@1");
        assert!(!comp.truncated);
        assert_eq!(
            comp.changes,
            vec![PointerChange {
                path: "/translation/0".into(),
                from: json!(1.0),
                to: json!(4.5),
            }]
        );
    }

    #[test]
    fn diff_scenes_bounds_pointer_changes_and_summarizes_large_leaf_values() {
        let huge_a = "A".repeat(400);
        let huge_b = "B".repeat(400);
        let from: Scene = serde_json::from_value(scene_value(json!({
            E1: {
                "label": "blob",
                "parent": null,
                "components": {
                    "game.data@1": {"a/b": 1, "b~c": 2, "payload": huge_a}
                }
            }
        })))
        .unwrap();
        let to: Scene = serde_json::from_value(scene_value(json!({
            E1: {
                "label": "blob",
                "parent": null,
                "components": {
                    "game.data@1": {"a/b": 10, "b~c": 20, "payload": huge_b}
                }
            }
        })))
        .unwrap();

        // Tight max_changes = 2 truncates cleanly and escapes RFC 6901 pointer segments.
        let truncated_report =
            diff_scenes(&from, &to, SceneDiffOptions { max_changes: 2 }).unwrap();
        assert!(truncated_report.truncated);
        let comp = &truncated_report.entities_modified[0].components_changed[0];
        assert!(comp.truncated);
        assert_eq!(comp.changes.len(), 2);
        assert_eq!(comp.changes[0].path, "/a~1b");
        assert_eq!(comp.changes[1].path, "/b~0c");

        // Full limit summarizes oversized leaf strings instead of dumping 400 bytes inline.
        let full_report = diff_scenes(&from, &to, SceneDiffOptions { max_changes: 10 }).unwrap();
        assert!(!full_report.truncated);
        let payload_change = &full_report.entities_modified[0].components_changed[0].changes[2];
        assert_eq!(payload_change.path, "/payload");
        assert_eq!(payload_change.from["omitted"], json!(true));
        assert_eq!(payload_change.to["omitted"], json!(true));
        assert!(!payload_change.from.to_string().contains(&huge_a));

        assert_eq!(
            diff_scenes(&from, &to, SceneDiffOptions { max_changes: 0 })
                .unwrap_err()
                .code,
            "invalid_scene_diff_options"
        );
        assert_eq!(
            diff_scenes(&from, &to, SceneDiffOptions { max_changes: 513 })
                .unwrap_err()
                .code,
            "invalid_scene_diff_options"
        );
    }

    #[test]
    fn cli_scene_diff_parses_and_executes_against_scene_files() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.scene.json");
        let b = dir.path().join("b.scene.json");
        fs::write(
            &a,
            serde_json::to_vec_pretty(&scene_value(json!({
                E1: {"label": "hero", "parent": null, "components": {"engine.transform3d@1": {"translation": [0.0, 0.0, 0.0]}}}
            })))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            &b,
            serde_json::to_vec_pretty(&scene_value(json!({
                E1: {"label": "hero", "parent": null, "components": {"engine.transform3d@1": {"translation": [2.0, 0.0, 0.0]}}}
            })))
            .unwrap(),
        )
        .unwrap();

        let cli = Cli::try_parse_from([
            "engine",
            "scene-diff",
            "--from",
            a.to_str().unwrap(),
            "--to",
            b.to_str().unwrap(),
            "--max-changes",
            "16",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Command::SceneDiff {
                max_changes: 16,
                ..
            }
        ));
        let value = crate::execute(cli).unwrap();
        assert_eq!(value["summary"]["modified_entities"], 1);
        assert_eq!(value["summary"]["changed_components"], 1);
        assert_eq!(
            value["entities_modified"][0]["components_changed"][0]["changes"][0]["path"],
            "/translation/0"
        );
    }
}
