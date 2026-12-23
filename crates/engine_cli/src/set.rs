//! Ergonomic single-field scene editor backing `kiln set` and MCP `kiln_set`.
//!
//! Wraps the guarded `Project::inspect` -> `Project::apply` workflow: resolves the
//! target scene (defaulting to `engine.toml`'s `entry_scene`), accepts either an
//! entity UUID or an exact unique entity label, captures the current revision and
//! expected value automatically, commits atomically via `Project::apply` (preserving
//! optimistic concurrency, schema/asset validation, and durable undo journals), and
//! returns a concise before/after diff receipt.

use crate::CliError;
use crate::project::Project;
use crate::store::{ApplyParams, ApplyRequest, AuthoringOperation};
use clap::Args;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Clone, Debug, Args)]
pub struct SetArgs {
    /// Project directory containing `engine.toml` or scene files (defaults to `.`).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    /// Project-relative scene path (defaults to `engine.toml`'s `entry_scene`).
    #[arg(long)]
    pub scene: Option<String>,
    /// Target entity UUID or exact unique entity label.
    #[arg(long)]
    pub entity: String,
    /// Target component kind (for example `engine.transform3d@1`).
    #[arg(long)]
    pub component: String,
    /// Optional RFC 6901 JSON pointer within the component (for example `/translation/0`).
    #[arg(long, allow_hyphen_values = true)]
    pub pointer: Option<String>,
    /// Replacement JSON value (e.g. `5.0`, `-2.5`, `[1,2,3]`, `true`, `'"hero"'`).
    #[arg(long, allow_hyphen_values = true)]
    pub value: String,
    /// Validate guards, schemas, and assets without mutating the scene or journal.
    #[arg(long)]
    pub dry_run: bool,
    /// Emit single-line compact JSON output.
    #[arg(long)]
    pub compact: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SetRequest {
    /// Project-relative scene path. Defaults to `engine.toml`'s `entry_scene` when omitted.
    #[serde(default)]
    pub scene: Option<String>,
    /// Target entity UUID or exact unique entity label.
    pub entity: String,
    /// Target component kind (for example `engine.transform3d@1`).
    pub component: String,
    /// Optional RFC 6901 JSON pointer within the component (for example `/translation/0`).
    /// When omitted or empty, replaces or adds the entire component value.
    #[serde(default)]
    pub pointer: Option<String>,
    /// Replacement JSON value.
    pub value: Value,
    /// Validate guards, schemas, and assets without mutating the scene or journal.
    #[serde(default)]
    pub dry_run: bool,
}

fn resolve_scene_path(project_root: &Path, explicit: Option<&str>) -> Result<String, CliError> {
    if let Some(raw) = explicit {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CliError::new(
                "invalid_set_options",
                "scene must be a non-empty project-relative path",
                json!({ "scene": raw }),
            ));
        }
        return Ok(trimmed.to_owned());
    }

    let manifest_path = project_root.join("engine.toml");
    if manifest_path.is_file() {
        let raw =
            fs::read_to_string(&manifest_path).map_err(|err| CliError::io(&manifest_path, err))?;
        if let Ok(parsed) = toml::from_str::<toml::Value>(&raw)
            && let Some(entry) = parsed.get("entry_scene").and_then(toml::Value::as_str)
            && !entry.trim().is_empty()
        {
            return Ok(entry.trim().to_owned());
        }
    }

    if project_root.join("scene.json").is_file() {
        return Ok("scene.json".to_owned());
    }

    Err(CliError::new(
        "missing_scene",
        "No --scene provided and no entry_scene found in engine.toml",
        json!({
            "hint": "Pass --scene <relative-scene-path> (for example --scene scenes/main.scene.json)."
        }),
    ))
}

fn normalize_pointer(raw: Option<&str>) -> Result<String, CliError> {
    let Some(raw) = raw else {
        return Ok(String::new());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.starts_with('/') {
        Ok(trimmed.to_owned())
    } else {
        Ok(format!("/{trimmed}"))
    }
}

fn resolve_entity<'a>(
    entities: &'a serde_json::Map<String, Value>,
    selector: &str,
) -> Result<(String, &'a Value), CliError> {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        return Err(CliError::new(
            "invalid_set_options",
            "entity must be a non-empty entity UUID or label",
            json!({ "entity": selector }),
        ));
    }

    if let Some(entity) = entities.get(trimmed) {
        return Ok((trimmed.to_owned(), entity));
    }

    let mut label_matches: Vec<(&String, &Value)> = entities
        .iter()
        .filter(|(_, value)| value.get("label").and_then(Value::as_str) == Some(trimmed))
        .collect();
    if label_matches.len() == 1 {
        let (id, entity) = label_matches.remove(0);
        return Ok((id.clone(), entity));
    }
    if label_matches.len() > 1 {
        let matches: Vec<Value> = label_matches
            .into_iter()
            .map(|(id, val)| {
                json!({
                    "id": id,
                    "label": val.get("label").and_then(Value::as_str).unwrap_or("")
                })
            })
            .collect();
        return Err(CliError::new(
            "ambiguous_entity",
            format!("Multiple entities share label '{trimmed}'; specify the entity UUID instead"),
            json!({
                "entity": trimmed,
                "matches": matches,
            }),
        ));
    }

    let mut candidates: Vec<&str> = Vec::with_capacity(entities.len() * 2);
    let mut available: Vec<String> = Vec::with_capacity(entities.len());
    for (id, val) in entities {
        candidates.push(id.as_str());
        if let Some(label) = val.get("label").and_then(Value::as_str)
            && !label.is_empty()
        {
            candidates.push(label);
            available.push(label.to_owned());
        } else {
            available.push(id.clone());
        }
    }
    available.sort();
    available.truncate(16);
    let suggestions = crate::discovery::suggest_names(trimmed, candidates, 5);
    let mut details = json!({
        "entity": trimmed,
        "entity_count": entities.len(),
        "available_entities": available,
    });
    if !suggestions.is_empty() {
        details["suggestions"] = json!(suggestions);
    } else {
        details["hint"] = json!(
            "Pass an entity label or UUID from available_entities, or run 'kiln find' to list all entities."
        );
    }
    Err(CliError::new(
        "entity_not_found",
        format!("Entity '{trimmed}' not found in scene"),
        details,
    ))
}

impl Project {
    /// Ergonomically set a component field (or replace/add a whole component) using
    /// the guarded `inspect` -> `apply` transaction flow.
    pub fn set_field(&self, request: SetRequest) -> Result<Value, CliError> {
        let scene_rel = resolve_scene_path(self.root(), request.scene.as_deref())?;
        let component = request.component.trim().to_owned();
        if component.is_empty() {
            return Err(CliError::new(
                "invalid_set_options",
                "component must be a non-empty component kind (for example 'engine.transform3d@1')",
                json!({ "component": request.component }),
            ));
        }
        let pointer = normalize_pointer(request.pointer.as_deref())?;

        let is_builtin = crate::schema::query_component_schema(Some(&component), None).is_ok();
        let (inspected, builtin_source_fallback) = match self.inspect(&scene_rel) {
            Ok(inspected) => (inspected, false),
            Err(err)
                if is_builtin
                    && matches!(err.code.as_str(), "bindgen_missing" | "build_not_fresh") =>
            {
                (self.inspect_source(&scene_rel)?, true)
            }
            Err(err) => return Err(err),
        };
        let document_id = inspected["document_id"]
            .as_str()
            .ok_or_else(|| {
                CliError::new(
                    "invalid_scene",
                    "Scene inspection did not return document_id",
                    json!({ "scene": scene_rel }),
                )
            })?
            .to_owned();
        let before_revision = inspected["document_revision"]
            .as_str()
            .ok_or_else(|| {
                CliError::new(
                    "invalid_scene",
                    "Scene inspection did not return document_revision",
                    json!({ "scene": scene_rel }),
                )
            })?
            .to_owned();
        let validation_catalog = if builtin_source_fallback {
            Some(crate::store::catalog_revision())
        } else {
            inspected["validation_catalog"].as_str().map(str::to_owned)
        };

        let entities = inspected["scene"]["entities"].as_object().ok_or_else(|| {
            CliError::new(
                "invalid_scene",
                "Inspected scene is missing an entities object",
                json!({ "scene": scene_rel }),
            )
        })?;
        let (entity_id, entity_val) = resolve_entity(entities, &request.entity)?;
        let entity_label = entity_val
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let components = entity_val
            .get("components")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                CliError::new(
                    "invalid_scene",
                    "Entity is missing a components object",
                    json!({ "entity_id": entity_id }),
                )
            })?;

        let (operation_name, before_value, operations) = if pointer.is_empty() {
            if let Some(existing) = components.get(&component) {
                (
                    "component.replace",
                    existing.clone(),
                    vec![
                        AuthoringOperation::ComponentRemove {
                            document_id: document_id.clone(),
                            entity_id: entity_id.clone(),
                            component: component.clone(),
                            expected: existing.clone(),
                        },
                        AuthoringOperation::ComponentAdd {
                            document_id: document_id.clone(),
                            entity_id: entity_id.clone(),
                            component: component.clone(),
                            value: request.value.clone(),
                        },
                    ],
                )
            } else {
                (
                    "component.add",
                    Value::Null,
                    vec![AuthoringOperation::ComponentAdd {
                        document_id: document_id.clone(),
                        entity_id: entity_id.clone(),
                        component: component.clone(),
                        value: request.value.clone(),
                    }],
                )
            }
        } else {
            let Some(comp_val) = components.get(&component) else {
                let present: Vec<&str> = components.keys().map(String::as_str).collect();
                let suggestions =
                    crate::discovery::suggest_names(&component, present.iter().copied(), 5);
                let mut details = json!({
                    "entity_id": entity_id,
                    "component": component,
                    "pointer": pointer,
                    "reason": "component_not_found",
                    "present_components": present,
                });
                if !suggestions.is_empty() {
                    details["suggestions"] = json!(suggestions);
                }
                return Err(CliError::new(
                    "field_not_found",
                    format!("Component '{component}' does not exist on entity '{entity_id}'"),
                    details,
                ));
            };
            let Some(current) = comp_val.pointer(&pointer) else {
                let mut ancestor = pointer.as_str();
                let mut missing_segment = "";
                while comp_val.pointer(ancestor).is_none() {
                    if let Some((parent, seg)) = ancestor.rsplit_once('/') {
                        missing_segment = seg;
                        ancestor = parent;
                    } else {
                        ancestor = "";
                        break;
                    }
                }
                let mut details = json!({
                    "entity_id": entity_id,
                    "component": component,
                    "pointer": pointer,
                    "reason": "pointer_not_found",
                    "ancestor_pointer": ancestor,
                });
                if let Some(ancestor_val) = comp_val.pointer(ancestor) {
                    if let Some(obj) = ancestor_val.as_object() {
                        let keys: Vec<&str> = obj.keys().take(16).map(String::as_str).collect();
                        let suggestions = crate::discovery::suggest_names(
                            missing_segment,
                            obj.keys().map(String::as_str),
                            5,
                        );
                        details["available_keys"] = json!(keys);
                        if !suggestions.is_empty() {
                            details["suggestions"] = json!(suggestions);
                        }
                    } else if let Some(arr) = ancestor_val.as_array() {
                        details["array_length"] = json!(arr.len());
                    }
                }
                return Err(CliError::new(
                    "field_not_found",
                    format!("Pointer '{pointer}' does not exist in component '{component}'"),
                    details,
                ));
            };
            (
                "component.set",
                current.clone(),
                vec![AuthoringOperation::ComponentSet {
                    document_id: document_id.clone(),
                    entity_id: entity_id.clone(),
                    component: component.clone(),
                    pointer: pointer.clone(),
                    expected: current.clone(),
                    value: request.value.clone(),
                }],
            )
        };

        let apply_request = ApplyRequest {
            protocol_version: "1.0".into(),
            request_id: format!("kiln-set-{}", Uuid::new_v4()),
            method: "project.apply".into(),
            params: ApplyParams {
                documents: BTreeMap::from([(document_id, before_revision.clone())]),
                validation_catalog,
                operations,
                dry_run: request.dry_run,
            },
        };

        let receipt = if builtin_source_fallback {
            self.apply_local(&scene_rel, apply_request)?
        } else {
            self.apply(&scene_rel, apply_request)?
        };
        let mut response = json!({
            "scene": scene_rel,
            "entity_id": entity_id,
            "entity_label": entity_label,
            "component": component,
            "pointer": pointer,
            "operation": operation_name,
            "before": before_value,
            "after": request.value,
            "dry_run": request.dry_run,
            "transaction_id": receipt.get("transaction_id").cloned().unwrap_or(Value::Null),
            "before_revision": before_revision,
            "after_revision": receipt.get("after_revision").cloned().unwrap_or(Value::Null),
            "scene_revision": receipt.get("scene_revision").cloned().unwrap_or(Value::Null),
        });
        if builtin_source_fallback {
            response["validation_mode"] = json!("builtin_source");
        }
        Ok(response)
    }
}

/// Parse a CLI `--value` argument as JSON with a clear recovery hint on syntax errors.
pub fn parse_json_value(raw: &str) -> Result<Value, CliError> {
    serde_json::from_str::<Value>(raw).map_err(|err| {
        CliError::new(
            "invalid_set_value",
            format!("--value must be valid JSON: {err}"),
            json!({
                "raw": raw,
                "hint": "Pass valid JSON literals, e.g. 5.0, [1, 2, 3], true, or '\"hero\"' for strings."
            }),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_entity_not_found_includes_available_entities_and_suggestions() {
        let scene = json!({
            "50000000-0000-4000-8000-000000000002": { "label": "Player", "components": {} },
            "50000000-0000-4000-8000-000000000003": { "label": "Goal Crystal", "components": {} }
        });
        let entities = scene.as_object().unwrap();

        let err = resolve_entity(entities, "NoSuchThing").unwrap_err();
        assert_eq!(err.code, "entity_not_found");
        let available = err.details["available_entities"].as_array().unwrap();
        assert_eq!(available, &vec![json!("Goal Crystal"), json!("Player")]);
        assert!(err.details["hint"].as_str().unwrap().contains("kiln find"));

        let typo = resolve_entity(entities, "Goal Crystl").unwrap_err();
        assert_eq!(typo.code, "entity_not_found");
        assert_eq!(
            typo.details["suggestions"]
                .as_array()
                .unwrap()
                .first()
                .and_then(Value::as_str),
            Some("Goal Crystal")
        );
    }
}
