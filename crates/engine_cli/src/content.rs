//! Guarded prefab sources, immutable versions, and recoverable operation decisions.
//! Advisory locks coordinate engine clients; uncontrolled filesystem writers can
//! still race paths. Recovery rejects third values rather than overwriting them.
pub(crate) mod composition;
mod composition_authoring;

use crate::{
    CliError,
    project::{MAX_PROJECT_FILES, Project, confined_path},
    store::{
        ApplyParams, ApplyRequest, AuthoringOperation, MAX_DOCUMENT_BYTES, SceneStore,
        atomic_write, atomic_write_new, catalog_revision, digest, read_bounded,
    },
};
use engine_features::{
    PREFAB_INSTANCE, PrefabExpansion, PrefabInstance, PrefabLink, PrefabTemplate, expand_prefab,
    prefab_revision,
};
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Put {
    request_id: String,
    path: String,
    expected_revision: Option<String>,
    template: engine_features::PrefabSource,
    #[serde(default)]
    observation: Option<composition_authoring::PrefabObservation>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Capture {
    request_id: String,
    path: String,
    expected_revision: Option<String>,
    scene: String,
    expected_scene_revision: String,
    entity_ids: Vec<String>,
    #[serde(default)]
    hierarchy: CaptureHierarchy,
    template_id: String,
    label: String,
}
/// UI capture follows both authored hierarchies to retain attached spatial content.
#[derive(Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CaptureHierarchy {
    #[default]
    Transform,
    Ui,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Instantiate {
    request_id: String,
    scene: String,
    expected_revision: String,
    source: String,
    instance: PrefabInstance,
    #[serde(default)]
    parameters: BTreeMap<String, Value>,
    #[serde(default)]
    observation: Option<composition_authoring::PrefabObservation>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rebase {
    request_id: String,
    scene: String,
    expected_revision: String,
    source: String,
    instance_id: String,
    #[serde(default)]
    observation: Option<composition_authoring::PrefabObservation>,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
enum Plan {
    Source {
        path: String,
        before: Option<String>,
        after: String,
        bytes: String,
        metadata: Value,
    },
    Scene {
        scene: String,
        request: ApplyRequest,
        metadata: Value,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    request_id: String,
    request_digest: String,
    validation_catalog: String,
    plan: Plan,
    result: Option<Value>,
    checksum: String,
}
impl Record {
    fn checksum(&self) -> Result<String, CliError> {
        engine_core::canonical_hash(&(
            &self.request_id,
            &self.request_digest,
            &self.validation_catalog,
            &self.plan,
            &self.result,
        ))
        .map_err(crate::runtime_error)
    }
    fn save(&mut self, path: &Path, new: bool) -> Result<(), CliError> {
        self.checksum = self.checksum()?;
        let bytes = serde_json::to_vec(self).map_err(crate::serialization_error)?;
        // Reserve the complete receipt before publication, so a successful
        // operation never becomes unrecoverable merely because its receipt is large.
        let receipt_reserve = if self.result.is_none() {
            let metadata = match &self.plan {
                Plan::Source { metadata, .. } | Plan::Scene { metadata, .. } => metadata,
            };
            serde_json::to_vec(metadata)
                .map_err(crate::serialization_error)?
                .len()
                + 16384
        } else {
            0
        };
        if (bytes.len() + receipt_reserve) as u64 > MAX_DOCUMENT_BYTES {
            return Err(CliError::new(
                "size_limit",
                "Prefab operation record exceeds 16 MiB",
                json!({}),
            ));
        }
        if new {
            atomic_write_new(path, &bytes)
        } else {
            atomic_write(path, &bytes)
        }
    }
}
fn parse<T: DeserializeOwned>(value: Value) -> Result<T, CliError> {
    serde_json::from_value(value)
        .map_err(|e| CliError::new("invalid_prefab_request", e.to_string(), json!({})))
}
fn validation(errors: Vec<Diagnostic>) -> CliError {
    CliError::new(
        "prefab_validation",
        "Prefab content is invalid",
        json!({"diagnostics":errors}),
    )
}
fn conflict(message: &str, details: Value) -> CliError {
    CliError::new("prefab_conflict", message, details)
}
fn directory(path: &Path) -> Result<(), CliError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(CliError::new(
            "invalid_path",
            "Prefab state directory must not be a symlink or non-directory",
            json!({"path":path}),
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            builder.mode(0o700);
            match builder.create(path) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    return directory(path);
                }
                Err(e) => return Err(CliError::io(path, e)),
            };
            if let Some(parent) = path.parent() {
                File::open(parent)
                    .and_then(|f| f.sync_all())
                    .map_err(|e| CliError::io(parent, e))?;
            }
            Ok(())
        }
        Err(e) => Err(CliError::io(path, e)),
    }
}
fn regular(path: &Path, missing: bool) -> Result<bool, CliError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(CliError::new(
            "invalid_file_type",
            "Prefab path must be a regular file",
            json!({"path":path}),
        )),
        Err(e) if missing && e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(CliError::io(path, e)),
    }
}
fn history(project: &Project) -> Result<(PathBuf, File), CliError> {
    let base = project.root().join(".engine");
    directory(&base)?;
    let history = base.join("prefabs");
    directory(&history)?;
    directory(&history.join("requests"))?;
    let path = history.join("lock");
    regular(&path, true)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    options.mode(0o600);
    let file = options.open(&path).map_err(|e| CliError::io(&path, e))?;
    fs2::FileExt::lock_exclusive(&file).map_err(|e| CliError::io(&path, e))?;
    Ok((history, file))
}
fn prefab_path(project: &Project, relative: &str, missing: bool) -> Result<PathBuf, CliError> {
    if !relative.ends_with(".prefab.json") {
        return Err(CliError::new(
            "invalid_prefab_path",
            "Prefab sources must end in .prefab.json",
            json!({"path":relative}),
        ));
    }
    let path = confined_path(project.root(), relative, missing)?;
    regular(&path, missing)?;
    Ok(path)
}
fn parents(project: &Project, path: &Path) -> Result<(), CliError> {
    let relative = path
        .parent()
        .unwrap()
        .strip_prefix(project.root())
        .map_err(|_| CliError::new("invalid_path", "Prefab parent escaped project", json!({})))?;
    let mut current = project.root().to_path_buf();
    for component in relative.components() {
        current.push(component);
        directory(&current)?;
    }
    Ok(())
}
fn template_scene(template: &PrefabTemplate) -> Scene {
    Scene {
        schema_version: template.schema_version,
        id: template.id.clone(),
        label: template.label.clone(),
        entities: template.entities.clone(),
    }
}
fn template_bytes(template: &PrefabTemplate) -> Result<Vec<u8>, CliError> {
    Ok(template_scene(template)
        .to_pretty_json()
        .map_err(crate::serialization_error)?
        .into_bytes())
}
fn validate_template(project: &Project, template: &PrefabTemplate) -> Result<(), CliError> {
    let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
    let scene = template_scene(template);
    let errors = scene.validate_with_registry(&registry);
    if !errors.is_empty() {
        return Err(validation(errors));
    }
    if template.entities.is_empty()
        || template.entities.len() > 4095
        || template
            .entities
            .values()
            .any(|e| e.components.contains_key(PREFAB_INSTANCE))
    {
        return Err(CliError::new(
            "prefab_template",
            "Templates require1..4095 entities and no nested prefab metadata",
            json!({}),
        ));
    }
    if template_bytes(template)?.len() > engine_model::MAX_JSON_BYTES {
        return Err(CliError::new("size_limit", "Prefab exceeds8MiB", json!({})));
    }
    project.validate_assets(&scene)
}
fn read_template(path: &Path) -> Result<PrefabTemplate, CliError> {
    regular(path, false)?;
    let bytes = read_bounded(path, engine_model::MAX_JSON_BYTES as u64)?;
    let source = std::str::from_utf8(&bytes)
        .map_err(|e| CliError::new("invalid_prefab", e.to_string(), json!({"path":path})))?;
    let scene = engine_runtime::parse_scene(source).map_err(validation)?;
    Ok(PrefabTemplate {
        schema_version: scene.schema_version,
        id: scene.id,
        label: scene.label,
        entities: scene.entities,
    })
}
fn archive(history: &Path, template: &PrefabTemplate) -> Result<(), CliError> {
    let path = history.join(format!("{}.json", prefab_revision(template)));
    let bytes = template_bytes(template)?;
    if regular(&path, true)? {
        let existing = read_template(&path)?;
        if prefab_revision(&existing) != prefab_revision(template)
            || template_bytes(&existing)? != bytes
        {
            return Err(CliError::new(
                "prefab_archive_corrupt",
                "Immutable prefab archive has unexpected content",
                json!({"path":path}),
            ));
        }
        Ok(())
    } else {
        atomic_write_new(&path, &bytes)
    }
}
fn source_plan(
    project: &Project,
    history: &Path,
    path: &str,
    expected: Option<&str>,
    source: engine_features::PrefabSource,
) -> Result<Plan, CliError> {
    let mut resolver = composition::PrefabResolver::new(project);
    let loaded = resolver.candidate(path, source)?;
    validate_template(project, &loaded.resolved.template)?;
    let full = prefab_path(project, path, true)?;
    let before = if regular(&full, true)? {
        let old = resolver.current(path)?;
        if expected != Some(old.source_revision.as_str()) {
            return Err(conflict(
                "Prefab source revision changed",
                json!({"expected":expected,"actual":old.source_revision}),
            ));
        }
        composition::archive_prefab(history, &old)?;
        Some(digest(&read_bounded(&full, MAX_DOCUMENT_BYTES)?))
    } else {
        if expected.is_some() {
            return Err(conflict(
                "Expected prefab source does not exist",
                json!({"expected":expected}),
            ));
        }
        None
    };
    composition::archive_prefab(history, &loaded)?;
    let bytes = String::from_utf8(
        serde_json::to_vec_pretty(&loaded.source).map_err(crate::serialization_error)?,
    )
    .expect("UTF8 JSON");
    Ok(Plan::Source {
        path: path.into(),
        before,
        after: digest(bytes.as_bytes()),
        bytes,
        metadata: composition_authoring::summary(path, &loaded),
    })
}
fn scene_guard(store: &SceneStore, expected: &str) -> Result<crate::store::LoadedScene, CliError> {
    let loaded = store.read_scene()?;
    if loaded.document_revision != expected {
        return Err(conflict(
            "Scene document revision changed",
            json!({"expected":expected,"actual":loaded.document_revision}),
        ));
    }
    Ok(loaded)
}
fn scene_plan(
    scene: &str,
    request_id: &str,
    loaded: &crate::store::LoadedScene,
    next: Scene,
    metadata: Value,
) -> Result<Plan, CliError> {
    let errors = next.validate_with_registry(
        &engine_runtime::application_registry().map_err(crate::runtime_error)?,
    );
    if !errors.is_empty() {
        return Err(validation(errors));
    }
    Ok(Plan::Scene {
        scene: scene.into(),
        request: ApplyRequest {
            protocol_version: "1.0".into(),
            request_id: request_id.into(),
            method: "project.apply".into(),
            params: ApplyParams {
                documents: BTreeMap::from([(
                    loaded.document_id.clone(),
                    loaded.document_revision.clone(),
                )]),
                validation_catalog: Some(catalog_revision()),
                operations: vec![AuthoringOperation::SceneReplace {
                    document_id: loaded.document_id.clone(),
                    value: serde_json::to_value(next).map_err(crate::serialization_error)?,
                }],
            },
        },
        metadata,
    })
}
fn capture_template(project: &Project, args: &Capture) -> Result<PrefabTemplate, CliError> {
    if args.entity_ids.is_empty() || args.entity_ids.len() > 4095 {
        return Err(CliError::new(
            "prefab_selection",
            "Select1..4095 scene entities",
            json!({}),
        ));
    }
    let store = SceneStore::open(&project.scene_path(&args.scene)?)?;
    let loaded = scene_guard(&store, &args.expected_scene_revision)?;
    let mut selected: BTreeSet<String> = args.entity_ids.iter().cloned().collect();
    for id in &selected {
        if !loaded.model.entities.contains_key(id) {
            return Err(CliError::new(
                "missing_entity",
                "Capture selection contains an unknown entity",
                json!({"entity_id":id}),
            ));
        }
        if args.hierarchy == CaptureHierarchy::Ui
            && !loaded.model.entities[id]
                .components
                .contains_key(engine_features::UI)
        {
            return Err(CliError::new(
                "prefab_selection",
                "UI subtree capture roots must have engine.ui@1",
                json!({"entity_id": id}),
            ));
        }
    }
    // Validate the complete observed graph (including UI cycles and bounds)
    // before walking either hierarchy. Preview performs no startup callbacks.
    let preview = engine_runtime::Simulation::preview(loaded.model.clone(), 0)
        .map_err(crate::runtime_error)?;
    loop {
        let count = selected.len();
        for (id, entity) in &loaded.model.entities {
            let ui_parent = entity
                .components
                .get(engine_features::UI_LAYOUT)
                .and_then(|layout| layout.get("parent"))
                .and_then(Value::as_str);
            if entity.parent.as_ref().is_some_and(|p| selected.contains(p))
                || (args.hierarchy == CaptureHierarchy::Ui
                    && ui_parent.is_some_and(|p| selected.contains(p)))
            {
                selected.insert(id.clone());
            }
        }
        if selected.len() == count {
            break;
        }
    }
    let mut entities = BTreeMap::new();
    for id in &selected {
        let mut entity = loaded.model.entities[id].clone();
        entity.components.remove(PREFAB_INSTANCE);
        entity
            .components
            .remove(engine_features::PREFAB_COMPOSITION);
        if entity
            .parent
            .as_ref()
            .is_some_and(|p| !selected.contains(p))
        {
            // Bake world TRS for a detached selection root. Shear cannot be stored
            // as a single Transform, so fail explicitly instead of changing it.
            let matrix = preview
                .engine()
                .world()
                .world_matrix(id)
                .map_err(crate::runtime_error)?;
            let columns = matrix.to_cols_array_2d();
            let dot = |a: usize, b: usize| {
                let length = |i: usize| {
                    (0..3)
                        .map(|j| columns[i][j] * columns[i][j])
                        .sum::<f32>()
                        .sqrt()
                };
                (0..3).map(|j| columns[a][j] * columns[b][j]).sum::<f32>() / (length(a) * length(b))
            };
            if dot(0, 1).abs() > 0.0001 || dot(0, 2).abs() > 0.0001 || dot(1, 2).abs() > 0.0001 {
                return Err(CliError::new(
                    "prefab_shear",
                    "Selected subtree root has world shear; include its parent in the capture",
                    json!({"entity_id":id}),
                ));
            }
            let transform = preview
                .engine()
                .world()
                .world_transform(id)
                .map_err(crate::runtime_error)?;
            entity
                .components
                .insert("engine.transform3d@1".into(), json!(transform));
            entity.parent = None;
        }
        if args.hierarchy == CaptureHierarchy::Ui
            && args.entity_ids.contains(id)
            && let Some(layout) = entity.components.get_mut(engine_features::UI_LAYOUT)
            && layout
                .get("parent")
                .and_then(Value::as_str)
                .is_some_and(|parent| !selected.contains(parent))
        {
            // UI roots become viewport roots. Unlike transforms, layout has no
            // world TRS to bake; keep its authored sizing and anchor policy.
            layout["parent"] = Value::Null;
        }
        entities.insert(id.clone(), entity);
    }
    if args.hierarchy == CaptureHierarchy::Ui {
        // Capture must be closed before publication, including non-hierarchy
        // references (focus neighbors, world anchors, plugin components).
        let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
        let identity = selected.iter().map(|id| (id.clone(), id.clone())).collect();
        for entity in entities.values_mut() {
            engine_features::remap_entity_references(entity, &identity, &registry)
                .map_err(validation)?;
        }
    }
    Ok(PrefabTemplate {
        schema_version: 1,
        id: args.template_id.clone(),
        label: args.label.clone(),
        entities,
    })
}
fn execute_plan(project: &Project, plan: &Plan) -> Result<Value, CliError> {
    match plan {
        Plan::Source {
            path,
            before,
            after,
            bytes,
            metadata,
        } => {
            let full = prefab_path(project, path, true)?;
            let current = if regular(&full, true)? {
                Some(digest(&read_bounded(&full, MAX_DOCUMENT_BYTES)?))
            } else {
                None
            };
            if current.as_deref() != Some(after) {
                if &current != before {
                    return Err(CliError::new(
                        "prefab_recovery_conflict",
                        "Source changed outside the durable prefab decision; external bytes preserved",
                        json!({"path":path,"before":before,"after":after,"actual":current}),
                    ));
                }
                parents(project, &full)?;
                if before.is_none() {
                    atomic_write_new(&full, bytes.as_bytes())?;
                } else {
                    atomic_write(&full, bytes.as_bytes())?;
                }
            }
            let mut value = metadata.clone();
            value["status"] = json!("committed");
            Ok(value)
        }
        Plan::Scene {
            scene,
            request,
            metadata,
        } => {
            let mut store = SceneStore::open(&project.scene_path(scene)?)?;
            let request = serde_json::from_value(
                serde_json::to_value(request).map_err(crate::serialization_error)?,
            )
            .map_err(crate::serialization_error)?;
            let mut receipt =
                store.apply_with_validator(request, |scene| project.validate_assets(scene))?;
            receipt["prefab"] = metadata.clone();
            Ok(receipt)
        }
    }
}
fn list(project: &Project) -> Result<Value, CliError> {
    let mut stack = vec![project.root().to_path_buf()];
    let mut count = 0;
    let mut prefabs = Vec::new();
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(&directory).map_err(|e| CliError::io(&directory, e))? {
            let entry = entry.map_err(|e| CliError::io(&directory, e))?;
            count += 1;
            if count > MAX_PROJECT_FILES {
                return Err(CliError::new(
                    "file_limit",
                    "Prefab discovery exceeded project file limit",
                    json!({}),
                ));
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.')
                || ["target", "node_modules", "dist", "exports"].contains(&name.as_str())
            {
                continue;
            }
            let metadata =
                fs::symlink_metadata(entry.path()).map_err(|e| CliError::io(&entry.path(), e))?;
            if metadata.is_dir() {
                stack.push(entry.path());
            } else if metadata.is_file() && name.ends_with(".prefab.json") {
                let path = entry
                    .path()
                    .strip_prefix(project.root())
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                match composition::load_prefab(project, &path) {
                    Ok(loaded) => prefabs.push(composition_authoring::summary(&path, &loaded)),
                    Err(error) => prefabs.push(json!({"path":path,"error":error})),
                }
                if prefabs.len() > 256 {
                    return Err(CliError::new(
                        "prefab_limit",
                        "At most256 prefab sources may be listed",
                        json!({}),
                    ));
                }
            }
        }
    }
    prefabs.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    Ok(json!({"prefabs":prefabs}))
}
impl Project {
    pub fn prefab_operation(&self, operation: &str, args: Value) -> Result<Value, CliError> {
        if ["inspect", "prepare", "preview"].contains(&operation) {
            return composition_authoring::read_operation(self, operation, args);
        }
        if let Some(result) = crate::toolchain::dispatch(
            self.root(),
            "prefab",
            json!({"operation":operation,"arguments":args}),
        ) {
            return result;
        }
        let _guard = self.authored_guard()?;
        if operation == "list" {
            if args != json!({}) {
                return Err(CliError::new(
                    "invalid_prefab_request",
                    "list takes an empty object",
                    json!({}),
                ));
            }
            return list(self);
        }
        for field in prefab_operation_schema(operation)["required"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if args.get(field.as_str().unwrap()).is_none() {
                return Err(CliError::new(
                    "invalid_prefab_request",
                    "Required prefab argument is missing",
                    json!({"field":field}),
                ));
            }
        }
        let request_id = args
            .get("request_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
            .ok_or_else(|| {
                CliError::new(
                    "invalid_request_id",
                    "Prefab writes need a bounded request_id",
                    json!({}),
                )
            })?
            .to_owned();
        let request_digest =
            engine_core::canonical_hash(&(operation, &args)).map_err(crate::runtime_error)?;
        let (history, _lock) = history(self)?;
        let request_path = history
            .join("requests")
            .join(format!("{}.json", digest(request_id.as_bytes())));
        let mut record = if regular(&request_path, true)? {
            let record: Record =
                serde_json::from_slice(&read_bounded(&request_path, MAX_DOCUMENT_BYTES)?)
                    .map_err(crate::serialization_error)?;
            if record.checksum != record.checksum()? {
                return Err(CliError::new(
                    "prefab_journal_corrupt",
                    "Prefab operation record checksum mismatch",
                    json!({}),
                ));
            }
            if record.request_id != request_id || record.request_digest != request_digest {
                return Err(CliError::new(
                    "request_id_conflict",
                    "Prefab request_id was used with different arguments",
                    json!({"request_id":request_id}),
                ));
            }
            if let Some(result) = &record.result {
                return Ok(result.clone());
            }
            if record.validation_catalog != catalog_revision() {
                return Err(CliError::new(
                    "catalog_conflict",
                    "Pending prefab decision belongs to another application catalog",
                    json!({"expected":record.validation_catalog,"actual":catalog_revision()}),
                ));
            }
            record
        } else {
            composition_authoring::validate_observation(self, &args)?;
            let plan = match operation {
                "put" => {
                    let request: Put = parse(args)?;
                    let _ = &request.observation;
                    source_plan(
                        self,
                        &history,
                        &request.path,
                        request.expected_revision.as_deref(),
                        request.template,
                    )?
                }
                "capture" => {
                    let request: Capture = parse(args)?;
                    let template = capture_template(self, &request)?;
                    source_plan(
                        self,
                        &history,
                        &request.path,
                        request.expected_revision.as_deref(),
                        template.into(),
                    )?
                }
                "instantiate" => {
                    let mut request: Instantiate = parse(args)?;
                    let _ = &request.observation;
                    let source = composition::load_prefab(self, &request.source)?;
                    validate_template(self, &source.resolved.template)?;
                    composition::archive_prefab(&history, &source)?;
                    request.instance.source = Some(request.source.clone());
                    let store = SceneStore::open(&self.scene_path(&request.scene)?)?;
                    let loaded = scene_guard(&store, &request.expected_revision)?;
                    let expanded =
                        if source.source.composition.is_some() || !request.parameters.is_empty() {
                            engine_features::expand_resolved_prefab(
                                &source.resolved,
                                &request.instance,
                                &request.parameters,
                                &engine_runtime::application_registry()
                                    .map_err(crate::runtime_error)?,
                            )
                            .map_err(validation)?
                            .expansion
                        } else {
                            expand_prefab(
                                &source.resolved.template,
                                &request.instance,
                                &engine_runtime::application_registry()
                                    .map_err(crate::runtime_error)?,
                            )
                            .map_err(validation)?
                        };
                    let PrefabExpansion {
                        root_id,
                        template_revision,
                        entity_map,
                        entities,
                    } = expanded;
                    let mut scene = loaded.model.clone();
                    for (id, entity) in entities {
                        if scene.entities.insert(id.clone(), entity).is_some() {
                            return Err(CliError::new(
                                "prefab_id_collision",
                                "Instance would replace an existing entity",
                                json!({"entity_id":id}),
                            ));
                        }
                    }
                    self.validate_assets(&scene)?;
                    scene_plan(
                        &request.scene,
                        &request.request_id,
                        &loaded,
                        scene,
                        json!({"source":request.source,"root_id":root_id,"template_revision":template_revision,"entity_map":entity_map}),
                    )?
                }
                "rebase" => {
                    let request: Rebase = parse(args)?;
                    let _ = &request.observation;
                    let new = composition::load_prefab(self, &request.source)?;
                    validate_template(self, &new.resolved.template)?;
                    composition::archive_prefab(&history, &new)?;
                    let store = SceneStore::open(&self.scene_path(&request.scene)?)?;
                    let loaded = scene_guard(&store, &request.expected_revision)?;
                    let link: PrefabLink = serde_json::from_value(
                        loaded
                            .model
                            .entities
                            .get(&request.instance_id)
                            .and_then(|e| e.components.get(PREFAB_INSTANCE))
                            .ok_or_else(|| {
                                CliError::new(
                                    "missing_prefab_link",
                                    "Instance anchor not found",
                                    json!({}),
                                )
                            })?
                            .clone(),
                    )
                    .map_err(crate::serialization_error)?;
                    engine_features::validate_prefab_link(&link).map_err(crate::runtime_error)?;
                    if link.source.as_deref() != Some(&request.source) {
                        return Err(conflict(
                            "Rebase source differs from the instance source",
                            json!({"source":link.source}),
                        ));
                    }
                    let scene = composition_authoring::rebase_scene(
                        self,
                        &new,
                        &loaded.model,
                        &request.instance_id,
                    )?;
                    self.validate_assets(&scene)?;
                    scene_plan(
                        &request.scene,
                        &request.request_id,
                        &loaded,
                        scene,
                        json!({"source":request.source,"root_id":request.instance_id,"template_revision":prefab_revision(&new.resolved.template)}),
                    )?
                }
                "set_parameters" => composition_authoring::parameter_plan(self, &history, args)?,
                _ => {
                    return Err(CliError::new(
                        "unknown_prefab_operation",
                        "Expected list, inspect, prepare, preview, put, capture, instantiate, rebase, or set_parameters",
                        json!({"operation":operation}),
                    ));
                }
            };
            let mut record = Record {
                request_id,
                request_digest,
                validation_catalog: catalog_revision(),
                plan,
                result: None,
                checksum: String::new(),
            };
            record.save(&request_path, true)?;
            record
        };
        let mut result = execute_plan(self, &record.plan)?;
        result["request_id"] = json!(record.request_id);
        record.result = Some(result.clone());
        record.save(&request_path, false)?;
        Ok(result)
    }
}

pub fn prefab_operation_schema(operation: &str) -> Value {
    let string = json!({"type":"string","minLength":1});
    let revision = json!({"type":"string","pattern":"^[0-9a-f]{64}$"});
    let id = json!({"type":"string","format":"uuid"});
    let entity = json!({"type":"object","additionalProperties":false,"required":["label","parent","components"],"properties":{"label":{"type":"string"},"parent":{"type":["string","null"],"format":"uuid"},"components":{"type":"object"}}});
    let mut template = json!({"type":"object","additionalProperties":false,"required":["schema_version","id","label","entities"],"properties":{"schema_version":{"const":1},"id":id,"label":string,"entities":{"type":"object","minProperties":1,"maxProperties":4095,"additionalProperties":entity}}});
    let transform = json!({"type":"object","additionalProperties":false,"required":["translation","rotation","scale"],"properties":{"translation":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number"}},"rotation":{"type":"array","minItems":4,"maxItems":4,"items":{"type":"number"}},"scale":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number"}}}});
    let overrides = json!({"type":"array","maxItems":1024,"items":{"oneOf":[
        {"type":"object","additionalProperties":false,"required":["op","entity","component","path","value"],"properties":{"op":{"const":"set_property"},"entity":id,"component":string,"path":{"type":"string"},"value":{}}},
        {"type":"object","additionalProperties":false,"required":["op","entity","component","value"],"properties":{"op":{"const":"set_component"},"entity":id,"component":string,"value":{}}},
        {"type":"object","additionalProperties":false,"required":["op","entity","component"],"properties":{"op":{"const":"remove_component"},"entity":id,"component":string}},
        {"type":"object","additionalProperties":false,"required":["op","entity","label"],"properties":{"op":{"const":"set_label"},"entity":id,"label":string}}
    ]}});
    let instance = json!({"type":"object","additionalProperties":false,"required":["id","template_id"],"properties":{"id":id,"template_id":id,"parent":{"type":["string","null"]},"transform":transform,"source":{"type":["string","null"]},"overrides":overrides}});
    template["properties"]["composition"] =
        composition_authoring::composition_schema(&overrides, &transform);
    template["properties"]["entities"]["minProperties"] = json!(0);
    if ["inspect", "prepare", "preview"].contains(&operation) {
        return composition_authoring::read_schema(operation, &template, &instance);
    }
    let mut properties = serde_json::Map::new();
    let required: Vec<&str> = match operation {
        "list" => vec![],
        "put" => vec!["request_id", "path", "expected_revision", "template"],
        "capture" => vec![
            "request_id",
            "path",
            "expected_revision",
            "scene",
            "expected_scene_revision",
            "entity_ids",
            "template_id",
            "label",
        ],
        "instantiate" => vec![
            "request_id",
            "scene",
            "expected_revision",
            "source",
            "instance",
        ],
        "set_parameters" => vec![
            "request_id",
            "scene",
            "expected_revision",
            "source",
            "instance_id",
            "parameters",
        ],
        "rebase" => vec![
            "request_id",
            "scene",
            "expected_revision",
            "source",
            "instance_id",
        ],
        _ => return json!({"not":{}}),
    };
    for field in &required {
        properties.insert(
            (*field).into(),
            match *field {
                "template" => template.clone(),
                "parameters" => json!({"type":"object","maxProperties":64}),
                "instance" => instance.clone(),
                "template_id" | "instance_id" => id.clone(),
                "entity_ids" => json!({"type":"array","minItems":1,"maxItems":4095,"items":id}),
                "expected_revision" if ["put", "capture"].contains(&operation) => {
                    json!({"type":["string","null"],"pattern":"^[0-9a-f]{64}$"})
                }
                "expected_revision" | "expected_scene_revision" => revision.clone(),
                "request_id" => json!({"type":"string","minLength":1,"maxLength":256}),
                _ => string.clone(),
            },
        );
    }
    if ["put", "instantiate", "rebase", "set_parameters"].contains(&operation) {
        properties.insert(
            "observation".into(),
            composition_authoring::observation_schema(),
        );
    }
    if operation == "capture" {
        properties.insert(
            "hierarchy".into(),
            json!({"type":"string","enum":["transform","ui"],"default":"transform",
                "description":"transform captures transform descendants; ui captures complete UI and transform descendants, detaches external UI parents only on explicit roots, and rejects other external entity references"}),
        );
    }
    if operation == "instantiate" {
        properties.insert(
            "parameters".into(),
            json!({"type":"object","maxProperties":64}),
        );
    }
    json!({"type":"object","additionalProperties":false,"required":required,"properties":properties})
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::Transform;
    use engine_model::EntityDef;
    const TEMPLATE: &str = "81000000-0000-4000-8000-000000000000";
    const CHILD: &str = "81000000-0000-4000-8000-000000000001";
    const INSTANCE: &str = "82000000-0000-4000-8000-000000000001";
    const SOURCE: &str = "prefabs/object.prefab.json";
    fn template(label: &str) -> PrefabTemplate {
        PrefabTemplate {
            schema_version: 1,
            id: TEMPLATE.into(),
            label: label.into(),
            entities: BTreeMap::from([(
                CHILD.into(),
                EntityDef {
                    label: "Child".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        json!(Transform::default()),
                    )]),
                },
            )]),
        }
    }
    fn project() -> (tempfile::TempDir, Project) {
        let temp = tempfile::tempdir().unwrap();
        let project = Project::open(temp.path()).unwrap();
        project.create_scene("scene.json", "empty").unwrap();
        (temp, project)
    }
    fn put(id: &str, expected: Option<&str>, template: PrefabTemplate) -> Value {
        json!({"request_id":id,"path":SOURCE,"expected_revision":expected,"template":template})
    }
    fn revision(project: &Project) -> String {
        project.inspect("scene.json").unwrap()["document_revision"]
            .as_str()
            .unwrap()
            .into()
    }
    fn record_path(project: &Project, id: &str) -> PathBuf {
        project
            .root()
            .join(".engine/prefabs/requests")
            .join(format!("{}.json", digest(id.as_bytes())))
    }
    fn unfinish(project: &Project, id: &str) {
        let path = record_path(project, id);
        let mut record: Record = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record.result = None;
        record.save(&path, false).unwrap();
    }
    #[test]
    fn source_guards_and_completed_retry_preserve_external_edits() {
        let (_temp, project) = project();
        let request = put("put-a", None, template("A"));
        let receipt = project.prefab_operation("put", request.clone()).unwrap();
        assert_eq!(
            project.prefab_operation("list", json!({})).unwrap()["prefabs"][0]["revision"],
            receipt["revision"]
        );
        fs::write(
            project.root().join(SOURCE),
            template_bytes(&template("External")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            project.prefab_operation("put", request.clone()).unwrap(),
            receipt
        );
        assert_eq!(
            read_template(&project.root().join(SOURCE)).unwrap().label,
            "External"
        );
        assert_eq!(
            project
                .prefab_operation("put", put("put-a", None, template("Different")))
                .unwrap_err()
                .code,
            "request_id_conflict"
        );
        assert_eq!(
            project
                .prefab_operation(
                    "put",
                    put("put-b", receipt["revision"].as_str(), template("B"))
                )
                .unwrap_err()
                .code,
            "prefab_conflict"
        );
        assert!(!record_path(&project, "put-b").exists());
        let mut missing = request;
        missing.as_object_mut().unwrap().remove("expected_revision");
        assert_eq!(
            project.prefab_operation("put", missing).unwrap_err().code,
            "invalid_prefab_request"
        );
    }
    #[test]
    fn source_decision_recovers_before_or_after_publication_but_rejects_third_value() {
        let (_temp, project) = project();
        let request = put("recover", None, template("Initial"));
        let receipt = project.prefab_operation("put", request.clone()).unwrap();
        unfinish(&project, "recover");
        fs::remove_file(project.root().join(SOURCE)).unwrap();
        assert_eq!(
            project.prefab_operation("put", request.clone()).unwrap(),
            receipt
        );
        unfinish(&project, "recover");
        assert_eq!(
            project.prefab_operation("put", request.clone()).unwrap(),
            receipt
        );
        unfinish(&project, "recover");
        let external = template_bytes(&template("Third value")).unwrap();
        fs::write(project.root().join(SOURCE), &external).unwrap();
        assert_eq!(
            project.prefab_operation("put", request).unwrap_err().code,
            "prefab_recovery_conflict"
        );
        assert_eq!(fs::read(project.root().join(SOURCE)).unwrap(), external);
    }
    #[test]
    fn ui_subtree_capture_is_closed_guarded_and_remapped() {
        let (_temp, project) = project();
        let outer = "84000000-0000-4000-8000-000000000001";
        let root = "84000000-0000-4000-8000-000000000002";
        let child = "84000000-0000-4000-8000-000000000003";
        let leaf = "84000000-0000-4000-8000-000000000004";
        let spatial = "84000000-0000-4000-8000-000000000005";
        let scene_path = project.root().join("scene.json");
        let mut scene: Scene = serde_json::from_slice(&fs::read(&scene_path).unwrap()).unwrap();
        for (id, parent) in [
            (outer, None),
            (root, Some(outer)),
            (child, Some(root)),
            (leaf, Some(child)),
        ] {
            let layout = engine_features::UiLayout {
                parent: parent.map(str::to_owned),
                ..Default::default()
            };
            scene.entities.insert(
                id.into(),
                EntityDef {
                    label: id.into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_features::UI.into(),
                            json!(engine_features::UiElement::default()),
                        ),
                        (engine_features::UI_LAYOUT.into(), json!(layout)),
                    ]),
                },
            );
        }
        scene.entities.insert(
            spatial.into(),
            EntityDef {
                label: "Attached spatial entity".into(),
                parent: Some(child.into()),
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    json!(Transform::default()),
                )]),
            },
        );
        fs::write(&scene_path, serde_json::to_vec_pretty(&scene).unwrap()).unwrap();
        let mut request = json!({"request_id":"ui-capture","path":SOURCE,"expected_revision":null,
            "scene":"scene.json","expected_scene_revision":revision(&project),"entity_ids":[root],
            "hierarchy":"ui","template_id":TEMPLATE,"label":"UI group"});
        let receipt = project
            .prefab_operation("capture", request.clone())
            .unwrap();
        let entities = receipt["template"]["entities"].as_object().unwrap();
        assert_eq!(entities.len(), 4);
        assert!(!entities.contains_key(outer));
        assert_eq!(
            entities[root]["components"][engine_features::UI_LAYOUT]["parent"],
            Value::Null
        );
        assert_eq!(
            entities[child]["components"][engine_features::UI_LAYOUT]["parent"],
            root
        );
        let instance = project.prefab_operation("instantiate", json!({
            "request_id":"ui-instance","scene":"scene.json","expected_revision":revision(&project),
            "source":SOURCE,"instance":{"id":INSTANCE,"template_id":TEMPLATE}
        })).unwrap();
        let map = &instance["prefab"]["entity_map"];
        let observed = project.inspect("scene.json").unwrap();
        assert_eq!(
            observed["scene"]["entities"][map[child].as_str().unwrap()]["components"]
                [engine_features::UI_LAYOUT]["parent"],
            map[root]
        );
        // A completed retry retains its decision despite the later scene edit;
        // a new request must reconsider the original scene guard.
        assert_eq!(
            project
                .prefab_operation("capture", request.clone())
                .unwrap(),
            receipt
        );
        request["request_id"] = json!("ui-stale");
        assert_eq!(
            project
                .prefab_operation("capture", request)
                .unwrap_err()
                .code,
            "prefab_conflict"
        );
    }

    #[test]
    fn ui_capture_rejects_unselected_external_parent_and_legacy_stays_transform_only() {
        let (_temp, project) = project();
        let other = "85000000-0000-4000-8000-000000000001";
        let scene_path = project.root().join("scene.json");
        let mut scene: Scene = serde_json::from_slice(&fs::read(&scene_path).unwrap()).unwrap();
        for (id, transform_parent, ui_parent) in [(CHILD, None, None), (other, None, Some(CHILD))] {
            scene.entities.insert(
                id.into(),
                EntityDef {
                    label: id.into(),
                    parent: transform_parent,
                    components: BTreeMap::from([
                        (
                            engine_features::UI.into(),
                            json!(engine_features::UiElement::default()),
                        ),
                        (
                            engine_features::UI_LAYOUT.into(),
                            json!(engine_features::UiLayout {
                                parent: ui_parent.map(str::to_owned),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            );
        }
        fs::write(&scene_path, serde_json::to_vec_pretty(&scene).unwrap()).unwrap();
        let mut request = json!({"request_id":"legacy-capture","path":SOURCE,"expected_revision":null,
            "scene":"scene.json","expected_scene_revision":revision(&project),"entity_ids":[CHILD],
            "template_id":TEMPLATE,"label":"Legacy"});
        let receipt = project
            .prefab_operation("capture", request.clone())
            .unwrap();
        assert_eq!(
            receipt["template"]["entities"].as_object().unwrap().len(),
            1
        );
        // A spatial descendant whose UI parent is outside the selected group
        // must not silently lose that separate hierarchy relationship.
        request["request_id"] = json!("ui-external-reference");
        request["path"] = json!("prefabs/rejected.prefab.json");
        request["entity_ids"] = json!([other]);
        request["hierarchy"] = json!("ui");
        let external = "85000000-0000-4000-8000-000000000002";
        let mut external_entity = scene.entities[other].clone();
        external_entity.parent = None;
        external_entity
            .components
            .get_mut(engine_features::UI_LAYOUT)
            .unwrap()["parent"] = Value::Null;
        scene.entities.insert(external.into(), external_entity);
        scene
            .entities
            .get_mut(other)
            .unwrap()
            .components
            .get_mut(engine_features::UI_LAYOUT)
            .unwrap()["parent"] = Value::Null;
        scene.entities.get_mut(other).unwrap().parent = None;
        scene.entities.get_mut(CHILD).unwrap().parent = Some(other.into());
        scene
            .entities
            .get_mut(CHILD)
            .unwrap()
            .components
            .get_mut(engine_features::UI_LAYOUT)
            .unwrap()["parent"] = json!(external);
        fs::write(&scene_path, serde_json::to_vec_pretty(&scene).unwrap()).unwrap();
        request["expected_scene_revision"] = json!(revision(&project));
        let error = project.prefab_operation("capture", request).unwrap_err();
        assert_eq!(error.code, "prefab_validation");
        assert!(!project.root().join("prefabs/rejected.prefab.json").exists());
        assert_eq!(
            prefab_operation_schema("capture")["properties"]["hierarchy"]["enum"],
            json!(["transform", "ui"])
        );
    }

    #[test]
    fn instantiate_rebase_capture_and_undo_use_guarded_scene_receipts() {
        let (_temp, project) = project();
        let source = project
            .prefab_operation("put", put("source-a", None, template("A")))
            .unwrap();
        let request = json!({"request_id":"instance-a","scene":"scene.json","expected_revision":revision(&project),"source":SOURCE,"instance":{"id":INSTANCE,"template_id":TEMPLATE,"transform":{"translation":[3,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"overrides":[{"op":"set_property","entity":CHILD,"component":"engine.transform3d@1","path":"/translation/0","value":7}]}});
        let receipt = project
            .prefab_operation("instantiate", request.clone())
            .unwrap();
        let child = receipt["prefab"]["entity_map"][CHILD]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(receipt["status"], "committed");
        let mut next = template("B");
        next.entities.get_mut(CHILD).unwrap().label = "Updated child".into();
        next.entities
            .get_mut(CHILD)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([9, 2, 0]);
        project
            .prefab_operation("put", put("source-b", source["revision"].as_str(), next))
            .unwrap();
        let rebase=project.prefab_operation("rebase",json!({"request_id":"rebase-a","scene":"scene.json","expected_revision":revision(&project),"source":SOURCE,"instance_id":INSTANCE})).unwrap();
        let snapshot = project.inspect("scene.json").unwrap();
        assert_eq!(
            snapshot["scene"]["entities"][&child]["label"],
            "Updated child"
        );
        assert_eq!(
            snapshot["scene"]["entities"][&child]["components"]["engine.transform3d@1"]["translation"],
            json!([7, 2, 0])
        );
        assert_eq!(
            snapshot["scene"]["entities"][INSTANCE]["components"]["engine.transform3d@1"]["translation"],
            json!([3., 0., 0.])
        );
        unfinish(&project, "instance-a");
        assert_eq!(
            project.prefab_operation("instantiate", request).unwrap(),
            receipt
        );
        let capture = json!({"request_id":"capture-a","path":"prefabs/captured.prefab.json","expected_revision":null,"scene":"scene.json","expected_scene_revision":revision(&project),"entity_ids":[child],"template_id":"83000000-0000-4000-8000-000000000000","label":"Captured"});
        let captured = project
            .prefab_operation("capture", capture.clone())
            .unwrap();
        assert_eq!(
            captured["template"]["entities"][&child]["parent"],
            Value::Null
        );
        assert_eq!(
            captured["template"]["entities"][&child]["components"]["engine.transform3d@1"]["translation"],
            json!([10., 2., 0.])
        );
        let undo = project
            .undo(
                "scene.json",
                rebase["transaction_id"].as_str().unwrap(),
                "undo-rebase".into(),
            )
            .unwrap();
        assert_eq!(undo["status"], "committed");
        // A completed capture retry returns its original observation after the source scene changes.
        assert_eq!(
            project
                .prefab_operation("capture", capture.clone())
                .unwrap(),
            captured
        );
        let mut stale = capture;
        stale["request_id"] = json!("stale-capture");
        stale["path"] = json!("prefabs/stale.prefab.json");
        assert_eq!(
            project.prefab_operation("capture", stale).unwrap_err().code,
            "prefab_conflict"
        );
    }
    #[test]
    fn invalid_parent_and_symlink_fail_before_scene_decision() {
        let (_temp, project) = project();
        project
            .prefab_operation("put", put("source", None, template("A")))
            .unwrap();
        let request = json!({"request_id":"bad-parent","scene":"scene.json","expected_revision":revision(&project),"source":SOURCE,"instance":{"id":INSTANCE,"template_id":TEMPLATE,"parent":"84000000-0000-4000-8000-000000000000"}});
        assert_eq!(
            project
                .prefab_operation("instantiate", request)
                .unwrap_err()
                .code,
            "prefab_validation"
        );
        assert!(!record_path(&project, "bad-parent").exists());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                project.root().join(SOURCE),
                project.root().join("linked.prefab.json"),
            )
            .unwrap();
            let mut request = put("symlink", None, template("A"));
            request["path"] = json!("linked.prefab.json");
            assert!(project.prefab_operation("put", request).is_err());
        }
    }
}
