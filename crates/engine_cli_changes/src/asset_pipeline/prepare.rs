//! Detached import construction. Every mutable dependency participates in the
//! preparation hash; only apply installs the immutable blob and journals writes.
use super::{graph, merge, record, types::*};
use crate::{
    CliError,
    asset_format::{asset_format, asset_kind},
    store::{catalog_revision, digest, read_bounded},
    transaction::DocumentGuard,
    wire_value,
};
use engine_cli_core::confined_path;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub struct PreparedImport {
    pub response: Value,
    pub source_bytes: Vec<u8>,
    pub validation_catalog: String,
    pub read_set: BTreeMap<String, DocumentGuard>,
    pub writes: BTreeMap<String, Option<Value>>,
    pub world_roots: Vec<String>,
}

fn error(code: &str, message: &str, details: Value) -> CliError {
    CliError::new(code, message, details)
}

fn recipe_path(
    project: &dyn crate::ChangesHost,
    path: &str,
) -> Result<std::path::PathBuf, CliError> {
    if !path.starts_with("asset-sources/")
        || !path.ends_with(".asset.json")
        || path.len() > 1024
        || path.contains('\\')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(error(
            "asset_recipe_path",
            "Recipes belong in asset-sources/*.asset.json",
            json!({"path":path}),
        ));
    }
    confined_path(project.root(), path, true)
}

pub fn read_record(project: &dyn crate::ChangesHost, path: &str) -> Result<RecipeRecord, CliError> {
    record::parse(&read_bounded(
        &recipe_path(project, path)?,
        engine_model::MAX_JSON_BYTES as u64,
    )?)
}

fn parse_character(bytes: &[u8]) -> Result<engine_assets::CharacterAsset, CliError> {
    engine_assets::CharacterAsset::parse(bytes).map_err(|diagnostics| {
        error(
            "asset_character_invalid",
            "Character source cannot be decoded",
            json!({"diagnostics":diagnostics}),
        )
    })
}

fn generate(
    importer: &Importer,
    binding: &Binding,
    bytes: &[u8],
    id: &str,
) -> Result<Value, CliError> {
    match (importer, binding) {
        (Importer::Copy, Binding::Reference { .. }) => Ok(json!(id)),
        (Importer::Character { clips, autoplay }, Binding::Character { root_id, .. }) => {
            let asset = parse_character(bytes)?;
            wire_value(&crate::character::prepare(
                &asset,
                id,
                root_id,
                None,
                engine_core::Transform::default(),
                clips.clone(),
                autoplay.clone(),
            )?)
        }
        _ => Err(error(
            "asset_recipe_invalid",
            "Importer does not support this binding",
            json!({"binding":binding}),
        )),
    }
}

fn prefab_member(scene: &Scene, id: &str) -> bool {
    scene.entities.iter().any(|(anchor, entity)| {
        entity
            .components
            .get(engine_features::PREFAB_INSTANCE)
            .is_some_and(|value| {
                anchor == id
                    || value
                        .get("entity_map")
                        .and_then(Value::as_object)
                        .is_some_and(|map| map.values().any(|value| value.as_str() == Some(id)))
            })
    })
}

fn targets(binding: &Binding, baseline: &Value) -> Vec<(String, String, String)> {
    match binding {
        Binding::Reference {
            scene,
            entity_id,
            component,
            field,
        } => vec![(
            scene.clone(),
            entity_id.clone(),
            format!("/components/{}{field}", escape(component)),
        )],
        Binding::Character { scene, .. } => baseline
            .as_object()
            .into_iter()
            .flat_map(|entities| entities.keys())
            .map(|id| (scene.clone(), id.clone(), String::new()))
            .collect(),
    }
}
fn overlap(a: &(String, String, String), b: &(String, String, String)) -> bool {
    a.0 == b.0 && a.1 == b.1 && (a.2 == b.2 || a.2.is_empty() || b.2.is_empty())
}
fn escape(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}

pub fn plan(
    project: &dyn crate::ChangesHost,
    request: PreparationRequest,
) -> Result<PreparedImport, CliError> {
    let path = recipe_path(project, &request.path)?;
    let registry = crate::asset_references::application_registry()?;
    let mut graph = graph::observe(project)?;
    if let Some(observation) = &request.query_observation {
        crate::query::require_observation(project, &graph, observation)?;
    }
    let current = if path.exists() {
        Some(read_bounded(&path, engine_model::MAX_JSON_BYTES as u64)?)
    } else {
        None
    };
    let observed_revision = current.as_ref().map(|bytes| digest(bytes));
    if observed_revision != request.expected_revision {
        return Err(error(
            "asset_recipe_conflict",
            "Recipe changed; retain the original observed revision",
            json!({"expected":request.expected_revision,"actual":observed_revision}),
        ));
    }
    let mut recipe = match (current, &request.track) {
        (Some(bytes), None) => record::parse(&bytes)?,
        (None, Some(spec)) => {
            record::validate_spec(spec)?;
            if graph
                .read_set
                .values()
                .any(|guard| guard.document_id == spec.id)
            {
                return Err(error(
                    "asset_recipe_identity",
                    "Recipe UUID already belongs to another document",
                    json!({"id":spec.id}),
                ));
            }
            let old = project.asset_bytes(&spec.asset_id)?;
            let generated = spec
                .bindings
                .iter()
                .map(|binding| generate(&spec.importer, binding, &old, &spec.asset_id))
                .collect::<Result<Vec<_>, _>>()?;
            RecipeRecord {
                format: "engine-asset-recipe".into(),
                version: 1,
                id: spec.id.clone(),
                label: spec.label.clone(),
                source_path: spec.source_path.clone(),
                source_hash: spec.asset_id.clone(),
                asset_id: spec.asset_id.clone(),
                importer: spec.importer.clone(),
                bindings: spec.bindings.clone(),
                generated,
            }
        }
        _ => {
            return Err(error(
                "asset_recipe_invalid",
                "Initial adoption requires track; an existing recipe uses its pinned settings",
                json!({}),
            ));
        }
    };
    record::source_path(&recipe.source_path)?;
    let source = confined_path(project.root(), &recipe.source_path, false)?;
    let bytes = read_bounded(&source, crate::asset_format::MAX_ASSET_BYTES)?;
    let next_id = digest(&bytes);
    if next_id != request.source_hash {
        return Err(error(
            "asset_source_conflict",
            "Source bytes differ from the reviewed digest",
            json!({"expected":request.source_hash,"actual":next_id,"path":recipe.source_path}),
        ));
    }
    let old_bytes = project.asset_bytes(&recipe.asset_id)?;
    let old_format = asset_format(&old_bytes)?.0;
    let new_format = asset_format(&bytes)?.0;
    if asset_kind(old_format) != asset_kind(new_format) {
        return Err(error(
            "asset_kind_changed",
            "Reimport cannot change the asset kind",
            json!({"before":old_format,"after":new_format}),
        ));
    }
    if matches!(recipe.importer, Importer::Copy) && asset_kind(new_format) == "texture" {
        let old = engine_assets::inspect_texture(&old_bytes).map_err(|diagnostics| {
            error(
                "asset_texture_invalid",
                "Original texture is invalid",
                json!({"diagnostics":diagnostics}),
            )
        })?;
        let new = engine_assets::inspect_texture(&bytes).map_err(|diagnostics| {
            error(
                "asset_texture_invalid",
                "New texture is invalid",
                json!({"diagnostics":diagnostics}),
            )
        })?;
        if (old.width, old.height) != (new.width, new.height) {
            return Err(error(
                "asset_texture_layout_changed",
                "Texture reimport preserves atlas dimensions; author layout changes explicitly",
                json!({"before":old,"after":new}),
            ));
        }
    }
    if matches!(recipe.importer, Importer::Character { .. }) && next_id != recipe.asset_id {
        merge::validate_character_compatibility(
            &parse_character(&old_bytes)?,
            &parse_character(&bytes)?,
        )?;
    }
    let mut claimed = Vec::new();
    for (binding, baseline) in recipe.bindings.iter().zip(&recipe.generated) {
        let expected = generate(&recipe.importer, binding, &old_bytes, &recipe.asset_id)?;
        if engine_core::canonical_hash(baseline).map_err(crate::runtime_error)?
            != engine_core::canonical_hash(&expected).map_err(crate::runtime_error)?
        {
            return Err(error(
                "asset_baseline_changed",
                "Stored generated baseline differs from the pinned importer/source; migrate the recipe explicitly",
                json!({"binding":binding}),
            ));
        }
        for target in targets(binding, baseline) {
            if claimed.iter().any(|other| overlap(&target, other)) {
                return Err(error(
                    "asset_ownership_conflict",
                    "Bindings overlap within this recipe",
                    json!({"target":target}),
                ));
            }
            claimed.push(target);
        }
    }
    for relative in graph
        .read_set
        .keys()
        .filter(|path| path.ends_with(".asset.json") && **path != request.path)
    {
        let other = read_record(project, relative)?;
        for (binding, baseline) in other.bindings.iter().zip(&other.generated) {
            for target in targets(binding, baseline) {
                if claimed.iter().any(|ours| overlap(&target, ours)) {
                    return Err(error(
                        "asset_ownership_conflict",
                        "Another recipe owns this authored target",
                        json!({"recipe":relative,"target":target}),
                    ));
                }
            }
        }
    }
    let original_asset = recipe.asset_id.clone();
    let mut conflicts = Vec::new();
    let mut changes = Vec::new();
    let mut scenes = graph.scenes.clone();
    let mut touched = BTreeSet::new();
    for (index, binding) in recipe.bindings.iter().enumerate() {
        let scene = scenes.get_mut(binding.scene()).ok_or_else(|| {
            error(
                "asset_binding_missing",
                "Binding scene was not discovered",
                json!({"binding":binding}),
            )
        })?;
        let base = &recipe.generated[index];
        let incoming = generate(&recipe.importer, binding, &bytes, &next_id)?;
        let local = local_value(&registry, scene, binding, base)?;
        if let Binding::Reference {
            entity_id,
            component,
            ..
        } = binding
            && component == "engine.mesh@1"
        {
            let entity = &scene.entities[entity_id];
            if entity.components.contains_key("engine.skin@1")
                || entity.components[component]
                    .get("node_index")
                    .is_some_and(|value| !value.is_null())
            {
                return Err(error(
                    "asset_character_recipe_required",
                    "Indexed or skinned mesh imports require a character recipe with explicit topology and animation ownership",
                    json!({"binding":binding}),
                ));
            }
        }
        if request.track.is_some() && matches!(binding, Binding::Character { .. }) {
            validate_character_adoption(scene, binding, base, &local)?;
        }
        // Initial copy adoption must match an existing typed reference, not turn
        // an unrelated value into an unexplained permanent local override.
        if request.track.is_some() && matches!(binding, Binding::Reference { .. }) && local != *base
        {
            return Err(error(
                "asset_binding_mismatch",
                "Initial binding does not reference the adopted asset",
                json!({"binding":binding,"actual":local,"expected":base}),
            ));
        }
        let merged = merge::merge(base, &local, &incoming);
        for conflict in merged.conflicts {
            conflicts.push(json!({"binding":index,"scene":binding.scene(),"conflict":conflict}));
        }
        diff(&local, &merged.value, "", &mut changes, index);
        if engine_core::canonical_hash(&local).map_err(crate::runtime_error)?
            != engine_core::canonical_hash(&merged.value).map_err(crate::runtime_error)?
        {
            install_value(scene, binding, &merged.value)?;
            touched.insert(binding.scene().to_owned());
        }
        recipe.generated[index] = incoming;
    }
    recipe.asset_id = next_id.clone();
    recipe.source_hash = next_id.clone();
    let validation_catalog = catalog_revision();
    let mut writes = BTreeMap::new();
    for path in touched {
        writes.insert(path.clone(), Some(wire_value(&scenes[&path])?));
    }
    writes.insert(request.path.clone(), Some(wire_value(&recipe)?));
    graph.read_set.insert(
        request.path.clone(),
        DocumentGuard {
            document_id: recipe.id.clone(),
            revision: request.expected_revision.clone(),
        },
    );
    let validation = if conflicts.is_empty() {
        crate::transaction::validate_import_transaction(
            project,
            &validation_catalog,
            &graph.read_set,
            &writes,
            &graph.world_roots,
            |scene| {
                project.validate_assets_with(scene, &|id| {
                    if id == next_id {
                        Ok(bytes.clone())
                    } else {
                        project.asset_bytes(id)
                    }
                })
            },
        )?
    } else {
        Value::Null
    };
    let runtime_catalog = engine_core::canonical_hash(
        &engine_runtime::application_catalog().map_err(crate::runtime_error)?,
    )
    .map_err(crate::runtime_error)?;
    let preparation_hash = engine_core::canonical_hash(&json!({"version":1,"request":request,
        "inventory_hash":graph.inventory_hash,"read_set":graph.read_set,"validation_catalog":validation_catalog,
        "runtime_catalog":runtime_catalog,"writes":writes,"conflicts":conflicts,"world_roots":graph.world_roots})).map_err(crate::runtime_error)?;
    let dependents: Vec<_> = graph
        .dependencies
        .iter()
        .filter(|dependency| dependency.asset_id == original_asset)
        .collect();
    let documents = writes.iter().map(|(path,value)| {
        let bytes = serde_json::to_vec(value).map_err(crate::serialization_error)?;
        Ok(json!({"path":path,"document_id":graph.read_set[path].document_id,
            "before_revision":graph.read_set[path].revision,"candidate_hash":engine_core::canonical_hash(value).map_err(crate::runtime_error)?,"candidate_bytes":bytes.len()}))
    }).collect::<Result<Vec<_>,CliError>>()?;
    let candidate_documents = if request.include_candidates {
        Some(&writes)
    } else {
        None
    };
    let response = json!({"read_only":true,"ready":conflicts.is_empty(),"preparation_hash":preparation_hash,
        "request":request,"inventory_hash":graph.inventory_hash,"read_set":graph.read_set,
        "validation_catalog":validation_catalog,"runtime_catalog":runtime_catalog,"source_hash":next_id,
        "recipe":record::observation(&recipe,request.include_candidates)?,"documents":documents,"candidate_documents":candidate_documents,"changes":changes,"conflicts":conflicts,
        "dependencies":dependents,"binding_scope":"Only explicit recipe bindings change; other consumers keep their immutable content hash",
        "validated_worlds":validation,"limits":super::limits()});
    if serde_json::to_vec(&response)
        .map_err(crate::serialization_error)?
        .len()
        > super::MAX_REPORT_BYTES
    {
        return Err(error(
            "asset_pipeline_limit",
            "Prepared report exceeds 8 MiB",
            super::limits(),
        ));
    }
    Ok(PreparedImport {
        response,
        source_bytes: bytes,
        validation_catalog,
        read_set: graph.read_set,
        writes,
        world_roots: graph.world_roots,
    })
}

fn local_value(
    registry: &engine_model::ComponentRegistry,
    scene: &Scene,
    binding: &Binding,
    baseline: &Value,
) -> Result<Value, CliError> {
    for (_, id, _) in targets(binding, baseline) {
        if prefab_member(scene, &id) {
            return Err(error(
                "asset_prefab_dependency",
                "Reimport cannot edit linked prefab instances; update their template through prefab operations first",
                json!({"entity_id":id,"binding":binding}),
            ));
        }
    }
    match binding {
        Binding::Reference {
            entity_id,
            component,
            field,
            ..
        } => {
            let entity = scene.entities.get(entity_id).ok_or_else(|| {
                error(
                    "asset_binding_missing",
                    "Binding entity was removed",
                    json!({"binding":binding}),
                )
            })?;
            let references =
                crate::asset_references::entity_references(registry, entity_id, entity)?;
            if !references
                .iter()
                .any(|reference| reference.component == *component && reference.field == *field)
            {
                return Err(error(
                    "asset_binding_unknown",
                    "Binding must name an inspected asset reference declared by the selected application",
                    json!({"binding":binding}),
                ));
            }
            entity
                .components
                .get(component)
                .and_then(|value| value.pointer(field))
                .cloned()
                .ok_or_else(|| {
                    error(
                        "asset_binding_missing",
                        "Binding property was removed",
                        json!({"binding":binding}),
                    )
                })
        }
        Binding::Character { .. } => {
            let mut local = serde_json::Map::new();
            for id in baseline.as_object().unwrap().keys() {
                let entity = scene.entities.get(id).ok_or_else(|| {
                    error(
                        "asset_binding_missing",
                        "Generated character entity was removed",
                        json!({"entity_id":id,"binding":binding}),
                    )
                })?;
                local.insert(id.clone(), wire_value(entity)?);
            }
            Ok(Value::Object(local))
        }
    }
}

fn validate_character_adoption(
    scene: &Scene,
    binding: &Binding,
    base: &Value,
    local: &Value,
) -> Result<(), CliError> {
    let Binding::Character { root_id, .. } = binding else {
        return Ok(());
    };
    for (id, generated) in base.as_object().expect("generated character").iter() {
        let authored = &local[id];
        if id == root_id {
            if !authored["components"]["engine.rig@1"].is_object() {
                return Err(error(
                    "asset_binding_mismatch",
                    "Character owner has no authored rig",
                    json!({"entity_id":id}),
                ));
            }
            continue;
        }
        validate_character_parent(scene, base, id, generated, authored)?;
        // Local labels, transforms, rest values and extra components may be
        // intentional overrides. Structural ownership must already match.
        let identity_paths = [
            "/components/engine.mesh@1",
            "/components/engine.skin@1",
            "/components/engine.joint@1/rig",
            "/components/engine.joint@1/name",
        ];
        for path in identity_paths {
            let expected = generated.pointer(path);
            let actual = authored.pointer(path);
            if engine_core::canonical_hash(&expected).map_err(crate::runtime_error)?
                != engine_core::canonical_hash(&actual).map_err(crate::runtime_error)?
            {
                return Err(error(
                    "asset_binding_mismatch",
                    "Initial character ownership must match the adopted source fragment",
                    json!({"entity_id":id,"path":path,"expected":expected,"actual":actual}),
                ));
            }
        }
    }
    Ok(())
}

fn validate_character_parent(
    scene: &Scene,
    generated_entities: &Value,
    entity_id: &str,
    generated: &Value,
    authored: &Value,
) -> Result<(), CliError> {
    let expected = generated["parent"].as_str();
    let mut parent = authored["parent"].as_str();
    let mut visited = BTreeSet::new();
    // Art-only anchors can adjust feet/orientation without changing imported
    // skeleton identity. They remain local source, outside generated ownership.
    // Stop at the exact expected parent: traversing another imported node would
    // otherwise quietly accept a changed skeleton, even if it reached the rig.
    while parent != expected {
        let Some(id) = parent else {
            break;
        };
        if !visited.insert(id) || generated_entities.get(id).is_some() {
            break;
        }
        let Some(anchor) = scene.entities.get(id) else {
            break;
        };
        if anchor.components.len() != 1 || !anchor.components.contains_key("engine.transform3d@1") {
            break;
        }
        parent = anchor.parent.as_deref();
    }
    if parent != expected {
        return Err(error(
            "asset_binding_mismatch",
            "Imported parents may only be separated by non-imported transform-only art anchors",
            json!({"entity_id":entity_id,"path":"/parent","expected":expected,
                "actual":authored["parent"],"stopped_at":parent}),
        ));
    }
    Ok(())
}

fn install_value(scene: &mut Scene, binding: &Binding, value: &Value) -> Result<(), CliError> {
    match binding {
        Binding::Reference {
            entity_id,
            component,
            field,
            ..
        } => {
            let target = scene
                .entities
                .get_mut(entity_id)
                .and_then(|entity| entity.components.get_mut(component))
                .and_then(|value| value.pointer_mut(field))
                .ok_or_else(|| {
                    error(
                        "asset_binding_missing",
                        "Candidate binding disappeared",
                        json!({"binding":binding}),
                    )
                })?;
            *target = value.clone();
        }
        Binding::Character { .. } => {
            let entities: BTreeMap<String, EntityDef> =
                serde_json::from_value(value.clone()).map_err(crate::serialization_error)?;
            scene.entities.extend(entities);
        }
    }
    Ok(())
}

fn diff(before: &Value, after: &Value, path: &str, result: &mut Vec<Value>, binding: usize) {
    if before == after {
        return;
    }
    if let (Some(a), Some(b)) = (before.as_object(), after.as_object()) {
        for key in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
            match (a.get(key),b.get(key)) {
                (Some(a),Some(b)) => diff(a,b,&format!("{path}/{}",escape(key)),result,binding),
                (a,b) => result.push(json!({"binding":binding,"path":format!("{path}/{}",escape(key)),"before":a,"after":b})),
            }
        }
    } else {
        result.push(json!({"binding":binding,"path":path,"before":before,"after":after}));
    }
}
