//! Bounded, read-only resolution of pinned prefab source closures. Source archives
//! and expanded baselines occupy separate namespaces: their hashes describe
//! different contracts even when a legacy flat source shares the same digest.

use super::{archive, directory, prefab_path, regular, validation};
use crate::{
    CliError,
    store::{atomic_write_new, digest, read_bounded},
};
use engine_cli_core::DocumentGuard;
use engine_features::{
    PinnedPrefabSource, PrefabSource, ResolvedPrefab, prefab_source_revision, resolve_prefab,
};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

fn revision_of(source: &PrefabSource) -> Result<String, CliError> {
    prefab_source_revision(source).map_err(crate::runtime_error)
}

const MAX_READ_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone)]
pub struct LoadedPrefab {
    pub source: PrefabSource,
    pub source_revision: String,
    pub resolved: ResolvedPrefab,
    /// Exact current-file guards, including a current file consulted before an
    /// archived pinned version was selected. Archive content is hash verified.
    pub guards: BTreeMap<String, DocumentGuard>,
    pub sources: BTreeMap<String, PinnedPrefabSource>,
}

pub fn parse_source_bytes(bytes: &[u8]) -> Result<PrefabSource, CliError> {
    if bytes.len() > engine_features::MAX_PREFAB_SOURCE_BYTES {
        return Err(CliError::new(
            "size_limit",
            "Prefab source exceeds 8 MiB",
            json!({}),
        ));
    }
    let source = engine_features::parse_prefab_source(
        std::str::from_utf8(bytes)
            .map_err(|error| CliError::new("invalid_prefab", error.to_string(), json!({})))?,
    )
    .map_err(validation)?;
    Ok(source)
}

/// Reuse one resolver across a rollout so unique file bytes share a cumulative
/// budget. No directories are created and no game callbacks execute here.
pub struct PrefabResolver<'a> {
    project: &'a dyn crate::authoring::AuthoringHost,
    current: BTreeMap<String, (PrefabSource, String)>,
    archives: BTreeMap<String, PrefabSource>,
    read_bytes: usize,
}

impl<'a> PrefabResolver<'a> {
    pub fn read_bytes(&self) -> usize {
        self.read_bytes
    }

    pub fn new(project: &'a dyn crate::authoring::AuthoringHost) -> Self {
        Self {
            project,
            current: BTreeMap::new(),
            archives: BTreeMap::new(),
            read_bytes: 0,
        }
    }

    pub fn from_sources(
        project: &'a dyn crate::authoring::AuthoringHost,
        sources: &BTreeMap<String, PrefabSource>,
    ) -> Result<Self, CliError> {
        let mut resolver = Self::new(project);
        for (path, expected) in sources {
            let actual = resolver.read_current(path)?;
            if revision_of(&actual.0)? != revision_of(expected)? {
                return Err(CliError::new(
                    "prefab_conflict",
                    "Prefab inventory changed during resolution",
                    json!({"path":path}),
                ));
            }
        }
        Ok(resolver)
    }

    fn charge(&mut self, count: usize) -> Result<(), CliError> {
        self.read_bytes = self
            .read_bytes
            .checked_add(count)
            .ok_or_else(|| self.limit())?;
        if self.read_bytes > MAX_READ_BYTES {
            return Err(self.limit());
        }
        Ok(())
    }

    fn limit(&self) -> CliError {
        CliError::new(
            "prefab_limit",
            "Unique prefab source/archive reads exceed 64 MiB",
            json!({"maximum_bytes":MAX_READ_BYTES}),
        )
    }

    fn read_current(&mut self, relative: &str) -> Result<(PrefabSource, String), CliError> {
        if let Some(cached) = self.current.get(relative) {
            return Ok(cached.clone());
        }
        let path = prefab_path(self.project, relative, false)?;
        let bytes = read_bounded(&path, engine_features::MAX_PREFAB_SOURCE_BYTES as u64)?;
        self.charge(bytes.len())?;
        let source = parse_source_bytes(&bytes)?;
        let entry = (source, digest(&bytes));
        self.current.insert(relative.into(), entry.clone());
        Ok(entry)
    }

    fn read_archive(&mut self, revision: &str) -> Result<PrefabSource, CliError> {
        if revision.len() != 64
            || !revision
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(CliError::new(
                "invalid_prefab_revision",
                "Pinned source revision must be a lowercase SHA256 digest",
                json!({"revision":revision}),
            ));
        }
        if let Some(source) = self.archives.get(revision) {
            return Ok(source.clone());
        }
        let base = self.project.root().join(".engine");
        let history = base.join("prefabs");
        for directory in [&base, &history] {
            let metadata = std::fs::symlink_metadata(directory)
                .map_err(|error| CliError::io(directory, error))?;
            if !metadata.is_dir() {
                return Err(CliError::new(
                    "prefab_archive_corrupt",
                    "Prefab archive ancestors must be real directories",
                    json!({"path":directory}),
                ));
            }
        }
        let sources = history.join("sources");
        match std::fs::symlink_metadata(&sources) {
            Ok(metadata) if !metadata.is_dir() => {
                return Err(CliError::new(
                    "prefab_archive_corrupt",
                    "Prefab source archive must be a real directory",
                    json!({"path":sources}),
                ));
            }
            Ok(_) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(CliError::io(&sources, error)),
        }
        let path = sources.join(format!("{revision}.json"));
        let fallback = history.join(format!("{revision}.json"));
        // Legacy archives contain a flat source, whose semantic hash is identical.
        let path = if regular(&path, true)? {
            path
        } else {
            fallback
        };
        regular(&path, false)?;
        let bytes = read_bounded(&path, engine_features::MAX_PREFAB_SOURCE_BYTES as u64)?;
        self.charge(bytes.len())?;
        let source = parse_source_bytes(&bytes)?;
        if revision_of(&source)? != revision {
            return Err(CliError::new(
                "prefab_archive_corrupt",
                "Pinned source archive digest mismatch",
                json!({"path":path,"expected":revision}),
            ));
        }
        self.archives.insert(revision.into(), source.clone());
        Ok(source)
    }

    pub fn current(&mut self, path: &str) -> Result<LoadedPrefab, CliError> {
        let (source, _) = self.read_current(path)?;
        self.resolve(path, source)
    }

    pub fn revision(&mut self, path: &str, revision: &str) -> Result<LoadedPrefab, CliError> {
        let mut guards = BTreeMap::new();
        let source = self.pinned(path, revision, &mut guards)?;
        let mut loaded = self.resolve(path, source)?;
        loaded.guards.extend(guards);
        Ok(loaded)
    }

    pub fn candidate(
        &mut self,
        path: &str,
        source: PrefabSource,
    ) -> Result<LoadedPrefab, CliError> {
        prefab_path(self.project, path, true)?;
        self.resolve(path, source)
    }

    fn pinned(
        &mut self,
        path: &str,
        revision: &str,
        guards: &mut BTreeMap<String, DocumentGuard>,
    ) -> Result<PrefabSource, CliError> {
        let full = prefab_path(self.project, path, true)?;
        if regular(&full, true)? {
            let (source, document_revision) = self.read_current(path)?;
            guards.insert(
                path.into(),
                DocumentGuard {
                    document_id: source.id.clone(),
                    revision: Some(document_revision),
                },
            );
            if revision_of(&source)? == revision {
                return Ok(source);
            }
        }
        let archived = self.read_archive(revision)?;
        guards.entry(path.into()).or_insert_with(|| DocumentGuard {
            document_id: archived.id.clone(),
            revision: None,
        });
        Ok(archived)
    }

    fn resolve(&mut self, path: &str, root: PrefabSource) -> Result<LoadedPrefab, CliError> {
        let revision = revision_of(&root)?;
        let mut sources = BTreeMap::new();
        let mut guards = BTreeMap::new();
        if let Some((current, document_revision)) = self.current.get(path) {
            guards.insert(
                path.into(),
                DocumentGuard {
                    document_id: current.id.clone(),
                    revision: Some(document_revision.clone()),
                },
            );
        }
        let mut stack = vec![(path.to_owned(), root.clone(), 0usize)];
        let mut seen = BTreeSet::new();
        let mut closure_bytes = 0usize;
        while let Some((path, source, depth)) = stack.pop() {
            if depth > engine_features::MAX_PREFAB_DEPTH {
                return Err(CliError::new(
                    "prefab_limit",
                    "Prefab dependency depth exceeds 16",
                    json!({"path":path}),
                ));
            }
            let source_revision = revision_of(&source)?;
            if let Some(prior) = sources.get(&path) {
                let prior: &PinnedPrefabSource = prior;
                if prior.revision != source_revision {
                    return Err(CliError::new(
                        "prefab_dependency_conflict",
                        "One closure cannot select multiple revisions of a source path",
                        json!({"path":path,"first":prior.revision,"second":source_revision}),
                    ));
                }
                continue;
            }
            if !seen.insert((path.clone(), source_revision.clone())) {
                continue;
            }
            closure_bytes += crate::store::json_byte_len(&source)?;
            if sources.len() >= engine_features::MAX_PREFAB_SOURCES
                || closure_bytes > engine_features::MAX_PREFAB_CLOSURE_BYTES
            {
                return Err(CliError::new(
                    "prefab_limit",
                    "Prefab closure exceeds 64 sources or 32 MiB",
                    json!({}),
                ));
            }
            if let Some(composition) = &source.composition {
                for reference in composition
                    .base
                    .iter()
                    .chain(composition.nested.iter().map(|nested| &nested.source))
                {
                    let dependency =
                        self.pinned(&reference.path, &reference.revision, &mut guards)?;
                    stack.push((reference.path.clone(), dependency, depth + 1));
                }
            }
            sources.insert(
                path,
                PinnedPrefabSource {
                    revision: source_revision,
                    source,
                },
            );
        }
        let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
        let resolved = resolve_prefab(path, &sources, &registry).map_err(validation)?;
        Ok(LoadedPrefab {
            source: root,
            source_revision: revision,
            resolved,
            guards,
            sources,
        })
    }
}

pub fn load_prefab(
    project: &dyn crate::authoring::AuthoringHost,
    path: &str,
) -> Result<LoadedPrefab, CliError> {
    PrefabResolver::new(project).current(path)
}

pub fn load_prefab_revision(
    project: &dyn crate::authoring::AuthoringHost,
    path: &str,
    revision: &str,
) -> Result<LoadedPrefab, CliError> {
    PrefabResolver::new(project).revision(path, revision)
}

pub fn archive_prefab(history: &Path, loaded: &LoadedPrefab) -> Result<(), CliError> {
    let sources = history.join("sources");
    directory(&sources)?;
    for pinned in loaded.sources.values() {
        let path = sources.join(format!("{}.json", pinned.revision));
        let bytes =
            serde_json::to_vec_pretty(&pinned.source).map_err(crate::serialization_error)?;
        if regular(&path, true)? {
            let existing = parse_source_bytes(&read_bounded(
                &path,
                engine_features::MAX_PREFAB_SOURCE_BYTES as u64,
            )?)?;
            if revision_of(&existing)? != pinned.revision {
                return Err(CliError::new(
                    "prefab_archive_corrupt",
                    "Immutable source archive has unexpected content",
                    json!({"path":path}),
                ));
            }
        } else {
            atomic_write_new(&path, &bytes)?;
        }
    }
    archive(history, &loaded.resolved.template)
}
