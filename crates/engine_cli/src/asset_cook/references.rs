//! Shared reference rewriting for cooked assets, and safe removal of the source files
//! they supersede. A source is removed only once no project file still names it.

use super::{DiscoveredAsset, MAX_SCENE_BYTES, MIB, normalize_rel_path};
use crate::{
    CliError,
    project::{confined_path, is_scene_path},
    store::{atomic_write, read_bounded},
};
use engine_model::Scene;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

const MAX_REFERENCE_SCAN_DEPTH: usize = 32;
const MAX_REFERENCE_SCAN_ENTRIES: usize = 20_000;
pub(super) const MAX_REFERENCE_SCAN_BYTES: u64 = 256 * MIB;
/// Referencing files or scan problems listed per report entry.
const MAX_REPORTED_REFERENCES: usize = 8;
/// Binary media that never carries an authored asset reference.
const OPAQUE_EXTENSIONS: [&str; 12] = [
    "aac", "flac", "glb", "jpeg", "jpg", "ktx2", "mp3", "ogg", "opus", "png", "rig", "wav",
];

/// Replaces old asset IDs in one JSON value: `(value, id_map, depth, changed)`.
pub(super) type RewriteFn = fn(&mut Value, &BTreeMap<String, String>, usize, &mut bool);

/// A superseded source file left on disk because removing it could dangle a reference.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct RetainedEntry {
    pub old_id: String,
    pub path: String,
    pub bytes: u64,
    pub reason: String,
    /// Files still naming the asset, or the paths that prevented a complete scan.
    pub details: Vec<String>,
}

#[derive(Default)]
pub(super) struct ReferenceUpdate {
    pub scenes_updated: Vec<String>,
    pub retained: Vec<RetainedEntry>,
}

/// Every file of a project that may hold an authored reference, in a stable order.
#[derive(Default)]
pub(super) struct ProjectFiles {
    pub files: Vec<String>,
    /// What could not be listed; any entry retains every superseded asset.
    incomplete: Vec<String>,
    entries: usize,
}

/// The documents a cook may rewrite.
pub(super) struct ReferenceDocuments<'a> {
    pub root: &'a Path,
    /// Bounded discovery, always rewritten.
    pub scenes: &'a [String],
    pub prefabs: &'a [String],
    /// Files beyond bounded discovery. `None` for an export bundle, whose documents are all
    /// listed above and whose manifest is synchronized by the caller.
    pub project: Option<&'a ProjectFiles>,
}

impl ReferenceDocuments<'_> {
    /// Rewrite references to `superseded` assets, then remove those that nothing names.
    pub fn retire(
        &self,
        superseded: Vec<(String, &DiscoveredAsset)>,
        id_map: &BTreeMap<String, String>,
        rewrite: RewriteFn,
        dry_run: bool,
    ) -> Result<ReferenceUpdate, CliError> {
        let mut update = ReferenceUpdate::default();
        if id_map.is_empty() {
            return Ok(update);
        }
        let mut scan = ReferenceScan::new(&superseded);
        let mut visited = BTreeSet::new();
        for rel in self.scenes {
            let (changed, bytes) = rewrite_scene(self.root, rel, id_map, rewrite, dry_run)?;
            if changed {
                update.scenes_updated.push(rel.clone());
            }
            scan.search(rel, &bytes);
            visited.insert(rel.as_str());
        }
        for rel in self.prefabs {
            let (changed, bytes) = rewrite_json_doc(self.root, rel, id_map, rewrite, dry_run)?;
            if changed {
                update.scenes_updated.push(rel.clone());
            }
            scan.search(rel, &bytes);
            visited.insert(rel.as_str());
        }
        if let Some(project) = self.project {
            scan.incomplete.extend(project.incomplete.iter().cloned());
            scan.search_project(
                self.root,
                project,
                &visited,
                |rel| rewrite_scene(self.root, rel, id_map, rewrite, dry_run),
                &mut update.scenes_updated,
                MAX_REFERENCE_SCAN_BYTES,
            );
        }

        for (old_id, asset) in superseded {
            let blocker = self
                .project
                .and_then(|_| scan.blocker(&old_id, asset))
                .or_else(|| {
                    if dry_run {
                        return None;
                    }
                    let error = fs::remove_file(&asset.abs_path).err()?;
                    Some(("remove_failed", vec![error.to_string()]))
                });
            if let Some((reason, details)) = blocker {
                update.retained.push(RetainedEntry {
                    old_id,
                    path: asset.rel_path.clone(),
                    bytes: asset.bytes,
                    reason: reason.to_owned(),
                    details,
                });
            }
        }
        Ok(update)
    }
}

/// Total asset bytes once `cooked` `(old_path, new_path, bytes)` outputs are written and their
/// sources removed, unless retained. Sources can share one output, and it may already exist,
/// so each file counts once.
pub(super) fn asset_bytes_after<'a>(
    assets: &'a [DiscoveredAsset],
    cooked: impl Iterator<Item = (&'a str, &'a str, u64)> + Clone,
    retained: &[&[RetainedEntry]],
) -> u64 {
    let mut files: BTreeMap<&str, u64> = assets
        .iter()
        .map(|asset| (asset.rel_path.as_str(), asset.bytes))
        .collect();
    for (old_path, ..) in cooked.clone() {
        if !retained
            .iter()
            .copied()
            .flatten()
            .any(|kept| kept.path == old_path)
        {
            files.remove(old_path);
        }
    }
    for (_, new_path, bytes) in cooked {
        files.insert(new_path, bytes);
    }
    files.values().sum()
}

/// Fail-safe search for names of superseded assets in the project's raw file contents.
/// Anything that cannot be searched marks the scan incomplete, which retains every
/// superseded asset.
pub(super) struct ReferenceScan {
    ids: BTreeSet<String>,
    /// File names of superseded assets that are not named by content ID.
    names: BTreeSet<String>,
    found: BTreeMap<String, BTreeSet<String>>,
    pub(super) incomplete: Vec<String>,
}

impl ReferenceScan {
    pub(super) fn new(superseded: &[(String, &DiscoveredAsset)]) -> Self {
        Self {
            ids: superseded.iter().map(|(id, _)| id.clone()).collect(),
            names: superseded
                .iter()
                .filter(|(_, asset)| asset.asset_id.is_none())
                .map(|(_, asset)| file_name(&asset.rel_path).to_owned())
                .collect(),
            found: BTreeMap::new(),
            incomplete: Vec::new(),
        }
    }

    fn blocker(
        &self,
        old_id: &str,
        asset: &DiscoveredAsset,
    ) -> Option<(&'static str, Vec<String>)> {
        if let Some(files) = self
            .found
            .get(old_id)
            .or_else(|| self.found.get(file_name(&asset.rel_path)))
        {
            return Some(("still_referenced", files.iter().cloned().collect()));
        }
        (!self.incomplete.is_empty())
            .then(|| ("reference_scan_incomplete", self.incomplete.clone()))
    }

    fn record(&mut self, needle: &str, path: &str) {
        let files = self.found.entry(needle.to_owned()).or_default();
        if files.len() < MAX_REPORTED_REFERENCES {
            files.insert(path.to_owned());
        }
    }

    fn search(&mut self, path: &str, bytes: &[u8]) {
        let mut hits = BTreeSet::new();
        for run in bytes.split(|byte| !byte.is_ascii_hexdigit()) {
            for window in run.windows(64) {
                if let Ok(id) = std::str::from_utf8(window)
                    && self.ids.contains(id)
                {
                    hits.insert(id.to_owned());
                }
            }
        }
        if !self.names.is_empty() {
            let text = String::from_utf8_lossy(bytes);
            hits.extend(
                self.names
                    .iter()
                    .filter(|name| text.contains(name.as_str()))
                    .cloned(),
            );
        }
        for needle in hits {
            self.record(&needle, path);
        }
    }

    /// Search every remaining project file, rewriting scenes that bounded discovery missed.
    /// Prefabs outside discovery are only searched: rewriting one changes its pinned revision.
    pub(super) fn search_project(
        &mut self,
        root: &Path,
        project: &ProjectFiles,
        visited: &BTreeSet<&str>,
        rewrite: impl Fn(&str) -> Result<(bool, Vec<u8>), CliError>,
        scenes_updated: &mut Vec<String>,
        maximum_bytes: u64,
    ) {
        let mut total_bytes = 0u64;
        for rel in &project.files {
            if visited.contains(rel.as_str()) {
                continue;
            }
            let path = root.join(rel);
            let searched = if is_scene_path(&path) {
                rewrite(rel)
            } else {
                read_bounded(&path, MAX_SCENE_BYTES).map(|bytes| (false, bytes))
            };
            match searched {
                Ok((changed, bytes)) => {
                    if changed {
                        scenes_updated.push(rel.clone());
                    }
                    self.search(rel, &bytes);
                    total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                }
                Err(err) => mark_incomplete(&mut self.incomplete, rel, &err.message),
            }
            if total_bytes > maximum_bytes {
                mark_incomplete(
                    &mut self.incomplete,
                    rel,
                    "reference scan byte limit reached",
                );
                return;
            }
        }
    }
}

fn mark_incomplete(incomplete: &mut Vec<String>, path: &str, problem: &str) {
    if incomplete.len() < MAX_REPORTED_REFERENCES {
        incomplete.push(format!("{path}: {problem}"));
    }
}

impl ProjectFiles {
    pub fn list(root: &Path) -> Self {
        let mut project = Self::default();
        project.collect(root, root, 0);
        // Scenes pin archived prefab revisions, so these are live although hidden.
        let archives = root.join(".engine/prefabs");
        match fs::symlink_metadata(&archives) {
            Ok(meta) if meta.is_dir() => project.collect(root, &archives, 0),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => project.mark_incomplete(".engine/prefabs", "not a real directory"),
            Err(err) => project.mark_incomplete(".engine/prefabs", &err.to_string()),
        }
        project
    }

    fn mark_incomplete(&mut self, path: &str, problem: &str) {
        mark_incomplete(&mut self.incomplete, path, problem);
    }

    fn collect(&mut self, root: &Path, dir: &Path, depth: usize) {
        let dir_rel = normalize_rel_path(dir.strip_prefix(root).unwrap_or(dir));
        if depth > MAX_REFERENCE_SCAN_DEPTH {
            self.mark_incomplete(&dir_rel, "directory depth limit reached");
            return;
        }
        // Discovery treats every directory below these as authored content.
        let authored = matches!(
            dir_rel.split('/').next(),
            Some("scenes" | "prefabs" | ".engine")
        );
        let mut entries = match fs::read_dir(dir).and_then(Iterator::collect::<Result<Vec<_>, _>>) {
            Ok(entries) => entries,
            Err(err) => {
                self.mark_incomplete(&dir_rel, &err.to_string());
                return;
            }
        };
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            // The output names are only conventional at the root; deeper, they may be authored.
            let generated = matches!(name.as_ref(), "target" | "node_modules")
                || (depth == 0 && matches!(name.as_ref(), "dist" | "exports" | "test-results"));
            if name.starts_with('.') || (generated && !authored) {
                continue;
            }
            let path = entry.path();
            let rel = normalize_rel_path(path.strip_prefix(root).unwrap_or(&path));
            self.entries += 1;
            if self.entries > MAX_REFERENCE_SCAN_ENTRIES {
                self.mark_incomplete(&rel, "directory entry limit reached");
                return;
            }
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    // Exported packages carry their own copies of scenes and assets.
                    if authored || !path.join("export-manifest.json").is_file() {
                        self.collect(root, &path, depth + 1);
                    }
                }
                Ok(kind) if kind.is_file() => {
                    let opaque = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                        OPAQUE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str())
                    });
                    if !opaque {
                        self.files.push(rel);
                    }
                }
                Ok(_) => self.mark_incomplete(&rel, "symlink or special file is not followed"),
                Err(err) => self.mark_incomplete(&rel, &err.to_string()),
            }
        }
    }
}

fn file_name(rel_path: &str) -> &str {
    rel_path.rsplit('/').next().unwrap_or(rel_path)
}

/// A directory below the root with its own `engine.toml` is a separate project that
/// resolves IDs from its own `assets/`, where this cook writes nothing.
fn in_nested_project(root: &Path, rel_path: &str) -> bool {
    Path::new(rel_path)
        .ancestors()
        .skip(1)
        .filter(|dir| !dir.as_os_str().is_empty())
        .any(|dir| fs::symlink_metadata(root.join(dir).join("engine.toml")).is_ok())
}

/// Returns whether the scene changed, plus its bytes after the (possibly dry-run) rewrite.
/// Documents of a nested project are returned unchanged.
fn rewrite_scene(
    root: &Path,
    scene_rel: &str,
    id_map: &BTreeMap<String, String>,
    rewrite: RewriteFn,
    dry_run: bool,
) -> Result<(bool, Vec<u8>), CliError> {
    let path = confined_path(root, scene_rel, false)?;
    let bytes = read_bounded(&path, MAX_SCENE_BYTES)?;
    if in_nested_project(root, scene_rel) {
        return Ok((false, bytes));
    }
    let text = std::str::from_utf8(&bytes).map_err(|err| {
        CliError::new(
            "invalid_scene_utf8",
            format!("Scene {scene_rel} is not valid UTF-8: {err}"),
            json!({ "scene": scene_rel }),
        )
    })?;
    let Ok(mut scene) = serde_json::from_str::<Scene>(text) else {
        return rewrite_json_doc(root, scene_rel, id_map, rewrite, dry_run);
    };
    let mut changed = false;
    for entity in scene.entities.values_mut() {
        for component in entity.components.values_mut() {
            rewrite(component, id_map, 0, &mut changed);
        }
    }
    if !changed {
        return Ok((false, bytes));
    }
    let formatted = scene.to_pretty_json().map_err(crate::serialization_error)?;
    if !dry_run {
        atomic_write(&path, formatted.as_bytes())?;
    }
    Ok((true, formatted.into_bytes()))
}

fn rewrite_json_doc(
    root: &Path,
    doc_rel: &str,
    id_map: &BTreeMap<String, String>,
    rewrite: RewriteFn,
    dry_run: bool,
) -> Result<(bool, Vec<u8>), CliError> {
    let path = confined_path(root, doc_rel, false)?;
    let bytes = read_bounded(&path, MAX_SCENE_BYTES)?;
    if in_nested_project(root, doc_rel) {
        return Ok((false, bytes));
    }
    let Ok(mut doc) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok((false, bytes));
    };
    let mut changed = false;
    rewrite(&mut doc, id_map, 0, &mut changed);
    if !changed {
        return Ok((false, bytes));
    }
    let mut out = serde_json::to_string_pretty(&doc).map_err(crate::serialization_error)?;
    out.push('\n');
    if !dry_run {
        atomic_write(&path, out.as_bytes())?;
    }
    Ok((true, out.into_bytes()))
}
