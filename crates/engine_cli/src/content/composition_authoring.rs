//! Agent-facing prefab inspection and preparation share the persistent operation
//! planner. Preparation records the original source/scene observations; publication
//! checks those observations before its durable decision and never rebuilds them.

use super::composition::{self, LoadedPrefab, PrefabResolver};
use super::{
    PREFAB_INSTANCE, Plan, PrefabInstance, PrefabLink, archive, conflict, parse, prefab_path,
    read_template, regular, scene_guard, scene_plan, template_scene, validate_template, validation,
};
use crate::{
    CliError,
    project::Project,
    store::{SceneStore, catalog_revision, digest, read_bounded},
    transaction::DocumentGuard,
};
use engine_features::{PREFAB_COMPOSITION, PrefabCompositionLink, PrefabSource, prefab_revision};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PrefabObservation {
    validation_catalog: String,
    #[serde(default)]
    source_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    candidate_revision: Option<String>,
    read_guards: BTreeMap<String, DocumentGuard>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inspect {
    source: String,
    #[serde(default)]
    candidate: Option<PrefabSource>,
    #[serde(default)]
    observation: Option<PrefabObservation>,
    #[serde(default)]
    after: Option<String>,
    #[serde(default)]
    field: Option<String>,
    #[serde(default)]
    scene: Option<String>,
    #[serde(default)]
    instance_id: Option<String>,
    #[serde(default)]
    document_revision: Option<String>,
    #[serde(default = "default_limit")]
    limit: usize,
}
fn default_limit() -> usize {
    64
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PrepareAction {
    Source,
    Instantiate,
    Rebase,
    SetParameters,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepare {
    action: PrepareAction,
    source: String,
    observation: PrefabObservation,
    #[serde(default)]
    candidate: Option<PrefabSource>,
    #[serde(default)]
    scene: Option<String>,
    #[serde(default)]
    document_revision: Option<String>,
    #[serde(default)]
    instance: Option<PrefabInstance>,
    #[serde(default)]
    instance_id: Option<String>,
    #[serde(default)]
    parameters: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetParameters {
    request_id: String,
    source: String,
    scene: String,
    expected_revision: String,
    instance_id: String,
    parameters: BTreeMap<String, Value>,
    #[serde(default)]
    observation: Option<PrefabObservation>,
}

pub(super) fn summary(path: &str, loaded: &LoadedPrefab) -> Value {
    json!({"path":path,"id":loaded.source.id,"label":loaded.source.label,
        "revision":loaded.source_revision,"resolved_revision":prefab_revision(&loaded.resolved.template),
        "entity_count":loaded.resolved.template.entities.len(),"template":loaded.source,
        "dependencies":loaded.resolved.dependencies,"parameters":loaded.resolved.parameters})
}

fn observation(
    project: &Project,
    path: &str,
    loaded: &LoadedPrefab,
) -> Result<PrefabObservation, CliError> {
    let full = prefab_path(project, path, true)?;
    let mut guards = loaded.guards.clone();
    let source_revision = if regular(&full, true)? {
        let bytes = read_bounded(&full, engine_model::MAX_JSON_BYTES as u64)?;
        let source = composition::parse_source_bytes(&bytes)?;
        guards.insert(
            path.into(),
            DocumentGuard {
                document_id: source.id.clone(),
                revision: Some(digest(&bytes)),
            },
        );
        Some(engine_features::prefab_source_revision(&source).map_err(crate::runtime_error)?)
    } else {
        guards.insert(
            path.into(),
            DocumentGuard {
                document_id: loaded.source.id.clone(),
                revision: None,
            },
        );
        None
    };
    Ok(PrefabObservation {
        validation_catalog: catalog_revision(),
        source_revision,
        candidate_revision: None,
        read_guards: guards,
    })
}

fn check_observation(
    project: &Project,
    source: Option<&str>,
    observed: &PrefabObservation,
) -> Result<(), CliError> {
    if observed.validation_catalog != catalog_revision() {
        return Err(conflict(
            "Prefab validation catalog changed",
            json!({"expected":observed.validation_catalog,"actual":catalog_revision()}),
        ));
    }
    if observed.read_guards.is_empty() || observed.read_guards.len() > 64 {
        return Err(CliError::new(
            "prefab_limit",
            "Prefab observations need 1..64 exact source guards",
            json!({}),
        ));
    }
    for (path, guard) in &observed.read_guards {
        let full = prefab_path(project, path, true)?;
        let current = if regular(&full, true)? {
            let bytes = read_bounded(&full, engine_model::MAX_JSON_BYTES as u64)?;
            let current_source = composition::parse_source_bytes(&bytes)?;
            if current_source.id != guard.document_id {
                return Err(conflict(
                    "Prefab document identity changed",
                    json!({"path":path}),
                ));
            }
            Some(digest(&bytes))
        } else {
            None
        };
        if current != guard.revision {
            return Err(conflict(
                "Original prefab source observation changed",
                json!({"path":path,"expected":guard.revision,"actual":current}),
            ));
        }
    }
    if let Some(path) = source {
        let full = prefab_path(project, path, true)?;
        let revision = if regular(&full, true)? {
            let source = composition::parse_source_bytes(&read_bounded(
                &full,
                engine_model::MAX_JSON_BYTES as u64,
            )?)?;
            Some(engine_features::prefab_source_revision(&source).map_err(crate::runtime_error)?)
        } else {
            None
        };
        if revision != observed.source_revision {
            return Err(conflict(
                "Original prefab semantic source revision changed",
                json!({"path":path,"expected":observed.source_revision,"actual":revision}),
            ));
        }
    }
    Ok(())
}

fn include_instance_sources(
    project: &Project,
    loaded: &mut LoadedPrefab,
    scene: &Scene,
    instance_id: &str,
) -> Result<(), CliError> {
    let entity = scene
        .entities
        .get(instance_id)
        .ok_or_else(|| missing("instance_id"))?;
    if let Some(value) = entity.components.get(PREFAB_COMPOSITION) {
        let metadata: PrefabCompositionLink = parse(value.clone())?;
        if metadata.root.path != loaded.resolved.root.path {
            return Err(conflict(
                "Instance source differs from requested source",
                json!({}),
            ));
        }
        let previous = composition::load_prefab_revision(
            project,
            &metadata.root.path,
            &metadata.root.revision,
        )?;
        loaded.guards.extend(previous.guards);
    }
    Ok(())
}

fn check_complete_guards(
    actual: &PrefabObservation,
    original: &PrefabObservation,
) -> Result<(), CliError> {
    if original.candidate_revision.is_some()
        && original.candidate_revision != actual.candidate_revision
    {
        return Err(conflict(
            "Original prefab candidate changed",
            json!({"expected":original.candidate_revision,"actual":actual.candidate_revision}),
        ));
    }
    for (path, actual_guard) in &actual.read_guards {
        let Some(original_guard) = original.read_guards.get(path) else {
            return Err(conflict(
                "Prefab preparation requires the complete original dependency observation",
                json!({"missing_path":path}),
            ));
        };
        if original_guard.document_id != actual_guard.document_id
            || original_guard.revision != actual_guard.revision
        {
            return Err(conflict(
                "Prefab dependency observation changed",
                json!({"path":path}),
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_observation(project: &Project, args: &Value) -> Result<(), CliError> {
    if let Some(value) = args.get("observation") {
        let observed: PrefabObservation = parse(value.clone())?;
        check_observation(
            project,
            args.get("source")
                .or_else(|| args.get("path"))
                .and_then(Value::as_str),
            &observed,
        )?;
        let source = args
            .get("source")
            .or_else(|| args.get("path"))
            .and_then(Value::as_str)
            .ok_or_else(|| missing("source"))?;
        let mut loaded = if let Some(candidate) = args.get("template") {
            PrefabResolver::new(project).candidate(source, parse(candidate.clone())?)?
        } else {
            composition::load_prefab(project, source)?
        };
        if let (Some(scene_path), Some(instance_id)) = (
            args.get("scene").and_then(Value::as_str),
            args.get("instance_id").and_then(Value::as_str),
        ) {
            let scene =
                SceneStore::open_for_observation(&project.scene_path(scene_path)?)?.read_scene()?;
            include_instance_sources(project, &mut loaded, &scene.model, instance_id)?;
        }
        let mut actual = observation(project, source, &loaded)?;
        if args.get("template").is_some() {
            actual.candidate_revision = Some(loaded.source_revision.clone());
        }
        check_complete_guards(&actual, &observed)?;
    }
    Ok(())
}

pub(super) fn read_operation(
    project: &Project,
    operation: &str,
    args: Value,
) -> Result<Value, CliError> {
    if let Some(result) = crate::toolchain::dispatch_read_only(
        project.root(),
        "prefab",
        json!({"operation":operation,"arguments":args}),
    ) {
        return result;
    }
    let _guard = project.observation_guard()?;
    if operation == "inspect" {
        let request: Inspect = parse(args)?;
        if request.limit == 0 || request.limit > 128 {
            return Err(CliError::new(
                "prefab_limit",
                "Provenance pages contain 1..128 fields",
                json!({}),
            ));
        }
        if request.after.is_some() && request.observation.is_none() {
            return Err(conflict(
                "Paged prefab inspection requires the original observation",
                json!({}),
            ));
        }
        if let Some(observed) = &request.observation {
            check_observation(project, Some(&request.source), observed)?;
        }
        let mut loaded = if let Some(candidate) = request.candidate.clone() {
            PrefabResolver::new(project).candidate(&request.source, candidate)?
        } else {
            composition::load_prefab(project, &request.source)?
        };
        let mut instance_details = Value::Null;
        let mut effective_entities = None;
        if let Some(scene_path) = &request.scene {
            if request.candidate.is_some() {
                return Err(CliError::new(
                    "invalid_prefab_request",
                    "Instance inspection cannot supply a candidate source",
                    json!({}),
                ));
            }
            let instance_id = request
                .instance_id
                .as_ref()
                .ok_or_else(|| missing("instance_id"))?;
            let store = SceneStore::open_for_observation(&project.scene_path(scene_path)?)?;
            let scene = store.read_scene()?;
            if request
                .document_revision
                .as_ref()
                .is_some_and(|expected| expected != &scene.document_revision)
            {
                return Err(conflict(
                    "Original instance scene revision changed",
                    json!({"actual":scene.document_revision}),
                ));
            }
            if request.after.is_some() && request.document_revision.is_none() {
                return Err(missing("document_revision"));
            }
            let entity = scene
                .model
                .entities
                .get(instance_id)
                .ok_or_else(|| missing("instance_id"))?;
            let link: PrefabLink = parse(
                entity
                    .components
                    .get(PREFAB_INSTANCE)
                    .ok_or_else(|| missing("prefab_link"))?
                    .clone(),
            )?;
            if link.source.as_deref() != Some(request.source.as_str()) {
                return Err(conflict(
                    "Instance source differs from requested source",
                    json!({}),
                ));
            }
            let metadata: Option<PrefabCompositionLink> = entity
                .components
                .get(PREFAB_COMPOSITION)
                .cloned()
                .map(parse)
                .transpose()?;
            let (revision, parameters, overrides) = if let Some(metadata) = metadata {
                (
                    metadata.root.revision,
                    metadata.parameters,
                    metadata.overrides,
                )
            } else {
                (link.template_revision, BTreeMap::new(), link.overrides)
            };
            let current_guards = loaded.guards.clone();
            loaded = composition::load_prefab_revision(project, &request.source, &revision)?;
            loaded.guards.extend(current_guards);
            let instance = PrefabInstance {
                id: instance_id.clone(),
                template_id: link.template_id,
                parent: entity.parent.clone(),
                transform: entity
                    .components
                    .get(engine_model::TRANSFORM)
                    .cloned()
                    .map(parse)
                    .transpose()?
                    .unwrap_or_default(),
                source: Some(request.source.clone()),
                overrides,
            };
            let expanded = engine_features::expand_resolved_prefab(
                &loaded.resolved,
                &instance,
                &parameters,
                &engine_runtime::application_registry().map_err(crate::runtime_error)?,
            )
            .map_err(validation)?;
            effective_entities = Some(expanded.expansion.entities.clone());
            loaded.resolved.provenance = expanded.provenance;
            instance_details = json!({"scene":scene_path,"document_id":scene.document_id,"document_revision":scene.document_revision,
                "instance_id":instance_id,"parameters":parameters,"overrides":instance.overrides,"entity_map":expanded.expansion.entity_map});
        } else if request.instance_id.is_some() || request.document_revision.is_some() {
            return Err(missing("scene"));
        }
        validate_template(project, &loaded.resolved.template)?;
        let mut actual = observation(project, &request.source, &loaded)?;
        if request.candidate.is_some() {
            if request.after.is_some()
                && request
                    .observation
                    .as_ref()
                    .is_none_or(|observation| observation.candidate_revision.is_none())
            {
                return Err(conflict(
                    "Paged candidate inspection requires its original semantic candidate revision",
                    json!({}),
                ));
            }
            actual.candidate_revision = Some(loaded.source_revision.clone());
        }
        if let Some(original) = request.observation {
            check_complete_guards(&actual, &original)?;
        }
        let effective = json!({"entities":effective_entities.as_ref().unwrap_or(&loaded.resolved.template.entities)});
        let mut provenance = Vec::new();
        let mut response_bytes = 0usize;
        let mut truncated = false;
        for (path, origins) in loaded.resolved.provenance.iter().filter(|(path, _)| {
            request.after.as_ref().is_none_or(|after| *path > after)
                && request.field.as_ref().is_none_or(|field| *path == field)
        }) {
            if provenance.len() >= request.limit {
                truncated = true;
                break;
            }
            let value = effective.pointer(path);
            let value_bytes = value
                .map(serde_json::to_vec)
                .transpose()
                .map_err(crate::serialization_error)?
                .map_or(0, |bytes| bytes.len());
            let retained = origins.len().saturating_sub(64);
            let row = json!({"path":path,"origins":&origins[retained..],"origin_count":origins.len(),"origins_truncated":retained > 0,
                "origins_hash":engine_core::canonical_hash(origins).map_err(crate::runtime_error)?,
                "present":value.is_some(),"value":if value_bytes <= 4096 {value.cloned()} else {None},
                "value_bytes":value_bytes,"value_truncated":value_bytes > 4096,
                "value_hash":value.map(engine_core::canonical_hash).transpose().map_err(crate::runtime_error)?});
            let row_bytes = serde_json::to_vec(&row)
                .map_err(crate::serialization_error)?
                .len();
            if response_bytes + row_bytes > 256 * 1024 {
                if provenance.is_empty() {
                    return Err(CliError::new(
                        "prefab_limit",
                        "A provenance row exceeds the 256 KiB response budget",
                        json!({"path":path}),
                    ));
                }
                truncated = true;
                break;
            }
            response_bytes += row_bytes;
            provenance.push(row);
        }
        return Ok(
            json!({"read_only":true,"source":request.source,"source_revision":loaded.source_revision,
            "resolved_revision":prefab_revision(&loaded.resolved.template),"observation":actual,
            "entity_count":loaded.resolved.template.entities.len(),"dependencies":loaded.resolved.dependencies,
            "parameters":loaded.resolved.parameters,"provenance":provenance,"instance":instance_details,
            "page":{"limit":request.limit,"returned":provenance.len(),"total":loaded.resolved.provenance.len(),"truncated":truncated,
                "next_after":if truncated { provenance.last().map(|row| row["path"].clone()) } else { None }}}),
        );
    }
    let request: Prepare = parse(args)?;
    check_observation(project, Some(&request.source), &request.observation)?;
    let mut loaded = match (&request.action, &request.candidate) {
        (PrepareAction::Source, Some(candidate)) => {
            PrefabResolver::new(project).candidate(&request.source, candidate.clone())?
        }
        (PrepareAction::Source, None) => return Err(missing("candidate")),
        (_, Some(_)) => {
            return Err(CliError::new(
                "invalid_prefab_request",
                "Only source preparation accepts a candidate document",
                json!({}),
            ));
        }
        (_, None) => composition::load_prefab(project, &request.source)?,
    };
    validate_template(project, &loaded.resolved.template)?;
    let mut actual = observation(project, &request.source, &loaded)?;
    if request.candidate.is_some() {
        actual.candidate_revision = Some(loaded.source_revision.clone());
    }
    check_complete_guards(&actual, &request.observation)?;
    let (publication_operation, publication, candidate_scene) = match request.action {
        PrepareAction::Source => (
            "put",
            json!({"path":request.source,"expected_revision":request.observation.source_revision,"template":loaded.source,"observation":request.observation}),
            template_scene(&loaded.resolved.template),
        ),
        action => {
            let scene_path = request.scene.as_ref().ok_or_else(|| missing("scene"))?;
            let expected = request
                .document_revision
                .as_ref()
                .ok_or_else(|| missing("document_revision"))?;
            let store = SceneStore::open_for_observation(&project.scene_path(scene_path)?)?;
            let scene = scene_guard(&store, expected)?.model;
            if let Some(instance_id) = &request.instance_id {
                include_instance_sources(project, &mut loaded, &scene, instance_id)?;
                check_complete_guards(
                    &observation(project, &request.source, &loaded)?,
                    &request.observation,
                )?;
            }
            match action {
                PrepareAction::Instantiate => {
                    let mut instance = request.instance.ok_or_else(|| missing("instance"))?;
                    instance.source = Some(request.source.clone());
                    let registry =
                        engine_runtime::application_registry().map_err(crate::runtime_error)?;
                    let expanded =
                        if loaded.source.composition.is_some() || !request.parameters.is_empty() {
                            engine_features::expand_resolved_prefab(
                                &loaded.resolved,
                                &instance,
                                &request.parameters,
                                &registry,
                            )
                            .map_err(validation)?
                            .expansion
                        } else {
                            engine_features::expand_prefab(
                                &loaded.resolved.template,
                                &instance,
                                &registry,
                            )
                            .map_err(validation)?
                        };
                    let mut candidate = scene;
                    for (id, entity) in expanded.entities {
                        if candidate.entities.insert(id.clone(), entity).is_some() {
                            return Err(conflict(
                                "Prefab instance would replace an existing entity",
                                json!({"entity_id":id}),
                            ));
                        }
                    }
                    (
                        "instantiate",
                        json!({"source":request.source,"scene":scene_path,"expected_revision":expected,"instance":instance,"parameters":request.parameters,"observation":request.observation}),
                        candidate,
                    )
                }
                PrepareAction::Rebase => {
                    let instance_id = request
                        .instance_id
                        .as_ref()
                        .ok_or_else(|| missing("instance_id"))?;
                    let candidate = rebase_scene(project, &loaded, &scene, instance_id)?;
                    (
                        "rebase",
                        json!({"source":request.source,"scene":scene_path,"expected_revision":expected,"instance_id":instance_id,"observation":request.observation}),
                        candidate,
                    )
                }
                PrepareAction::SetParameters => {
                    let instance_id = request
                        .instance_id
                        .as_ref()
                        .ok_or_else(|| missing("instance_id"))?;
                    let candidate =
                        update_parameters(&loaded, &scene, instance_id, &request.parameters)?;
                    (
                        "set_parameters",
                        json!({"source":request.source,"scene":scene_path,"expected_revision":expected,"instance_id":instance_id,"parameters":request.parameters,"observation":request.observation}),
                        candidate,
                    )
                }
                PrepareAction::Source => unreachable!(),
            }
        }
    };
    let errors = candidate_scene.validate_with_registry(
        &engine_runtime::application_registry().map_err(crate::runtime_error)?,
    );
    if !errors.is_empty() {
        return Err(validation(errors));
    }
    project.validate_assets(&candidate_scene)?;
    Ok(
        json!({"read_only":true,"executed":false,"gpu_verified":false,"source":request.source,
        "source_revision":loaded.source_revision,"resolved_revision":prefab_revision(&loaded.resolved.template),
        "candidate_scene":candidate_scene,"publication":{"operation":publication_operation,"arguments":publication,"request_id_required":true},
        "preparation_hash":engine_core::canonical_hash(&(publication_operation,&publication,&candidate_scene)).map_err(crate::runtime_error)?,
        "preview":{"kind":"authored_scene","game_startup":false,"runtime_executed":false}}),
    )
}

fn missing(field: &str) -> CliError {
    CliError::new(
        "invalid_prefab_request",
        "Required prefab argument is missing",
        json!({"field":field}),
    )
}

pub(super) fn rebase_scene(
    project: &Project,
    new: &LoadedPrefab,
    scene: &Scene,
    instance_id: &str,
) -> Result<Scene, CliError> {
    let entity = scene
        .entities
        .get(instance_id)
        .ok_or_else(|| missing("instance_id"))?;
    let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
    if let Some(metadata) = entity.components.get(PREFAB_COMPOSITION) {
        let metadata: PrefabCompositionLink = parse(metadata.clone())?;
        if metadata.root.path != new.resolved.root.path {
            return Err(conflict(
                "Rebase source differs from the instance source",
                json!({}),
            ));
        }
        let old = composition::load_prefab_revision(
            project,
            &metadata.root.path,
            &metadata.root.revision,
        )?;
        engine_features::rebase_resolved_prefab(
            &old.resolved,
            &new.resolved,
            scene,
            instance_id,
            &registry,
        )
        .map_err(validation)
    } else {
        let link: PrefabLink = parse(
            entity
                .components
                .get(PREFAB_INSTANCE)
                .ok_or_else(|| missing("prefab_link"))?
                .clone(),
        )?;
        let old = read_template(
            &project
                .root()
                .join(".engine/prefabs")
                .join(format!("{}.json", link.template_revision)),
        )?;
        if prefab_revision(&old) != link.template_revision {
            return Err(CliError::new(
                "prefab_archive_corrupt",
                "Archived template digest mismatch",
                json!({}),
            ));
        }
        if new.source.composition.is_some() {
            let old_source = composition::load_prefab_revision(
                project,
                &new.resolved.root.path,
                &link.template_revision,
            )?;
            engine_features::rebase_resolved_prefab(
                &old_source.resolved,
                &new.resolved,
                scene,
                instance_id,
                &registry,
            )
            .map_err(validation)
        } else {
            engine_features::rebase_prefab(
                &old,
                &new.resolved.template,
                scene,
                instance_id,
                &registry,
            )
            .map_err(validation)
        }
    }
}

fn update_parameters(
    loaded: &LoadedPrefab,
    scene: &Scene,
    instance_id: &str,
    parameters: &BTreeMap<String, Value>,
) -> Result<Scene, CliError> {
    engine_features::update_resolved_prefab_parameters(
        &loaded.resolved,
        scene,
        instance_id,
        parameters,
        &engine_runtime::application_registry().map_err(crate::runtime_error)?,
    )
    .map_err(validation)
}

pub(super) fn parameter_plan(
    project: &Project,
    history: &Path,
    args: Value,
) -> Result<Plan, CliError> {
    let request: SetParameters = parse(args)?;
    let _ = &request.observation;
    let loaded = composition::load_prefab(project, &request.source)?;
    let store = SceneStore::open(&project.scene_path(&request.scene)?)?;
    let scene = scene_guard(&store, &request.expected_revision)?;
    let candidate = update_parameters(
        &loaded,
        &scene.model,
        &request.instance_id,
        &request.parameters,
    )?;
    project.validate_assets(&candidate)?;
    composition::archive_prefab(history, &loaded)?;
    archive(history, &loaded.resolved.template)?;
    scene_plan(
        &request.scene,
        &request.request_id,
        &scene,
        candidate,
        json!({"source":request.source,"root_id":request.instance_id,"parameters":request.parameters,"template_revision":prefab_revision(&loaded.resolved.template)}),
    )
}

pub(super) fn observation_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["validation_catalog","source_revision","read_guards"],"properties":{
        "validation_catalog":{"type":"string","pattern":"^[0-9a-f]{64}$"},
        "source_revision":{"type":["string","null"],"pattern":"^[0-9a-f]{64}$"},
        "candidate_revision":{"type":"string","pattern":"^[0-9a-f]{64}$"},
        "read_guards":{"type":"object","minProperties":1,"maxProperties":64,"additionalProperties":{"type":"object","additionalProperties":false,"required":["document_id","revision"],"properties":{"document_id":{"type":"string","format":"uuid"},"revision":{"type":["string","null"],"pattern":"^[0-9a-f]{64}$"}}}}
    }})
}

pub(super) fn composition_schema(overrides: &Value, transform: &Value) -> Value {
    let id = json!({"type":"string","format":"uuid"});
    let reference = json!({"type":"object","additionalProperties":false,"required":["path","revision"],"properties":{"path":{"type":"string","pattern":"\\.prefab\\.json$"},"revision":{"type":"string","pattern":"^[0-9a-f]{64}$"}}});
    json!({"type":"object","additionalProperties":false,"properties":{
        "base":reference,
        "nested":{"type":"array","maxItems":64,"items":{"type":"object","additionalProperties":false,"required":["id","source"],"properties":{
            "id":id,"source":reference,"parent":{"type":["string","null"],"format":"uuid"},"transform":transform,
            "parameters":{"type":"object","maxProperties":64},"overrides":overrides}}},
        "overrides":overrides,
        "parameters":{"type":"object","maxProperties":64,"additionalProperties":{"type":"object","additionalProperties":false,"required":["kind","default","bindings"],"properties":{
            "kind":{"enum":["boolean","number","integer","string","vec2","vec3","vec4"]},"default":{},"minimum":{"type":"number"},"maximum":{"type":"number"},"choices":{"type":"array","maxItems":64},
            "bindings":{"type":"array","minItems":1,"maxItems":256,"items":{"type":"object","additionalProperties":false,"required":["entity","component","path"],"properties":{"entity":id,"component":{"type":"string"},"path":{"type":"string"}}}}
        }}}
    }})
}

pub(super) fn read_schema(operation: &str, template: &Value, instance: &Value) -> Value {
    let properties = json!({
        "source":{"type":"string","minLength":1},"candidate":template,"observation":observation_schema(),
        "scene":{"type":"string"},"document_revision":{"type":"string","pattern":"^[0-9a-f]{64}$"},
        "instance_id":{"type":"string","format":"uuid"},"after":{"type":"string"},"field":{"type":"string"},
        "limit":{"type":"integer","minimum":1,"maximum":128},"instance":instance,
        "parameters":{"type":"object","maxProperties":64},"action":{"enum":["source","instantiate","rebase","set_parameters"]}
    });
    let allowed: &[&str] = if operation == "inspect" {
        &[
            "source",
            "candidate",
            "observation",
            "scene",
            "document_revision",
            "instance_id",
            "after",
            "field",
            "limit",
        ]
    } else {
        &[
            "source",
            "candidate",
            "observation",
            "scene",
            "document_revision",
            "instance_id",
            "instance",
            "parameters",
            "action",
        ]
    };
    let selected = allowed
        .iter()
        .map(|key| ((*key).into(), properties[*key].clone()))
        .collect::<serde_json::Map<String, Value>>();
    json!({"type":"object","additionalProperties":false,"required":if operation=="inspect" {vec!["source"]} else {vec!["source","observation","action"]},"properties":selected})
}
