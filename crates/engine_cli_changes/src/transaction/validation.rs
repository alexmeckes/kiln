use super::{
    DocumentGuard, MAX_DOCUMENTS, MAX_SOURCE_BYTES,
    document::{self, DocumentKind},
};
use crate::{
    CliError,
    store::{SceneStore, catalog_revision, digest, load_scene_model, read_bounded},
};
use engine_cli_core::confined_path;
use engine_model::Scene;
use engine_runtime::session::WorldBundle;
use serde_json::{Value, json};
use std::{
    borrow::{Borrow, Cow},
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};

pub struct StagedDocument {
    pub path: String,
    pub document_id: String,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
    pub after_scene: Option<Scene>,
    pub write: bool,
}

#[derive(Clone, Copy)]
enum SceneAdmission {
    Recover,
    Observe,
}

pub fn scene_path(project: &dyn crate::ChangesHost, relative: &str) -> Result<PathBuf, CliError> {
    if relative.len() > 1024 {
        return Err(CliError::new(
            "transaction_limit",
            "Scene path exceeds 1024 bytes",
            json!({"maximum":1024}),
        ));
    }
    if !relative.ends_with(".scene.json") && relative.rsplit('/').next() != Some("scene.json") {
        return Err(CliError::new(
            "invalid_scene_path",
            "Group documents must be scene JSON paths",
            json!({"path":relative}),
        ));
    }
    // Path normalization must not silently turn two read-set keys into one
    // document. Unicode names already present on disk remain supported.
    if relative
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(CliError::new(
            "invalid_scene_path",
            "Use canonical relative scene paths separated by single slashes",
            json!({"path":relative}),
        ));
    }
    confined_path(project.root(), relative, true)
}

pub fn current_bytes(
    project: &dyn crate::ChangesHost,
    relative: &str,
) -> Result<Option<Vec<u8>>, CliError> {
    let path = document::path(project, relative)?;
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => {
            read_bounded(&path, engine_model::MAX_JSON_BYTES as u64).map(Some)
        }
        Ok(_) => Err(CliError::new(
            "invalid_file_type",
            "Transaction document must be a regular file",
            json!({"path":relative}),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(CliError::io(&path, error)),
    }
}

pub fn revision(bytes: &Option<Vec<u8>>) -> Option<String> {
    bytes.as_ref().map(|bytes| digest(bytes))
}

pub fn stage(
    project: &dyn crate::ChangesHost,
    validation_catalog: &str,
    guards: &BTreeMap<String, DocumentGuard>,
    writes: BTreeMap<String, Option<Vec<u8>>>,
) -> Result<Vec<StagedDocument>, CliError> {
    // Preserve the original scene-only API's narrow path contract.
    for relative in guards.keys().chain(writes.keys()) {
        scene_path(project, relative)?;
    }
    stage_content(project, validation_catalog, guards, writes)
}

pub fn stage_content(
    project: &dyn crate::ChangesHost,
    validation_catalog: &str,
    guards: &BTreeMap<String, DocumentGuard>,
    writes: BTreeMap<String, Option<Vec<u8>>>,
) -> Result<Vec<StagedDocument>, CliError> {
    stage_documents(
        project,
        validation_catalog,
        guards,
        writes,
        SceneAdmission::Recover,
    )
}

pub fn stage_observation(
    project: &dyn crate::ChangesHost,
    validation_catalog: &str,
    guards: &BTreeMap<String, DocumentGuard>,
    writes: BTreeMap<String, Option<Vec<u8>>>,
) -> Result<Vec<StagedDocument>, CliError> {
    stage_documents(
        project,
        validation_catalog,
        guards,
        writes,
        SceneAdmission::Observe,
    )
}

fn stage_documents(
    project: &dyn crate::ChangesHost,
    validation_catalog: &str,
    guards: &BTreeMap<String, DocumentGuard>,
    writes: BTreeMap<String, Option<Vec<u8>>>,
    admission: SceneAdmission,
) -> Result<Vec<StagedDocument>, CliError> {
    if guards.is_empty()
        || guards.len() > MAX_DOCUMENTS
        || writes.is_empty()
        || writes.len() > MAX_DOCUMENTS
    {
        return Err(CliError::new(
            "transaction_limit",
            "A transaction requires 1..64 guarded documents and writes",
            super::limits(),
        ));
    }
    if validation_catalog != catalog_revision() {
        return Err(CliError::new(
            "catalog_conflict",
            "Validation catalog changed",
            json!({"expected":validation_catalog,"actual":catalog_revision()}),
        ));
    }
    if let Some(path) = writes.keys().find(|path| !guards.contains_key(*path)) {
        return Err(CliError::new(
            "read_set_incomplete",
            "Every write requires an observed document guard",
            json!({"path":path}),
        ));
    }
    for relative in writes.keys() {
        if document::kind(relative)? == DocumentKind::Prefab {
            return Err(CliError::new(
                "document_scope",
                "Prefab sources may only be unchanged read dependencies",
                json!({"path":relative}),
            ));
        }
    }
    validate_paths(
        project,
        guards
            .iter()
            .map(|(path, guard)| (path.as_str(), guard.revision.is_some())),
    )?;
    let mut result = Vec::new();
    let mut total = 0;
    for (relative, guard) in guards {
        if uuid::Uuid::parse_str(&guard.document_id).is_err() {
            return Err(CliError::new(
                "document_identity_conflict",
                "Guarded document ID must be a UUID",
                json!({"path":relative}),
            ));
        }
        // Publication finishes old scene decisions; preparation refuses them.
        // The project lock is already held, and each scene lock is released
        // before the next one is acquired.
        let kind = document::kind(relative)?;
        let path = document::path(project, relative)?;
        let before = if kind == DocumentKind::Scene {
            match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_file() => {
                    let store = match admission {
                        SceneAdmission::Recover => SceneStore::open(&path)?,
                        SceneAdmission::Observe => SceneStore::open_for_observation(&path)?,
                    };
                    Some(store.read_raw_bytes_bounded(engine_model::MAX_JSON_BYTES as u64)?)
                }
                Ok(_) => {
                    return Err(CliError::new(
                        "invalid_file_type",
                        "Transaction document must be a regular file",
                        json!({"path":relative}),
                    ));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(CliError::io(&path, error)),
            }
        } else {
            current_bytes(project, relative)?
        };
        if revision(&before) != guard.revision {
            return Err(CliError::new(
                "revision_conflict",
                "A declared read-set document changed",
                json!({"path":relative,"expected":guard.revision,"actual":revision(&before)}),
            ));
        }
        let mut before_scene = None;
        if let Some(bytes) = &before {
            if kind == DocumentKind::Scene {
                let loaded = load_scene_model(bytes)?;
                check_identity(&loaded.document_id, &guard.document_id, relative)?;
                before_scene = Some(loaded.model);
            } else {
                check_identity(
                    &document::validate_bytes(relative, bytes)?,
                    &guard.document_id,
                    relative,
                )?;
            }
        }
        let is_write = writes.contains_key(relative);
        let after = writes
            .get(relative)
            .cloned()
            .unwrap_or_else(|| before.clone());
        // A pinned prefab may resolve from history while its live path is
        // absent. Keep that absence in the durable read set so later creation
        // conflicts just like a changed file. Only prefab reads admit this form.
        let absent_prefab_read = kind == DocumentKind::Prefab && !is_write;
        if before.is_none() && after.is_none() && !absent_prefab_read {
            return Err(CliError::new(
                "document_scope",
                "An absent guard must create its document",
                json!({"path":relative}),
            ));
        }
        let after_scene = if !is_write {
            // Unchanged guarded document: `after == before`, already validated above.
            before_scene
        } else if let Some(bytes) = &after {
            if bytes.len() > engine_model::MAX_JSON_BYTES {
                return Err(CliError::new(
                    "transaction_limit",
                    "Candidate document exceeds 8 MiB",
                    json!({"path":relative}),
                ));
            }
            if kind == DocumentKind::Scene {
                let loaded = load_scene_model(bytes)?;
                check_identity(&loaded.document_id, &guard.document_id, relative)?;
                Some(loaded.model)
            } else {
                check_identity(
                    &document::validate_bytes(relative, bytes)?,
                    &guard.document_id,
                    relative,
                )?;
                None
            }
        } else {
            None
        };
        total += before.as_ref().map_or(0, Vec::len) + after.as_ref().map_or(0, Vec::len);
        if total > MAX_SOURCE_BYTES {
            return Err(CliError::new(
                "transaction_limit",
                "Combined before/after documents exceed 64 MiB",
                super::limits(),
            ));
        }
        result.push(StagedDocument {
            path: relative.clone(),
            document_id: guard.document_id.clone(),
            before,
            after,
            after_scene,
            write: is_write,
        });
    }
    Ok(result)
}

fn check_identity(actual: &str, id: &str, path: &str) -> Result<(), CliError> {
    if actual != id {
        Err(CliError::new(
            "document_identity_conflict",
            "Document UUID differs from its guard",
            json!({"path":path,"expected":id,"actual":actual}),
        ))
    } else {
        Ok(())
    }
}

/// Validate the final overlay, never intermediate per-file graph states. Every
/// graph dependency must be explicitly guarded, including unchanged members.
pub fn validate_overlay(
    project: &dyn crate::ChangesHost,
    documents: &[StagedDocument],
    requested_roots: &[String],
) -> Result<Value, CliError> {
    validate_overlay_with_assets(project, documents, requested_roots, |scene| {
        project.validate_assets(scene)
    })
}

pub fn validate_overlay_with_assets(
    project: &dyn crate::ChangesHost,
    documents: &[StagedDocument],
    requested_roots: &[String],
    validate_assets: impl Fn(&Scene) -> Result<(), CliError>,
) -> Result<Value, CliError> {
    if requested_roots.len() > MAX_DOCUMENTS {
        return Err(CliError::new(
            "transaction_limit",
            "Too many world roots",
            super::limits(),
        ));
    }
    let mut scenes = BTreeMap::<String, Cow<'_, Scene>>::new();
    let mut identities = BTreeMap::new();
    let mut roots: BTreeSet<String> = requested_roots.iter().cloned().collect();
    let guarded: BTreeMap<_, _> = documents
        .iter()
        .map(|document| (document.path.as_str(), document))
        .collect();
    let mut prefab_resolver = crate::content::composition::PrefabResolver::new(project);
    for document in documents {
        if let Some(bytes) = &document.after {
            let kind = document::kind(&document.path)?;
            if kind == DocumentKind::Scene {
                let scene = match &document.after_scene {
                    Some(scene) => {
                        check_identity(&scene.id, &document.document_id, &document.path)?;
                        Cow::Borrowed(scene)
                    }
                    None => {
                        let loaded = load_scene_model(bytes)?;
                        check_identity(&loaded.document_id, &document.document_id, &document.path)?;
                        Cow::Owned(loaded.model)
                    }
                };
                if let Some(other) = identities.insert(scene.id.clone(), document.path.clone()) {
                    return Err(CliError::new(
                        "document_identity_conflict",
                        "Guarded documents must have distinct UUIDs",
                        json!({"path":document.path,"other_path":other}),
                    ));
                }
                // Import preparation resolves its proposed immutable blob from an
                // in-memory override. The same resolver checks prefab dependencies.
                validate_assets(scene.as_ref())?;
                if crate::world::has_world(scene.as_ref()) {
                    roots.insert(document.path.clone());
                }
                scenes.insert(document.path.clone(), scene);
                continue;
            }
            let actual = document::validate_bytes(&document.path, bytes)?;
            check_identity(&actual, &document.document_id, &document.path)?;
            if let Some(other) = identities.insert(actual, document.path.clone()) {
                return Err(CliError::new(
                    "document_identity_conflict",
                    "Guarded documents must have distinct UUIDs",
                    json!({"path":document.path,"other_path":other}),
                ));
            }
            if kind == DocumentKind::AssetRecipe {
                continue;
            }
            if kind == DocumentKind::Prefab {
                let loaded = prefab_resolver.current(&document.path)?;
                for (path, guard) in &loaded.guards {
                    let consumed = guarded.get(path.as_str()).ok_or_else(|| {
                        CliError::new(
                            "read_set_incomplete",
                            "Every consumed prefab dependency requires its original document guard",
                            json!({"prefab":document.path,"dependency":path}),
                        )
                    })?;
                    if consumed.document_id != guard.document_id
                        || revision(&consumed.after) != guard.revision
                    {
                        return Err(CliError::new(
                            "revision_conflict",
                            "Prefab dependency changed while validating the transaction",
                            json!({"prefab":document.path,"dependency":path}),
                        ));
                    }
                }
                let template = loaded.resolved.template;
                validate_assets(&Scene {
                    schema_version: template.schema_version,
                    id: template.id,
                    label: template.label,
                    entities: template.entities,
                })?;
                continue;
            }
        }
    }
    let mut reports = Vec::new();
    for root in roots {
        let bundle = world_bundle(&root, &scenes)?;
        let definition = crate::world::definition(&bundle.scenes[&bundle.root_scene])?;
        for entry in definition.scenes.values() {
            scene_path(project, &entry.path)?;
        }
        bundle.validate().map_err(|message| {
            CliError::new("world_invalid", message, json!({"world_root":root}))
        })?;
        reports.push(json!({"path":root,"world_id":bundle.root_scene,"world_revision":bundle.revision().map_err(crate::runtime_error)?}));
    }
    Ok(json!(reports))
}

/// Pure graph assembly shared by publication and pinned runtime experiments.
/// No application registry or plugin validator runs here. Publication validates
/// the assembled bundle; experiments do so inside their bounded worker.
pub fn world_bundle<S: Borrow<Scene>>(
    root: &str,
    scenes: &BTreeMap<String, S>,
) -> Result<WorldBundle, CliError> {
    let scene = scenes.get(root).map(Borrow::borrow).ok_or_else(|| {
        CliError::new(
            "read_set_incomplete",
            "World root must exist in the final guarded read set",
            json!({"path":root}),
        )
    })?;
    let definition = crate::world::definition(scene)?;
    if definition
        .scenes
        .get(&scene.id)
        .is_none_or(|entry| entry.path != root)
    {
        return Err(CliError::new(
            "world_invalid",
            "World root must declare its own guarded path",
            json!({"path":root}),
        ));
    }
    let mut members = BTreeMap::new();
    for (id, entry) in &definition.scenes {
        let member = scenes.get(&entry.path).map(Borrow::borrow).ok_or_else(|| {
            CliError::new(
                "read_set_incomplete",
                "Every final world dependency must be a present guarded scene",
                json!({"world_root":root,"path":entry.path,"scene_id":id}),
            )
        })?;
        if &member.id != id {
            return Err(CliError::new(
                "world_invalid",
                "World member path resolves to another UUID",
                json!({"path":entry.path,"expected":id,"actual":member.id}),
            ));
        }
        members.insert(id.clone(), member.clone());
    }
    Ok(WorldBundle {
        format: "engine-world".into(),
        version: 1,
        root_scene: scene.id.clone(),
        scenes: members,
    })
}

/// Existing files use their canonical spelling and (on Unix) physical identity.
/// Missing components of a *new* document must be ASCII: without creating probe
/// files we cannot safely infer a volume's Unicode normalization rules. Existing
/// Unicode documents, including interrupted deletions, do not face that limit.
pub fn validate_paths<'a>(
    project: &dyn crate::ChangesHost,
    paths: impl IntoIterator<Item = (&'a str, bool)>,
) -> Result<(), CliError> {
    let mut spellings = BTreeSet::new();
    #[cfg(unix)]
    let mut physical_files = BTreeSet::new();
    for (path, previously_present) in paths {
        let full = document::path(project, path)?;
        let mut canonical = project.root().to_path_buf();
        for part in path.split('/') {
            canonical.push(part);
            if canonical.exists() {
                canonical = fs::canonicalize(&canonical)
                    .map_err(|error| CliError::io(&canonical, error))?;
            } else if !previously_present && !part.is_ascii() {
                return Err(CliError::new(
                    "invalid_scene_path",
                    "New missing path components must be ASCII; existing Unicode scene paths remain supported",
                    json!({"path":path,"component":part}),
                ));
            }
        }
        if !spellings.insert(canonical.to_string_lossy().to_lowercase()) {
            return Err(CliError::new(
                "document_path_alias",
                "Read-set paths must name distinct documents with case-insensitive spellings",
                json!({"path":path}),
            ));
        }
        #[cfg(unix)]
        if full.exists() {
            use std::os::unix::fs::MetadataExt;
            let metadata = fs::metadata(&full).map_err(|error| CliError::io(&full, error))?;
            if !physical_files.insert((metadata.dev(), metadata.ino())) {
                return Err(CliError::new(
                    "document_path_alias",
                    "Read-set paths refer to the same physical file",
                    json!({"path":path}),
                ));
            }
        }
        #[cfg(not(unix))]
        let _ = full;
    }
    Ok(())
}
