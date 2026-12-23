//! Read-only derivation of one observed prefab dependency's complete scene rollout.
//! Archives authenticate generated baselines; only explicit scene writes leave
//! this module. Later evaluation and publication never read the archives again.
use crate::{
    CliError,
    asset_pipeline::graph,
    content::composition::PrefabResolver,
    query::{ProjectObservation, require_observation},
    store::{digest, read_bounded},
    transaction::DocumentGuard,
};
use engine_cli_core::{confined_path, relative_string};
use engine_features::{
    PREFAB_COMPOSITION, PREFAB_INSTANCE, PrefabCompositionLink, PrefabLink, PrefabSourceReference,
    PrefabTemplate, ResolvedPrefab, prefab_revision, rebase_prefab_candidate,
    rebase_resolved_prefab_candidate,
};
use engine_model::{ComponentRegistry, Diagnostic, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path, sync::Arc};

pub const MAX_INSTANCES: usize = 256;
pub const MAX_RETAINED_ROWS: usize = 32;
pub const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_FULL_REPORT_BYTES: usize = 1024 * 1024;
pub const MAX_SUMMARY_INSTANCE_BYTES: usize = 64 * 1024;

pub fn limits() -> Value {
    json!({"instances":MAX_INSTANCES,"summary_instances":MAX_RETAINED_ROWS,
        "conflicts":MAX_RETAINED_ROWS,"archive_bytes":MAX_ARCHIVE_BYTES,
        "report_bytes":MAX_FULL_REPORT_BYTES,"summary_instance_bytes":MAX_SUMMARY_INSTANCE_BYTES,
        "scope":"all scene instances whose current or recorded source closure includes one observed source; explicit pins, parameters and overrides preserved; any conflict rejects the complete preparation"})
}

#[derive(Debug)]
pub struct PreparedPrefabRebase {
    pub read_set: BTreeMap<String, DocumentGuard>,
    pub writes: BTreeMap<String, Option<Scene>>,
    pub world_roots: Vec<String>,
    pub report: PrefabRebaseReport,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PrefabRebaseReport {
    pub source: String,
    pub template_id: String,
    pub source_document_revision: String,
    pub template_revision: String,
    pub matched_instances: usize,
    pub rebased_instances: usize,
    pub current_instances: usize,
    pub changed_scenes: usize,
    pub instances: Vec<InstanceReport>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InstanceReport {
    pub scene: String,
    pub instance_id: String,
    pub previous_template_revision: String,
    pub previous_document_revision: Option<String>,
    pub template_revision: String,
    // Historical candidate hashes include this report. Absent composition-era
    // fields must remain absent when old reports are decoded and serialized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_source_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependencies_before: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependencies_after: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_dependency_revisions_before: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_dependency_revisions_after: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<usize>,
    pub status: String,
    // Counts describe generated children, excluding the preserved instance anchor.
    pub entities_before: usize,
    pub entities_after: usize,
    pub entities_added: usize,
    pub entities_removed: usize,
    pub entities_changed: usize,
    pub overrides: usize,
    pub anchor_changed: bool,
}

impl PrefabRebaseReport {
    pub fn summary(&self) -> Value {
        let mut retained = 0;
        let mut bytes = 0;
        for instance in self.instances.iter().take(MAX_RETAINED_ROWS) {
            let size =
                crate::store::json_byte_len(instance).expect("prefab instance report is JSON");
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

pub fn prepare(
    project: &dyn crate::ChangesHost,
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
    let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
    let mut resolver = PrefabResolver::from_sources(project, &graph.prefab_sources)?;
    let selected = resolver.current(source)?.resolved;
    let target_revision = prefab_revision(&selected.template);
    let source_revision = graph.read_set[source]
        .revision
        .as_ref()
        .expect("inventoried prefab exists");
    let mut conflicts = Conflicts::default();
    let matches = find_instances(
        &graph,
        source,
        &selected.template.id,
        &mut resolver,
        &mut conflicts,
    )?;
    if matches.is_empty() {
        conflicts.require_empty(source)?;
        return Err(noop(source, "no_instances"));
    }

    let mut archives = Archives::default();
    let mut candidates = BTreeMap::new();
    let mut instances = Vec::new();
    for matched in &matches {
        let scene_path = &matched.scene;
        let instance_id = &matched.instance_id;
        let link = &matched.link;
        // Recorded source pins reconstruct the previous base. Looking up the
        // latest child here would silently rewrite the comparison baseline.
        let (old, old_document_revision) = if let Some(metadata) = &matched.metadata {
            match resolver.revision(&metadata.root.path, &metadata.root.revision) {
                Ok(loaded) => (loaded.resolved, None),
                Err(error) if error.code == "prefab_limit" => return Err(limit(&error.message)),
                Err(error) => {
                    conflicts.push(scene_path, instance_id, Cause::error(&error));
                    continue;
                }
            }
        } else if link.template_revision == prefab_revision(&matched.current.template) {
            (
                matched.current.as_ref().clone(),
                graph.read_set[&matched.current.root.path].revision.clone(),
            )
        } else {
            match archives.get(project.root(), &link.template_revision, &registry)? {
                Ok(archive) => (
                    legacy_resolved(&archive.template, &matched.current.root.path),
                    Some(archive.document_revision.clone()),
                ),
                Err(cause) => {
                    conflicts.push(scene_path, instance_id, cause.clone());
                    continue;
                }
            }
        };
        if archives.bytes.saturating_add(resolver.read_bytes()) > MAX_ARCHIVE_BYTES {
            return Err(limit(
                "Unique prefab source and archive reads exceed the 64 MiB preparation budget",
            ));
        }
        let before = candidates
            .get(scene_path)
            .unwrap_or(&graph.scenes[scene_path]);
        // Keep the historical flat wire format for ordinary flat instances.
        // Composed sources retain separate parameter and explicit-override intent.
        let composed = matched.metadata.is_some()
            || graph.prefab_sources[&matched.current.root.path]
                .composition
                .is_some();
        let rebased = if composed {
            rebase_resolved_prefab_candidate(&old, &matched.current, before, instance_id, &registry)
        } else {
            rebase_prefab_candidate(
                &old.template,
                &matched.current.template,
                before,
                instance_id,
                &registry,
            )
        };
        match rebased {
            Ok(after) => {
                instances.push(instance_report(
                    matched,
                    source,
                    &old,
                    &old_document_revision,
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
    if archives.bytes.saturating_add(resolver.read_bytes()) > MAX_ARCHIVE_BYTES {
        return Err(limit(
            "Unique prefab source and archive reads exceed the 64 MiB preparation budget",
        ));
    }
    // Validate each completed scene once, after every independent root has been
    // replaced. Intermediate mixed generations are not publication candidates.
    let catalog = registry.catalog();
    for (path, scene) in &candidates {
        for diagnostic in scene.validate_with_registry(&registry) {
            conflicts.push(path, "", Cause::diagnostic(&diagnostic));
        }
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
    let current_instances = instances
        .iter()
        .filter(|row| row.status == "current")
        .count();
    let report = PrefabRebaseReport {
        source: source.into(),
        template_id: selected.template.id,
        source_document_revision: source_revision.clone(),
        template_revision: target_revision,
        matched_instances: matches.len(),
        rebased_instances: instances.len() - current_instances,
        current_instances,
        changed_scenes: writes.len(),
        instances,
    };
    if crate::store::json_byte_len(&report)? > MAX_FULL_REPORT_BYTES {
        return Err(limit("Prefab rollout report exceeds 1 MiB"));
    }
    if writes.is_empty() {
        let retained_old_pin = matches.iter().any(|matched| {
            matched.current.dependencies.iter().any(|reference| {
                reference.path == source && reference.revision != selected.root.revision
            })
        });
        let mut error = noop(
            source,
            if retained_old_pin {
                "pinned_dependencies_unchanged"
            } else {
                "already_current"
            },
        );
        error.details["prefab_rebase"] = report.summary();
        if retained_old_pin {
            error.details["pin_policy"] = json!(
                "Dependency revisions remain pinned until the owning source explicitly changes its reference; updating a child source does not update parent pins"
            );
        }
        return Err(error);
    }
    Ok(PreparedPrefabRebase {
        read_set: graph.read_set,
        writes,
        world_roots: graph.world_roots,
        report,
    })
}

struct MatchedInstance {
    scene: String,
    instance_id: String,
    link: PrefabLink,
    metadata: Option<PrefabCompositionLink>,
    current: Arc<ResolvedPrefab>,
    selection: String,
}

fn find_instances(
    graph: &graph::AssetGraph,
    source: &str,
    template_id: &str,
    resolver: &mut PrefabResolver<'_>,
    conflicts: &mut Conflicts,
) -> Result<Vec<MatchedInstance>, CliError> {
    let mut matches = Vec::new();
    let mut current_roots = BTreeMap::new();
    for (path, scene) in &graph.scenes {
        for (id, entity) in &scene.entities {
            let Some(value) = entity.components.get(PREFAB_INSTANCE) else {
                continue;
            };
            let link: PrefabLink =
                serde_json::from_value(value.clone()).map_err(crate::serialization_error)?;
            let metadata: Option<PrefabCompositionLink> = entity
                .components
                .get(PREFAB_COMPOSITION)
                .map(|value| serde_json::from_value(value.clone()))
                .transpose()
                .map_err(crate::serialization_error)?;
            let root_path = link.source.as_deref();
            let direct = root_path == Some(source);
            let recorded = metadata.as_ref().is_some_and(|metadata| {
                metadata
                    .dependencies
                    .iter()
                    .any(|reference| reference.path == source)
            });
            let current = if let Some(root) =
                root_path.filter(|root| graph.prefab_sources.contains_key(*root))
            {
                if !current_roots.contains_key(root) {
                    current_roots
                        .insert(root.to_owned(), Arc::new(resolver.current(root)?.resolved));
                }
                current_roots.get(root)
            } else {
                None
            };
            let inherited = current.is_some_and(|resolved| {
                resolved
                    .dependencies
                    .iter()
                    .any(|reference| reference.path == source)
            });
            if direct || recorded || inherited {
                if matches.len() == MAX_INSTANCES {
                    return Err(limit("Prefab rollout matches more than 256 instances"));
                }
                let Some(current) = current else {
                    conflicts.push(path, id, Cause::diagnostic(&Diagnostic::new("missing_prefab_source",
                        format!("/entities/{id}/components/{PREFAB_INSTANCE}/source"),
                        "A matched instance's root source is missing from the observed inventory")));
                    continue;
                };
                matches.push(MatchedInstance {
                    scene: path.clone(),
                    instance_id: id.clone(),
                    link,
                    metadata,
                    current: current.clone(),
                    selection: if direct {
                        "direct"
                    } else if recorded && inherited {
                        "recorded_and_current_dependency"
                    } else if recorded {
                        "recorded_dependency"
                    } else {
                        "current_dependency"
                    }
                    .into(),
                });
            } else if link.template_id == template_id {
                // UUID equality detects ambiguity; it never grants permission
                // to adopt another path or repair missing provenance silently.
                conflicts.push(path,id,Cause::diagnostic(&Diagnostic::new("ambiguous_prefab_source",
                    format!("/entities/{id}/components/{PREFAB_INSTANCE}/source"),
                    "This template's instance has a missing or different source; repair its provenance explicitly before a complete rollout")));
            }
        }
    }
    Ok(matches)
}

fn legacy_resolved(template: &PrefabTemplate, path: &str) -> ResolvedPrefab {
    let root = PrefabSourceReference {
        path: path.into(),
        revision: prefab_revision(template),
    };
    ResolvedPrefab {
        template: template.clone(),
        dependencies: vec![root.clone()],
        root,
        parameters: BTreeMap::new(),
        provenance: BTreeMap::new(),
    }
}

fn instance_report(
    matched: &MatchedInstance,
    selected_source: &str,
    previous: &ResolvedPrefab,
    old_document_revision: &Option<String>,
    before: &Scene,
    after: &Scene,
) -> Result<InstanceReport, CliError> {
    let id = &matched.instance_id;
    let before_link = &matched.link;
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
    let anchor_changed = engine_core::canonical_hash(&before.entities[id])
        .map_err(crate::runtime_error)?
        != engine_core::canonical_hash(&after.entities[id]).map_err(crate::runtime_error)?;
    let revisions = |resolved: &ResolvedPrefab| {
        resolved
            .dependencies
            .iter()
            .filter(|reference| reference.path == selected_source)
            .map(|reference| reference.revision.clone())
            .collect()
    };
    Ok(InstanceReport {
        scene: matched.scene.clone(),
        instance_id: id.clone(),
        previous_template_revision: before_link.template_revision.clone(),
        previous_document_revision: old_document_revision.clone(),
        template_revision: after_link.template_revision.clone(),
        root_source: Some(matched.current.root.path.clone()),
        previous_source_revision: Some(previous.root.revision.clone()),
        source_revision: Some(matched.current.root.revision.clone()),
        selection: Some(matched.selection.clone()),
        dependencies_before: Some(previous.dependencies.len()),
        dependencies_after: Some(matched.current.dependencies.len()),
        selected_dependency_revisions_before: Some(revisions(previous)),
        selected_dependency_revisions_after: Some(revisions(&matched.current)),
        parameters: Some(
            matched
                .metadata
                .as_ref()
                .map_or(0, |metadata| metadata.parameters.len()),
        ),
        status: if anchor_changed || old != new || changed > 0 {
            "rebased"
        } else {
            "current"
        }
        .into(),
        entities_before: old.len(),
        entities_after: new.len(),
        entities_added: new.keys().filter(|id| !old.contains_key(*id)).count(),
        entities_removed: old.keys().filter(|id| !new.contains_key(*id)).count(),
        entities_changed: changed,
        overrides: matched
            .metadata
            .as_ref()
            .map_or(before_link.overrides.len(), |metadata| {
                metadata.overrides.len()
            }),
        anchor_changed,
    })
}

pub fn template(scene: &Scene) -> PrefabTemplate {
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

pub struct Archive {
    pub template: PrefabTemplate,
    pub document_revision: String,
}

#[derive(Default)]
pub struct Archives {
    pub bytes: usize,
    pub entries: BTreeMap<String, Result<Archive, Cause>>,
}

impl Archives {
    pub fn get(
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
pub struct Cause {
    pub code: String,
    pub path: String,
    pub message: String,
    pub truncated: bool,
    pub original_sha256: String,
    pub original_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
    pub details_omitted: bool,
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

    pub fn error(error: &CliError) -> Self {
        let mut cause = Self::new(
            &error.code,
            error.details["path"].as_str().unwrap_or(""),
            &error.message,
            error,
        );
        if crate::store::json_byte_len(&error.details).expect("error details are JSON") <= 1024 {
            cause.details = Some(error.details.clone());
        } else {
            cause.details_omitted = true;
            cause.truncated = true;
        }
        cause
    }

    fn new(code: &str, path: &str, message: &str, original: &impl Serialize) -> Self {
        let (original_sha256, original_bytes) =
            crate::store::json_digest_and_len(original).expect("diagnostic is JSON");
        let (code, code_truncated) = bounded_text(code, 128);
        let (path, path_truncated) = bounded_text(path, 512);
        let (message, message_truncated) = bounded_text(message, 512);
        Self {
            code,
            path,
            message,
            truncated: code_truncated || path_truncated || message_truncated,
            original_sha256,
            original_bytes,
            details: None,
            details_omitted: false,
        }
    }
}

#[derive(Serialize)]
pub struct InstanceConflict {
    scene: String,
    scene_truncated: bool,
    instance_id: String,
    #[serde(flatten)]
    cause: Cause,
}

#[derive(Default)]
pub struct Conflicts {
    pub count: usize,
    pub retained: Vec<InstanceConflict>,
}

impl Conflicts {
    pub fn push(&mut self, scene: &str, instance_id: &str, cause: Cause) {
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

    pub fn require_empty(self, source: &str) -> Result<(), CliError> {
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
