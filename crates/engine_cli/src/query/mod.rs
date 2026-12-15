//! Bounded read-only projections over the complete authored project inventory.
//! Every page rescans original sources under the project observation lock. The
//! cursor binds selection and complete inventory; no persistent index is trusted.
mod ownership;
mod projection;
mod schema;
mod types;
mod validation;

use crate::{
    CliError,
    asset_pipeline::graph::{self, AssetGraph},
    project::Project,
    store::{catalog_revision, digest},
};
use engine_model::{EntityDef, Scene};
pub use schema::{observation_schema, request_schema};
use serde_json::{Value, json};
pub use types::{
    DocumentKind, EntityFilter, EntityPredicate, PredicateOp, ProjectObservation, QueryCursor,
    QueryRequest,
};

pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
pub const MAX_REPORT_BYTES: usize = 64 * 1024;

pub fn limits() -> Value {
    json!({"request_bytes":MAX_REQUEST_BYTES,"report_bytes":MAX_REPORT_BYTES,
        "default_rows":25,"maximum_rows":100,"document_paths":64,"component_filters":16,
        "predicates":16,"fields":32,"pointer_bytes":1024,"graph":graph::limits(),
        "pagination":"deterministic path/entity/component/field order; whole rows only; selection and complete observation pinned by cursor"})
}

fn coverage() -> Value {
    json!({"entities":"all discovered authored scenes and prefab templates, including inactive world members; recipes are guarded provenance without entity rows",
        "asset_references":graph::REFERENCE_COVERAGE,
        "ownership":"explicit prefab source documents and authored prefab links only; no exact value inheritance or arbitrary entity-reference graph inference",
        "runtime":false,"persistent_index":false})
}

pub(crate) fn validate_observation_shape(observation: &ProjectObservation) -> Result<(), CliError> {
    if [
        &observation.project_id,
        &observation.inventory_hash,
        &observation.validation_catalog,
        &observation.runtime_catalog,
    ]
    .into_iter()
    .any(|value| !validation::valid_hash(value))
    {
        return Err(error(
            "invalid_query",
            "Observation identities must be lowercase SHA-256 identifiers",
            json!({}),
        ));
    }
    Ok(())
}

pub(crate) fn observe_identity(
    project: &Project,
    graph: &AssetGraph,
) -> Result<ProjectObservation, CliError> {
    let runtime_catalog = if !engine_runtime::has_application() {
        static BUILTIN_RUNTIME_HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        if let Some(cached) = BUILTIN_RUNTIME_HASH.get() {
            cached.clone()
        } else {
            let catalog =
                engine_runtime::application_catalog_shared().map_err(crate::runtime_error)?;
            let computed = engine_core::canonical_hash(&*catalog).map_err(crate::runtime_error)?;
            BUILTIN_RUNTIME_HASH.get_or_init(|| computed).clone()
        }
    } else {
        let catalog = engine_runtime::application_catalog_shared().map_err(crate::runtime_error)?;
        engine_core::canonical_hash(&*catalog).map_err(crate::runtime_error)?
    };
    Ok(ProjectObservation {
        project_id: digest(project.root().as_os_str().as_encoded_bytes()),
        inventory_hash: graph.inventory_hash.clone(),
        validation_catalog: catalog_revision(),
        runtime_catalog,
    })
}

pub(crate) fn require_observation(
    project: &Project,
    graph: &AssetGraph,
    expected: &ProjectObservation,
) -> Result<(), CliError> {
    validate_observation_shape(expected)?;
    let actual = observe_identity(project, graph)?;
    if expected != &actual {
        return Err(error(
            "stale_query_observation",
            "Authored inventory or selected application changed; repeat the query and reconsider the edit",
            json!({"expected":expected,"actual":actual}),
        ));
    }
    Ok(())
}

impl Project {
    /// Query source documents without building, starting or stepping a runtime.
    pub fn query(&self, request: QueryRequest) -> Result<Value, CliError> {
        request.validate()?;
        // Dispatch precedes locks and registry lookup. Manifest projects must
        // have a current selected application; observation never repairs it.
        if let Some(result) = crate::toolchain::dispatch_read_only(
            self.root(),
            "project_query",
            crate::wire_value(&request)?,
        ) {
            return result;
        }
        let _guard = self.observation_guard()?;
        if let QueryRequest::Entities { filter, .. } = &request {
            let registry = crate::asset_references::application_registry()?;
            for component in &filter.components {
                if !registry.contains(component) {
                    let catalog = registry.catalog();
                    let suggestions = catalog["components"]
                        .as_object()
                        .map(|components| {
                            crate::discovery::suggest_names(
                                component,
                                components.keys().map(String::as_str),
                                5,
                            )
                        })
                        .unwrap_or_default();
                    return Err(error(
                        "invalid_query",
                        "Component filter is not registered by the selected application",
                        json!({
                            "component": component,
                            "suggestions": suggestions,
                            "hint": "Call engine_discover {\"operation\":\"list\",\"kind\":\"component\"} to list registered component types."
                        }),
                    ));
                }
            }
        }
        let include_metadata = match &request {
            QueryRequest::Entities {
                include_metadata, ..
            }
            | QueryRequest::AssetConsumers {
                include_metadata, ..
            }
            | QueryRequest::Guards {
                include_metadata, ..
            } => include_metadata.unwrap_or(true),
        };
        let graph = graph::observe(self)?;
        let observation = observe_identity(self, &graph)?;
        if let QueryRequest::Guards {
            observation: expected,
            ..
        } = &request
        {
            require_observation(self, &graph, expected)?;
            let mut result = projection::envelope(&observation, 0, include_metadata);
            result["read_set"] =
                serde_json::to_value(&graph.read_set).map_err(crate::serialization_error)?;
            result["world_roots"] = json!(graph.world_roots);
            result["validation_catalog"] = json!(observation.validation_catalog);
            return projection::bounded(result);
        }
        let query_hash = validation::selection_hash(&request)?;
        let (limit, cursor) = match &request {
            QueryRequest::Entities { limit, cursor, .. }
            | QueryRequest::AssetConsumers { limit, cursor, .. } => (*limit, cursor.as_ref()),
            QueryRequest::Guards { .. } => unreachable!(),
        };
        let offset = if let Some(cursor) = cursor {
            require_observation(self, &graph, &cursor.observation)?;
            if cursor.query_hash != query_hash {
                return Err(error(
                    "stale_query_cursor",
                    "Cursor belongs to a different query selection",
                    json!({"expected":cursor.query_hash,"actual":query_hash}),
                ));
            }
            cursor.offset
        } else {
            0
        };
        let matches = select(&graph, &request)?;
        if offset > matches.len() {
            return Err(error(
                "stale_query_cursor",
                "Cursor offset is outside the matching result",
                json!({"offset":offset,"matched_count":matches.len()}),
            ));
        }
        let fields = match &request {
            QueryRequest::Entities { fields, .. } => fields.as_slice(),
            _ => &[],
        };
        projection::page(
            &graph,
            &observation,
            &query_hash,
            offset,
            &matches,
            fields,
            limit,
            include_metadata,
        )
    }
}

struct Address<'a> {
    path: &'a str,
    scene: &'a Scene,
    document_kind: DocumentKind,
    entity_id: &'a str,
    entity: &'a EntityDef,
    dependency: Option<&'a graph::AssetDependency>,
}

pub(super) enum EntityPointer<'a> {
    Borrowed(Option<&'a Value>),
    Owned(Option<Value>),
    Fallback,
}

fn unescape_pointer_segment(segment: &str) -> std::borrow::Cow<'_, str> {
    if !segment.contains('~') {
        return std::borrow::Cow::Borrowed(segment);
    }
    std::borrow::Cow::Owned(segment.replace("~1", "/").replace("~0", "~"))
}

pub(super) fn resolve_entity_pointer<'a>(
    entity: &'a EntityDef,
    pointer: &str,
) -> EntityPointer<'a> {
    if pointer == "/label" {
        return EntityPointer::Owned(Some(Value::String(entity.label.clone())));
    }
    if pointer == "/parent" {
        return EntityPointer::Owned(Some(match &entity.parent {
            Some(parent) => Value::String(parent.clone()),
            None => Value::Null,
        }));
    }
    if let Some(rest) = pointer.strip_prefix("/components/") {
        let (raw_comp, sub_pointer) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, ""),
        };
        let comp = unescape_pointer_segment(raw_comp);
        let found = entity
            .components
            .get(comp.as_ref())
            .and_then(|value| value.pointer(sub_pointer));
        return EntityPointer::Borrowed(found);
    }
    if pointer.starts_with("/label/") || pointer.starts_with("/parent/") {
        return EntityPointer::Borrowed(None);
    }
    EntityPointer::Fallback
}

fn select<'a>(graph: &'a AssetGraph, request: &QueryRequest) -> Result<Vec<Address<'a>>, CliError> {
    let mut matches = Vec::new();
    match request {
        QueryRequest::Entities { filter, .. } => {
            let path_set: Option<std::collections::HashSet<&str>> =
                (filter.paths.len() > 4).then(|| filter.paths.iter().map(String::as_str).collect());
            let predicates: Vec<_> = filter
                .predicates
                .iter()
                .map(|predicate| {
                    let expected = predicate
                        .value
                        .as_ref()
                        .map(engine_core::canonical_hash)
                        .transpose()
                        .map_err(crate::runtime_error)?;
                    Ok::<_, CliError>((predicate.path.as_str(), expected))
                })
                .collect::<Result<_, _>>()?;
            for (kind, documents) in [
                (DocumentKind::Scene, &graph.scenes),
                (DocumentKind::Prefab, &graph.prefabs),
            ] {
                if filter
                    .document_kind
                    .is_some_and(|selected| selected != kind)
                {
                    continue;
                }
                for (path, scene) in documents {
                    if !filter.paths.is_empty()
                        && match &path_set {
                            Some(set) => !set.contains(path.as_str()),
                            None => !filter.paths.contains(path),
                        }
                    {
                        continue;
                    }
                    for (entity_id, entity) in &scene.entities {
                        if filter
                            .components
                            .iter()
                            .any(|name| !entity.components.contains_key(name))
                        {
                            continue;
                        }
                        if !predicates.is_empty() {
                            let mut materialized: Option<Value> = None;
                            let mut accepted = true;
                            for (pred_path, expected) in &predicates {
                                let resolved = resolve_entity_pointer(entity, pred_path);
                                let actual_opt = match &resolved {
                                    EntityPointer::Borrowed(opt) => *opt,
                                    EntityPointer::Owned(opt) => opt.as_ref(),
                                    EntityPointer::Fallback => {
                                        let value = match &mut materialized {
                                            Some(v) => v,
                                            None => {
                                                let v = serde_json::to_value(entity)
                                                    .map_err(crate::serialization_error)?;
                                                materialized.insert(v)
                                            }
                                        };
                                        value.pointer(pred_path)
                                    }
                                };
                                let Some(actual) = actual_opt else {
                                    accepted = false;
                                    break;
                                };
                                if let Some(expected) = expected
                                    && &engine_core::canonical_hash(actual)
                                        .map_err(crate::runtime_error)?
                                        != expected
                                {
                                    accepted = false;
                                    break;
                                }
                            }
                            if !accepted {
                                continue;
                            }
                        }
                        matches.push(Address {
                            path,
                            scene,
                            document_kind: kind,
                            entity_id,
                            entity,
                            dependency: None,
                        });
                    }
                }
            }
        }
        QueryRequest::AssetConsumers { asset_id, .. } => {
            for dependency in &graph.dependencies {
                if &dependency.asset_id != asset_id {
                    continue;
                }
                let (kind, scene) = if dependency.document_kind == "prefab" {
                    (DocumentKind::Prefab, &graph.prefabs[&dependency.path])
                } else {
                    (DocumentKind::Scene, &graph.scenes[&dependency.path])
                };
                matches.push(Address {
                    path: &dependency.path,
                    scene,
                    document_kind: kind,
                    entity_id: &dependency.entity_id,
                    entity: &scene.entities[&dependency.entity_id],
                    dependency: Some(dependency),
                });
            }
        }
        QueryRequest::Guards { .. } => unreachable!(),
    }
    matches.sort_by(|left, right| {
        (
            left.path,
            left.entity_id,
            left.dependency.map(|d| (&d.component, &d.field, &d.kind)),
        )
            .cmp(&(
                right.path,
                right.entity_id,
                right.dependency.map(|d| (&d.component, &d.field, &d.kind)),
            ))
    });
    Ok(matches)
}

fn error(code: &str, message: impl Into<String>, details: Value) -> CliError {
    CliError::new(code, message, details)
}

fn limit_error(message: &str) -> CliError {
    error("query_limit", message, limits())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn include_metadata_false_omits_prose_and_unregistered_component_returns_suggestions() {
        let dir = tempfile::tempdir().unwrap();
        let scene_dir = dir.path().join("scenes");
        std::fs::create_dir_all(&scene_dir).unwrap();
        std::fs::write(
            scene_dir.join("main.scene.json"),
            serde_json::to_vec(&json!({
                "schema_version": 1,
                "id": "11111111-1111-4111-8111-111111111111",
                "label": "Main",
                "entities": {}
            }))
            .unwrap(),
        )
        .unwrap();
        let project = Project::open(dir.path()).unwrap();

        let with_meta = QueryRequest::from_json(br#"{"operation":"entities"}"#).unwrap();
        let without_meta =
            QueryRequest::from_json(br#"{"operation":"entities","include_metadata":false}"#)
                .unwrap();
        assert_eq!(
            validation::selection_hash(&with_meta).unwrap(),
            validation::selection_hash(&without_meta).unwrap()
        );
        let full = project.query(with_meta).unwrap();
        assert!(full.get("coverage").is_some());
        assert!(full.get("limits").is_some());
        let slim = project.query(without_meta).unwrap();
        assert!(slim.get("coverage").is_none());
        assert!(slim.get("limits").is_none());

        let bad = QueryRequest::from_json(
            br#"{"operation":"entities","filter":{"components":["engine.transfom3d@1"]}}"#,
        )
        .unwrap();
        let err = project.query(bad).unwrap_err();
        assert_eq!(err.code, "invalid_query");
        let suggestions = err.details["suggestions"].as_array().unwrap();
        assert!(!suggestions.is_empty());
        assert_eq!(suggestions[0], "engine.transform3d@1");
    }

    #[test]
    fn resolve_entity_pointer_matches_serde_value_pointer_for_all_paths() {
        let mut components = std::collections::BTreeMap::new();
        components.insert(
            "engine.transform3d@1".to_owned(),
            json!({"translation": [1.0, 2.0, 3.0], "scale": [1.0, 1.0, 1.0]}),
        );
        components.insert("game/custom~tag@1".to_owned(), json!({"flag": true}));
        let entity = EntityDef {
            label: "Hero".to_owned(),
            parent: Some("11111111-1111-4111-8111-111111111111".to_owned()),
            components,
        };
        let oracle = serde_json::to_value(&entity).unwrap();
        for pointer in [
            "/label",
            "/parent",
            "/label/sub",
            "/parent/sub",
            "/components/engine.transform3d@1",
            "/components/engine.transform3d@1/translation/1",
            "/components/engine.transform3d@1/missing",
            "/components/game~1custom~0tag@1/flag",
            "/components/absent@1",
            "/components",
            "",
        ] {
            let actual = match resolve_entity_pointer(&entity, pointer) {
                EntityPointer::Borrowed(opt) => opt.cloned(),
                EntityPointer::Owned(opt) => opt,
                EntityPointer::Fallback => oracle.pointer(pointer).cloned(),
            };
            assert_eq!(
                actual.as_ref(),
                oracle.pointer(pointer),
                "pointer={pointer}"
            );
        }
    }
}
