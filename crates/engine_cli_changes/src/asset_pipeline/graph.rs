//! A conservative, read-only inventory of authored asset consumers.
//!
//! Every supported document participates in the inventory, including unrelated
//! scenes. Repeating the scan before publication detects new consumers that were
//! absent from the original read set. Immutable blobs and generated/exported
//! copies are not authored documents and do not participate in this inventory.
use crate::{
    CliError,
    store::{SceneStore, digest, read_bounded},
    transaction::{DocumentGuard, MAX_DOCUMENTS, MAX_SOURCE_BYTES},
};
use engine_cli_core::{confined_path, is_scene_path, relative_string};
use engine_features::{PREFAB_INSTANCE, PrefabLink, PrefabSource, prefab_source_revision};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

const MAX_ENTRIES: usize = 10_000;
const MAX_DEPENDENCIES: usize = 10_000;

pub const REFERENCE_COVERAGE: &str = "selected-application declared component asset fields in all discovered scenes and prefab templates, including optional and collection paths; undeclared code/resource assets are outside this contract; recipe records are guarded provenance, not runtime consumers";

#[derive(Debug, Serialize)]
pub struct AssetDependency {
    pub asset_id: String,
    pub path: String,
    pub document_id: String,
    pub entity_id: String,
    pub component: String,
    /// JSON pointer relative to the component, matching asset admission/export.
    pub field: String,
    pub kind: String,
    pub prefab_linked: bool,
    pub document_kind: String,
}

#[derive(Debug)]
pub struct AssetGraph {
    pub inventory_hash: String,
    pub read_set: BTreeMap<String, DocumentGuard>,
    pub scenes: BTreeMap<String, Scene>,
    /// Effective source projections include inherited and nested entities. The
    /// source document itself remains available separately for provenance.
    pub prefabs: BTreeMap<String, Scene>,
    pub prefab_sources: BTreeMap<String, PrefabSource>,
    pub dependencies: Vec<AssetDependency>,
    pub world_roots: Vec<String>,
}

pub fn limits() -> Value {
    json!({
        "documents":MAX_DOCUMENTS,
        "directory_entries":MAX_ENTRIES,
        "dependencies":MAX_DEPENDENCIES,
        "source_bytes":MAX_SOURCE_BYTES,
        "directory_depth":32,
        "path_bytes":1024,
        "reference_coverage":REFERENCE_COVERAGE
    })
}

pub fn observe(project: &dyn crate::ChangesHost) -> Result<AssetGraph, CliError> {
    let _guard = project.observation_guard()?;
    let registry = crate::asset_references::application_registry()?;
    let mut paths = Vec::new();
    let mut entries = 0;
    collect_documents(project, project.root(), 0, &mut entries, &mut paths)?;
    paths.sort();

    let mut graph = AssetGraph {
        inventory_hash: String::new(),
        read_set: BTreeMap::new(),
        scenes: BTreeMap::new(),
        prefabs: BTreeMap::new(),
        prefab_sources: BTreeMap::new(),
        dependencies: Vec::new(),
        world_roots: Vec::new(),
    };
    let mut total_bytes = 0;
    let mut identities = BTreeMap::new();
    let mut canonical_names = BTreeMap::new();
    #[cfg(unix)]
    let mut physical_files = BTreeMap::new();

    for relative in paths {
        if let Some(other) = canonical_names.insert(relative.to_lowercase(), relative.clone()) {
            return Err(invalid(
                "asset_inventory_alias",
                "Authored document paths must be distinct ignoring case",
                json!({"path":relative,"other_path":other}),
            ));
        }
        let path = confined_path(project.root(), &relative, false)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = fs::metadata(&path).map_err(|error| CliError::io(&path, error))?;
            if let Some(other) =
                physical_files.insert((metadata.dev(), metadata.ino()), relative.clone())
            {
                return Err(invalid(
                    "asset_inventory_alias",
                    "Authored documents cannot be hard-link aliases",
                    json!({"path":relative,"other_path":other}),
                ));
            }
        }
        let (id, revision, scene, document_kind, bytes) = if is_scene_path(&path) {
            // Per-scene pending decisions are also refused. Opening a normal
            // SceneStore here would silently recover while reporting observation.
            let (loaded, bytes) = SceneStore::open_for_observation(&path)
                .and_then(|store| store.read_scene_model_len())
                .map_err(|error| document_error(&relative, error))?;
            (
                loaded.document_id,
                loaded.document_revision,
                Some(loaded.model),
                "scene",
                bytes,
            )
        } else {
            let bytes = read_bounded(&path, engine_model::MAX_JSON_BYTES as u64)?;
            let revision = digest(&bytes);
            if relative.ends_with(".prefab.json") {
                let source = crate::content::composition::parse_source_bytes(&bytes)
                    .map_err(|error| document_error(&relative, error))?;
                let id = source.id.clone();
                graph.prefab_sources.insert(relative.clone(), source);
                (id, revision, None, "prefab", bytes.len())
            } else {
                let id = super::validate_record_bytes(&bytes)
                    .map_err(|error| document_error(&relative, error))?;
                (id, revision, None, "recipe", bytes.len())
            }
        };
        total_bytes += bytes;
        if total_bytes > MAX_SOURCE_BYTES {
            return Err(invalid(
                "asset_inventory_limit",
                "Observed authored documents exceed 64 MiB",
                limits(),
            ));
        }
        if let Some(other) = identities.insert(id.clone(), relative.clone()) {
            return Err(invalid(
                "document_identity_conflict",
                "Authored documents must have distinct UUIDs",
                json!({"path":relative,"other_path":other,"document_id":id}),
            ));
        }
        if let Some(scene) = scene {
            append_dependencies(
                &registry,
                &relative,
                document_kind,
                &scene,
                &mut graph.dependencies,
            )?;
            if crate::world::has_world(&scene) {
                graph.world_roots.push(relative.clone());
            }
            graph.scenes.insert(relative.clone(), scene);
        }
        graph.read_set.insert(
            relative,
            DocumentGuard {
                document_id: id,
                revision: Some(revision),
            },
        );
    }
    // Resolve only after observing all live documents. Immutable dependency pins
    // may select historical sources, but every live path still participates in
    // the inventory guard. Re-reading a changed file cannot silently mix epochs.
    let mut resolver = crate::content::composition::PrefabResolver::new(project);
    for (path, source) in &graph.prefab_sources {
        let loaded = resolver
            .current(path)
            .map_err(|error| document_error(path, error))?;
        for (dependency, guard) in &loaded.guards {
            if guard.revision.is_none() && !graph.read_set.contains_key(dependency) {
                if graph.read_set.len() >= MAX_DOCUMENTS {
                    return Err(invalid(
                        "asset_inventory_limit",
                        "Prefab dependency guards exceed 64 documents",
                        limits(),
                    ));
                }
                graph.read_set.insert(dependency.clone(), guard.clone());
            }
        }
        let source_revision = prefab_source_revision(source).map_err(crate::runtime_error)?;
        if loaded.source_revision != source_revision
            || loaded.guards.iter().any(|(dependency, guard)| {
                graph.read_set.get(dependency).is_none_or(|observed| {
                    observed.document_id != guard.document_id || observed.revision != guard.revision
                })
            })
        {
            return Err(invalid(
                "asset_inventory_changed",
                "Prefab dependencies changed during observation; observe again",
                json!({"path":path}),
            ));
        }
        let template = loaded.resolved.template;
        let scene = Scene {
            schema_version: template.schema_version,
            id: template.id,
            label: template.label,
            entities: template.entities,
        };
        append_dependencies(&registry, path, "prefab", &scene, &mut graph.dependencies)?;
        graph.prefabs.insert(path.clone(), scene);
    }
    check_world_members(&graph)?;
    graph.inventory_hash =
        engine_core::canonical_hash(&graph.read_set).map_err(crate::runtime_error)?;
    Ok(graph)
}

fn invalid(code: &str, message: &str, details: Value) -> CliError {
    CliError::new(code, message, details)
}

/// Keep parser/validator failures useful without copying an unbounded diagnostic
/// list into a graph response. The document can be inspected for full diagnostics.
fn document_error(path: &str, cause: CliError) -> CliError {
    if cause.code == "pending_recovery" {
        return invalid(
            "pending_recovery",
            "Read-only asset inventory requires recovery of the pending scene transaction",
            json!({"path":path}),
        );
    }
    let diagnostics: Vec<_> = cause.details.get("diagnostics")
        .and_then(Value::as_array)
        .into_iter().flatten().take(8)
        .map(|diagnostic| json!({
            "code":diagnostic["code"].as_str().unwrap_or("validation_failed").chars().take(128).collect::<String>(),
            "path":diagnostic["path"].as_str().unwrap_or("").chars().take(1024).collect::<String>(),
            "message":diagnostic["message"].as_str().unwrap_or("").chars().take(1024).collect::<String>()
        })).collect();
    invalid(
        "asset_inventory_invalid_document",
        "Asset inventory requires valid authored documents",
        json!({"path":path,"cause_code":cause.code.chars().take(128).collect::<String>(),
            "cause_message":cause.message.chars().take(1024).collect::<String>(),"diagnostics":diagnostics}),
    )
}

fn append_dependencies(
    registry: &engine_model::ComponentRegistry,
    path: &str,
    document_kind: &str,
    scene: &Scene,
    output: &mut Vec<AssetDependency>,
) -> Result<(), CliError> {
    let mut linked = BTreeSet::new();
    for (id, entity) in &scene.entities {
        if let Some(value) = entity.components.get(PREFAB_INSTANCE) {
            let link = PrefabLink::deserialize(value)
                .map_err(|error| document_error(path, crate::serialization_error(error)))?;
            engine_features::validate_prefab_link(&link).map_err(|message| {
                document_error(
                    path,
                    CliError::new("invalid_prefab_link", message, json!({})),
                )
            })?;
            linked.insert(id.clone());
            linked.extend(link.entity_map.into_values());
        }
    }
    for (entity_id, entity) in &scene.entities {
        for reference in crate::asset_references::entity_references(registry, entity_id, entity)
            .map_err(|error| document_error(path, error))?
        {
            if output.len() >= MAX_DEPENDENCIES {
                return Err(invalid(
                    "asset_inventory_limit",
                    "Asset dependency count exceeds 10000",
                    limits(),
                ));
            }
            output.push(AssetDependency {
                asset_id: reference.asset_id,
                path: path.into(),
                document_id: scene.id.clone(),
                entity_id: entity_id.clone(),
                component: reference.component,
                field: reference.field,
                kind: reference.kind.as_str().into(),
                prefab_linked: linked.contains(entity_id),
                document_kind: document_kind.into(),
            });
        }
    }
    Ok(())
}

fn check_world_members(graph: &AssetGraph) -> Result<(), CliError> {
    for root in &graph.world_roots {
        let scene = &graph.scenes[root];
        let definition =
            crate::world::definition(scene).map_err(|error| document_error(root, error))?;
        if definition
            .scenes
            .get(&scene.id)
            .is_none_or(|entry| entry.path != *root)
        {
            return Err(invalid(
                "world_invalid",
                "World root must declare its own source path",
                json!({"path":root}),
            ));
        }
        for (id, entry) in definition.scenes {
            let member = graph.scenes.get(&entry.path).ok_or_else(|| {
                invalid(
                    "read_set_incomplete",
                    "A world dependency is absent from the authored inventory",
                    json!({"world_root":root,"path":entry.path,"document_id":id}),
                )
            })?;
            if member.id != id {
                return Err(invalid(
                    "document_identity_conflict",
                    "World member UUID differs from its source document",
                    json!({"world_root":root,"path":entry.path,"expected":id,"actual":member.id}),
                ));
            }
        }
    }
    Ok(())
}

/// Unlike broad project discovery, a complete dependency inventory cannot skip
/// symlinked authored content: doing so would hide consumers from reimport review.
fn collect_documents(
    project: &dyn crate::ChangesHost,
    directory: &Path,
    depth: usize,
    visited: &mut usize,
    documents: &mut Vec<String>,
) -> Result<(), CliError> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(directory).map_err(|error| CliError::io(directory, error))? {
        let entry = entry.map_err(|error| CliError::io(directory, error))?;
        *visited += 1;
        if *visited > MAX_ENTRIES {
            return Err(invalid(
                "asset_inventory_limit",
                "Asset inventory exceeds 10000 directory entries",
                limits(),
            ));
        }
        entries.push(entry);
    }
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| invalid("invalid_path", "Project paths must be Unicode", json!({})))?;
        if name.starts_with('.')
            || matches!(
                name,
                "target" | "node_modules" | "dist" | "exports" | "test-results"
            )
        {
            continue;
        }
        let path: PathBuf = entry.path();
        let relative = relative_string(project.root(), &path)?;
        if relative.len() > 1024 {
            return Err(invalid(
                "asset_inventory_limit",
                "Project path exceeds 1024 bytes",
                limits(),
            ));
        }
        let kind = entry
            .file_type()
            .map_err(|error| CliError::io(&path, error))?;
        if kind.is_symlink() {
            return Err(invalid(
                "asset_inventory_symlink",
                "Asset inventory cannot hide symlinked project content",
                json!({"path":relative}),
            ));
        }
        if kind.is_dir() {
            if fs::symlink_metadata(path.join("export-manifest.json"))
                .is_ok_and(|metadata| metadata.is_file())
            {
                continue;
            }
            if depth >= 32 {
                return Err(invalid(
                    "asset_inventory_limit",
                    "Project nesting exceeds 32 levels",
                    limits(),
                ));
            }
            collect_documents(project, &path, depth + 1, visited, documents)?;
        } else if is_document(&relative) {
            if !kind.is_file() {
                return Err(invalid(
                    "invalid_file_type",
                    "Authored documents must be regular files",
                    json!({"path":relative}),
                ));
            }
            if documents.len() >= MAX_DOCUMENTS {
                return Err(invalid(
                    "asset_inventory_limit",
                    "Asset inventory exceeds 64 authored documents",
                    limits(),
                ));
            }
            documents.push(relative);
        }
    }
    Ok(())
}

fn is_document(relative: &str) -> bool {
    is_scene_path(Path::new(relative))
        || relative.ends_with(".prefab.json")
        || (relative.starts_with("asset-sources/") && relative.ends_with(".asset.json"))
}
