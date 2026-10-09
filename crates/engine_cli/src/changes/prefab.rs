//! Read-only derivation of one observed prefab's complete scene rollout.
//! Archives authenticate generated baselines; only explicit scene writes leave
//! this module. Later evaluation and publication never read the archives again.
use crate::{
    CliError,
    asset_pipeline::graph,
    project::{Project, confined_path, relative_string},
    query::{ProjectObservation, require_observation},
    store::{digest, read_bounded},
    transaction::DocumentGuard,
};
use engine_features::{
    PREFAB_INSTANCE, PrefabLink, PrefabTemplate, prefab_revision, rebase_prefab,
};
use engine_model::{ComponentRegistry, Diagnostic, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

const MAX_INSTANCES: usize = 256;
const MAX_RETAINED_ROWS: usize = 32;
const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_FULL_REPORT_BYTES: usize = 1024 * 1024;
const MAX_SUMMARY_INSTANCE_BYTES: usize = 64 * 1024;

pub(super) fn limits() -> Value {
    json!({"instances":MAX_INSTANCES,"summary_instances":MAX_RETAINED_ROWS,
        "conflicts":MAX_RETAINED_ROWS,"archive_bytes":MAX_ARCHIVE_BYTES,
        "report_bytes":MAX_FULL_REPORT_BYTES,"summary_instance_bytes":MAX_SUMMARY_INSTANCE_BYTES,
        "scope":"all scene instances linked to one observed source; explicit overrides preserved; any conflict rejects the complete preparation"})
}

#[derive(Debug)]
pub(super) struct PreparedPrefabRebase {
    pub read_set: BTreeMap<String, DocumentGuard>,
    pub writes: BTreeMap<String, Option<Scene>>,
    pub world_roots: Vec<String>,
    pub report: PrefabRebaseReport,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PrefabRebaseReport {
    source: String,
    template_id: String,
    source_document_revision: String,
    template_revision: String,
    matched_instances: usize,
    rebased_instances: usize,
    current_instances: usize,
    changed_scenes: usize,
    instances: Vec<InstanceReport>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct InstanceReport {
    scene: String,
    instance_id: String,
    previous_template_revision: String,
    previous_document_revision: String,
    template_revision: String,
    status: String,
    // Counts describe generated children, excluding the preserved instance anchor.
    entities_before: usize,
    entities_after: usize,
    entities_added: usize,
    entities_removed: usize,
    entities_changed: usize,
    overrides: usize,
    anchor_changed: bool,
}

impl PrefabRebaseReport {
    pub(super) fn summary(&self) -> Value {
        let mut retained = 0;
        let mut bytes = 0;
        for instance in self.instances.iter().take(MAX_RETAINED_ROWS) {
            let size = serde_json::to_vec(instance)
                .expect("prefab instance report is JSON")
                .len();
            if bytes + size > MAX_SUMMARY_INSTANCE_BYTES {
                break;
            }
            bytes += size;
            retained += 1;
        }
        json!({
            "source":self.source,"template_id":self.template_id,
            "source_document_revision":self.source_document_revision,
            "template_revision":self.template_revision,
            "matched_instances":self.matched_instances,"rebased_instances":self.rebased_instances,
            "current_instances":self.current_instances,"changed_scenes":self.changed_scenes,
            "instances":self.instances[..retained],
            "omitted_instances":self.instances.len()-retained,
            "truncated":retained<self.instances.len(),
            "full_report_sha256":engine_core::canonical_hash(self).expect("bounded prefab report is canonical JSON"),
            "full_report_hash_encoding":"engine canonical JSON",
            "entity_count_scope":"generated children; instance anchors are reported separately"
        })
    }
}

pub(super) fn prepare(
    project: &Project,
    observation: &ProjectObservation,
    source: &str,
) -> Result<PreparedPrefabRebase, CliError> {
    let _guard = project.observation_guard()?;
    let graph = graph::observe(project)?;
    require_observation(project, &graph, observation)?;
    let source_path = confined_path(project.root(), source, false)?;
    if relative_string(project.root(), &source_path)? != source
        || !graph.prefabs.contains_key(source)
    {
        return Err(CliError::new(
            "invalid_prefab_source",
            "Source must exactly name an observed canonical prefab path",
            json!({"source":source}),
        ));
    }
    let target = template(&graph.prefabs[source]);
    let target_revision = prefab_revision(&target);
    let source_revision = graph.read_set[source]
        .revision
        .as_ref()
        .expect("inventoried prefab exists");
    let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
    let mut conflicts = Conflicts::default();
    let matches = find_instances(&graph.scenes, source, &target.id, &mut conflicts)?;
    if matches.is_empty() {
        conflicts.require_empty(source)?;
        return Err(noop(source, "no_instances"));
    }

    let mut archives = Archives::default();
    let mut candidates = BTreeMap::new();
    let mut instances = Vec::new();
    for (scene_path, instance_id, link) in &matches {
        // Current instances still pass through rebase: this verifies generated
        // children and catches local edits instead of treating revision as proof.
        let (old, old_document_revision) = if link.template_revision == target_revision {
            (&target, source_revision)
        } else {
            match archives.get(project.root(), &link.template_revision, &registry)? {
                Ok(archive) => (&archive.template, &archive.document_revision),
                Err(cause) => {
                    conflicts.push(scene_path, instance_id, cause.clone());
                    continue;
                }
            }
        };
        let before = candidates
            .get(scene_path)
            .unwrap_or(&graph.scenes[scene_path]);
        match rebase_prefab(old, &target, before, instance_id, &registry) {
            Ok(after) => {
                instances.push(instance_report(
                    scene_path,
                    instance_id,
                    link,
                    old_document_revision,
                    before,
                    &after,
                )?);
                candidates.insert(scene_path.clone(), after);
            }
            Err(diagnostics) => {
                for diagnostic in diagnostics {
                    conflicts.push(scene_path, instance_id, Cause::diagnostic(&diagnostic));
                }
            }
        }
    }
    // Rebase validates each scene structurally. Asset admission also checks
    // newly inherited fields, including references declared by game plugins.
    let catalog = registry.catalog();
    for (path, scene) in &candidates {
        reject_removed_references(path, &graph.scenes[path], scene, &catalog, &mut conflicts);
        if let Err(cause) = project.validate_assets(scene) {
            conflicts.push(path, "", Cause::error(&cause));
        }
    }
    conflicts.require_empty(source)?;
    let mut writes = BTreeMap::new();
    for (path, scene) in candidates {
        if engine_core::canonical_hash(&scene).map_err(crate::runtime_error)?
            != engine_core::canonical_hash(&graph.scenes[&path]).map_err(crate::runtime_error)?
        {
            writes.insert(path, Some(scene));
        }
    }
    if writes.is_empty() {
        return Err(noop(source, "already_current"));
    }
    let current_instances = instances
        .iter()
        .filter(|row| row.status == "current")
        .count();
    let report = PrefabRebaseReport {
        source: source.into(),
        template_id: target.id,
        source_document_revision: source_revision.clone(),
        template_revision: target_revision,
        matched_instances: matches.len(),
        rebased_instances: instances.len() - current_instances,
        current_instances,
        changed_scenes: writes.len(),
        instances,
    };
    if serde_json::to_vec(&report)
        .map_err(crate::serialization_error)?
        .len()
        > MAX_FULL_REPORT_BYTES
    {
        return Err(limit("Prefab rollout report exceeds 1 MiB"));
    }
    Ok(PreparedPrefabRebase {
        read_set: graph.read_set,
        writes,
        world_roots: graph.world_roots,
        report,
    })
}

fn find_instances(
    scenes: &BTreeMap<String, Scene>,
    source: &str,
    template_id: &str,
    conflicts: &mut Conflicts,
) -> Result<Vec<(String, String, PrefabLink)>, CliError> {
    let mut matches = Vec::new();
    for (path, scene) in scenes {
        for (id, entity) in &scene.entities {
            let Some(value) = entity.components.get(PREFAB_INSTANCE) else {
                continue;
            };
            let link: PrefabLink =
                serde_json::from_value(value.clone()).map_err(crate::serialization_error)?;
            if link.source.as_deref() == Some(source) {
                if matches.len() == MAX_INSTANCES {
                    return Err(limit("Prefab rollout matches more than 256 instances"));
                }
                matches.push((path.clone(), id.clone(), link));
            } else if link.template_id == template_id {
                // Older instantiate callers could store an aliased source. A
                // UUID is evidence of ambiguity, never permission to retarget it.
                conflicts.push(
                    path,
                    id,
                    Cause::diagnostic(&Diagnostic::new(
                        "ambiguous_prefab_source",
                        format!("/entities/{id}/components/{PREFAB_INSTANCE}/source"),
                        "This template's instance has a missing or different source; repair its provenance explicitly before a complete rollout",
                    )),
                );
            }
        }
    }
    Ok(matches)
}

fn instance_report(
    scene_path: &str,
    id: &str,
    before_link: &PrefabLink,
    old_document_revision: &str,
    before: &Scene,
    after: &Scene,
) -> Result<InstanceReport, CliError> {
    let after_link: PrefabLink =
        serde_json::from_value(after.entities[id].components[PREFAB_INSTANCE].clone())
            .map_err(crate::serialization_error)?;
    let old = &before_link.entity_map;
    let new = &after_link.entity_map;
    let mut changed = 0;
    for (local_id, generated_id) in new {
        if old.contains_key(local_id)
            && engine_core::canonical_hash(&before.entities[generated_id])
                .map_err(crate::runtime_error)?
                != engine_core::canonical_hash(&after.entities[generated_id])
                    .map_err(crate::runtime_error)?
        {
            changed += 1;
        }
    }
    Ok(InstanceReport {
        scene: scene_path.into(),
        instance_id: id.into(),
        previous_template_revision: before_link.template_revision.clone(),
        previous_document_revision: old_document_revision.into(),
        template_revision: after_link.template_revision.clone(),
        status: if before_link.template_revision == after_link.template_revision {
            "current"
        } else {
            "rebased"
        }
        .into(),
        entities_before: old.len(),
        entities_after: new.len(),
        entities_added: new.keys().filter(|id| !old.contains_key(*id)).count(),
        entities_removed: old.keys().filter(|id| !new.contains_key(*id)).count(),
        entities_changed: changed,
        overrides: before_link.overrides.len(),
        anchor_changed: engine_core::canonical_hash(&before.entities[id])
            .map_err(crate::runtime_error)?
            != engine_core::canonical_hash(&after.entities[id]).map_err(crate::runtime_error)?,
    })
}

fn template(scene: &Scene) -> PrefabTemplate {
    PrefabTemplate {
        schema_version: scene.schema_version,
        id: scene.id.clone(),
        label: scene.label.clone(),
        entities: scene.entities.clone(),
    }
}

/// Typed field validation need not enforce entity existence. Check declared
/// references in the completed scene before deleting a generated target; an
/// arbitrary UUID-looking string remains ordinary game data. Checking after all
/// replacements also permits a referencing component to disappear in this plan.
fn reject_removed_references(
    scene_path: &str,
    before: &Scene,
    after: &Scene,
    catalog: &Value,
    conflicts: &mut Conflicts,
) {
    for (id, entity) in &after.entities {
        for (name, component) in &entity.components {
            let Some(paths) = catalog["components"][name]["entity_references"].as_array() else {
                continue;
            };
            for pointer in paths.iter().filter_map(Value::as_str) {
                let Some(value) = component.pointer(pointer) else {
                    continue;
                };
                let path = format!(
                    "/entities/{id}/components/{}{pointer}",
                    name.replace('~', "~0").replace('/', "~1")
                );
                let mut check = |value: &Value, path: &str| {
                    if let Some(target) = value.as_str()
                        && before.entities.contains_key(target)
                        && !after.entities.contains_key(target)
                    {
                        conflicts.push(scene_path, "", Cause::diagnostic(&Diagnostic::new(
                            "prefab_removed_reference", path,
                            format!("Declared entity reference targets removed prefab entity {target}"),
                        )));
                    }
                };
                if let Some(values) = value.as_array() {
                    for (index, value) in values.iter().enumerate() {
                        check(value, &format!("{path}/{index}"));
                    }
                } else {
                    check(value, &path);
                }
            }
        }
    }
}

struct Archive {
    template: PrefabTemplate,
    document_revision: String,
}

#[derive(Default)]
struct Archives {
    bytes: usize,
    entries: BTreeMap<String, Result<Archive, Cause>>,
}

impl Archives {
    fn get(
        &mut self,
        root: &Path,
        revision: &str,
        registry: &ComponentRegistry,
    ) -> Result<&Result<Archive, Cause>, CliError> {
        if !self.entries.contains_key(revision) {
            let result = self.read(root, revision, registry);
            match result {
                Err(cause) if cause.code == "change_limit" => return Err(cause),
                result => {
                    self.entries.insert(
                        revision.into(),
                        result.map_err(|cause| Cause::error(&cause)),
                    );
                }
            }
        }
        Ok(&self.entries[revision])
    }

    fn read(
        &mut self,
        root: &Path,
        revision: &str,
        registry: &ComponentRegistry,
    ) -> Result<Archive, CliError> {
        if revision.len() != 64
            || !revision
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(archive_error(
                "Prefab archive revision must be lowercase SHA-256",
            ));
        }
        let engine = root.join(".engine");
        let history = engine.join("prefabs");
        // Unlike content::history, these checks never create archive directories,
        // lock files or missing history. Every traversed ancestor rejects symlinks.
        for directory in [&engine, &history] {
            let metadata =
                fs::symlink_metadata(directory).map_err(|error| CliError::io(directory, error))?;
            if !metadata.is_dir() {
                return Err(archive_error(
                    "Prefab history must contain only real directories",
                ));
            }
        }
        let path = history.join(format!("{revision}.json"));
        let metadata = fs::symlink_metadata(&path).map_err(|error| CliError::io(&path, error))?;
        if !metadata.is_file() {
            return Err(archive_error(
                "Prefab archive must be a regular file, never a symlink",
            ));
        }
        if metadata.len() > engine_model::MAX_JSON_BYTES as u64 {
            return Err(archive_error("Prefab archive exceeds 8 MiB"));
        }
        if metadata.len() > (MAX_ARCHIVE_BYTES - self.bytes) as u64 {
            return Err(limit(
                "Unique prefab archives exceed the 64 MiB preparation budget",
            ));
        }
        let bytes = read_bounded(&path, engine_model::MAX_JSON_BYTES as u64)?;
        if bytes.len() > MAX_ARCHIVE_BYTES - self.bytes {
            return Err(limit(
                "Unique prefab archives exceed the 64 MiB preparation budget",
            ));
        }
        self.bytes += bytes.len();
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| archive_error("Prefab archive is not UTF-8"))?;
        let scene = Scene::from_json_with_registry(text, registry).map_err(|diagnostics| {
            CliError::new(
                "prefab_archive_corrupt",
                "Prefab archive is not a valid template",
                json!({"diagnostics":diagnostics}),
            )
        })?;
        let template = template(&scene);
        if prefab_revision(&template) != revision {
            return Err(archive_error(
                "Prefab archive content does not match its semantic revision",
            ));
        }
        Ok(Archive {
            template,
            document_revision: digest(&bytes),
        })
    }
}

fn archive_error(message: &str) -> CliError {
    CliError::new("prefab_archive_corrupt", message, json!({}))
}

fn limit(message: &str) -> CliError {
    CliError::new(
        "change_limit",
        message,
        json!({"instances":MAX_INSTANCES,
        "archive_bytes":MAX_ARCHIVE_BYTES,"report_bytes":MAX_FULL_REPORT_BYTES}),
    )
}

fn noop(source: &str, reason: &str) -> CliError {
    CliError::new(
        "change_prefab_noop",
        "Prefab rollout has no scene changes",
        json!({"source":source,"reason":reason}),
    )
}

#[derive(Clone, Serialize)]
struct Cause {
    code: String,
    path: String,
    message: String,
    truncated: bool,
    original_sha256: String,
    original_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<Value>,
    details_omitted: bool,
}

impl Cause {
    fn diagnostic(diagnostic: &Diagnostic) -> Self {
        Self::new(
            &diagnostic.code,
            &diagnostic.path,
            &diagnostic.message,
            diagnostic,
        )
    }

    fn error(error: &CliError) -> Self {
        let mut cause = Self::new(
            &error.code,
            error.details["path"].as_str().unwrap_or(""),
            &error.message,
            error,
        );
        if serde_json::to_vec(&error.details)
            .expect("error details are JSON")
            .len()
            <= 1024
        {
            cause.details = Some(error.details.clone());
        } else {
            cause.details_omitted = true;
            cause.truncated = true;
        }
        cause
    }

    fn new(code: &str, path: &str, message: &str, original: &impl Serialize) -> Self {
        let bytes = serde_json::to_vec(original).expect("diagnostic is JSON");
        let (code, code_truncated) = bounded_text(code, 128);
        let (path, path_truncated) = bounded_text(path, 512);
        let (message, message_truncated) = bounded_text(message, 512);
        Self {
            code,
            path,
            message,
            truncated: code_truncated || path_truncated || message_truncated,
            original_sha256: digest(&bytes),
            original_bytes: bytes.len(),
            details: None,
            details_omitted: false,
        }
    }
}

#[derive(Serialize)]
struct InstanceConflict {
    scene: String,
    scene_truncated: bool,
    instance_id: String,
    #[serde(flatten)]
    cause: Cause,
}

#[derive(Default)]
struct Conflicts {
    count: usize,
    retained: Vec<InstanceConflict>,
}

impl Conflicts {
    fn push(&mut self, scene: &str, instance_id: &str, cause: Cause) {
        self.count += 1;
        if self.retained.len() < MAX_RETAINED_ROWS {
            let (scene, scene_truncated) = bounded_text(scene, 1024);
            self.retained.push(InstanceConflict {
                scene,
                scene_truncated,
                instance_id: instance_id.into(),
                cause,
            });
        }
    }

    fn require_empty(self, source: &str) -> Result<(), CliError> {
        if self.count == 0 {
            Ok(())
        } else {
            Err(CliError::new(
                "change_prefab_conflict",
                "The complete prefab rollout was rejected; resolve all instance conflicts before preparing again",
                json!({"source":source,"conflict_count":self.count,"retained_conflicts":self.retained.len(),
                    "omitted_conflicts":self.count-self.retained.len(),"truncated":self.count>self.retained.len(),
                    "conflicts":self.retained}),
            ))
        }
    }
}

/// Bound JSON-encoded bytes as well as UTF-8 bytes, including hostile control
/// characters. This keeps the doubled MCP envelope within its compact limit.
fn bounded_text(text: &str, maximum: usize) -> (String, bool) {
    let mut encoded = 2;
    let mut end = 0;
    for (index, character) in text.char_indices() {
        let length = match character {
            '"' | '\\' => 2,
            character if character <= '\u{1f}' => 6,
            character => character.len_utf8(),
        };
        if encoded + length > maximum {
            break;
        }
        encoded += length;
        end = index + character.len_utf8();
    }
    (text[..end].into(), end < text.len())
}

#[cfg(test)]
#[path = "prefab_tests.rs"]
mod tests;
