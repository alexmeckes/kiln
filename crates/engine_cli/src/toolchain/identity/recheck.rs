//! Command-local dependency resolution. Each process records its own reads.
//! A recheck hashes a fresh inventory and repeats filesystem-dependent lookups.
//! Only parsing and identity derivation are reused.
use super::*;

/// The primary inventory already covers ordinary sources, SDK assets and Cargo
/// configs. These are the additional filesystem observations made by the resolver.
#[derive(Default)]
pub(super) struct DependencyPaths {
    checked_segments: BTreeSet<PathBuf>,
    implicit_scripts: BTreeMap<PathBuf, bool>,
    pub(super) extra_trees: BTreeSet<PathBuf>,
    pub(super) literal_inputs: BTreeSet<PathBuf>,
}

#[derive(Default)]
pub(super) struct Resolution<'a> {
    pub(super) plan: Option<&'a mut DependencyPaths>,
}

impl Resolution<'_> {
    pub(super) fn checked_path(
        &mut self,
        path: &Path,
        root: &Path,
        sdk: &Path,
    ) -> Result<PathBuf, CliError> {
        check_path_segments(path, root, sdk, |segment| {
            if let Some(plan) = self.plan.as_mut() {
                // Include every original segment, even one cancelled by "..".
                // Shared ancestors need only one symlink check per recheck.
                plan.checked_segments.insert(segment.to_owned());
            }
        })
    }

    pub(super) fn implicit_build_script(&mut self, path: PathBuf) -> bool {
        let exists = path.is_file();
        if let Some(plan) = self.plan.as_mut() {
            plan.implicit_scripts.insert(path, exists);
        }
        exists
    }

    pub(super) fn read_source(
        &self,
        path: &Path,
        expected_hash: &str,
    ) -> Result<Vec<u8>, CliError> {
        let bytes = read_bounded(path, MAX_SOURCE_BYTES)?;
        // Only reuse decisions derived from the bytes in the original inventory.
        if self.plan.is_some() && digest(&bytes) != expected_hash {
            return Err(changed_during_resolution(path));
        }
        Ok(bytes)
    }

    pub(super) fn insert_hash(
        &self,
        files: &mut BTreeMap<String, String>,
        key: String,
        hash: String,
    ) -> Result<(), CliError> {
        if self.plan.is_some() && files.get(&key).is_some_and(|old| old != &hash) {
            return Err(changed_during_resolution(Path::new(&key)));
        }
        files.insert(key, hash);
        Ok(())
    }
}

fn changed_during_resolution(path: &Path) -> CliError {
    CliError::new(
        "build_inputs_changed",
        "Source changed while resolving build inputs",
        json!({"path":path}),
    )
}

/// Filesystem decisions used to classify a source inventory. Reuse is valid only
/// after repeating the path lookups and hashing the entire current inventory.
pub(in crate::toolchain) struct SourceReadSet {
    root: PathBuf,
    sdk: PathBuf,
    paths: DependencyPaths,
}

pub(in crate::toolchain) struct NativeObservation {
    pub(in crate::toolchain) inputs: BuildInputs,
    profile: BuildProfile,
    read_set: SourceReadSet,
    environment: BTreeMap<String, Option<String>>,
}

impl NativeObservation {
    pub(in crate::toolchain) fn resolve(
        root: &Path,
        manifest: &Manifest,
    ) -> Result<Self, CliError> {
        Self::resolve_profile(root, manifest, BuildProfile::Dev)
    }

    pub(in crate::toolchain) fn resolve_profile(
        root: &Path,
        manifest: &Manifest,
        profile: BuildProfile,
    ) -> Result<Self, CliError> {
        let (read_set, sources) = SourceReadSet::resolve(root, manifest)?;
        let mut environment = environment(profile);
        manifest.build.normalize(&mut environment);
        let inputs = sources.with_environment(profile, environment.clone());
        Ok(Self {
            inputs,
            profile,
            read_set,
            environment,
        })
    }

    pub(in crate::toolchain) fn same_sdk(&self, manifest: &Manifest) -> bool {
        manifest.engine_path == self.read_set.sdk
    }

    pub(in crate::toolchain) fn verify(&self) -> Result<(), CliError> {
        let mut env = environment(self.profile);
        self.inputs.build_settings.normalize(&mut env);
        if env != self.environment {
            return Err(self.changed("build environment"));
        }
        if let Some(input) = self.read_set.first_change(&self.inputs.files)? {
            return Err(self.changed(&input));
        }
        Ok(())
    }

    fn changed(&self, input: &str) -> CliError {
        CliError::new(
            "build_inputs_changed",
            "Build inputs changed since source observation",
            json!({"before":self.inputs.source_hash,"input":input}),
        )
    }
}

impl SourceReadSet {
    pub(in crate::toolchain) fn resolve(
        root: &Path,
        manifest: &Manifest,
    ) -> Result<(Self, SourceObservation), CliError> {
        let (root, sdk) = observation_roots(root, manifest)?;
        let mut paths = DependencyPaths::default();
        let sources = resolve_sources(
            &root,
            &sdk,
            manifest,
            &mut Resolution {
                plan: Some(&mut paths),
            },
        )?;
        Ok((Self { root, sdk, paths }, sources))
    }

    pub(in crate::toolchain) fn matches(
        &self,
        root: &Path,
        manifest: &Manifest,
        sources: &SourceObservation,
    ) -> bool {
        self.root == root
            && self.sdk == manifest.engine_path
            && sources.settings == manifest.build
            && matches!(self.first_change(&sources.files), Ok(None))
    }

    fn first_change(
        &self,
        expected: &BTreeMap<String, String>,
    ) -> Result<Option<String>, CliError> {
        for root in [&self.root, &self.sdk] {
            if fs::canonicalize(root).map_err(|e| CliError::io(root, e))? != *root {
                return Ok(Some("source root".into()));
            }
        }
        for (path, existed) in &self.paths.implicit_scripts {
            if path.is_file() != *existed {
                return Ok(Some("implicit build script".into()));
            }
        }
        for path in &self.paths.checked_segments {
            check_source_segment(path)?;
        }
        let mut files = source_inventory(&self.root, &self.sdk, None)?;
        for directory in &self.paths.extra_trees {
            let (base, prefix) = if directory.starts_with(&self.root) {
                (&self.root, "project")
            } else {
                (&self.sdk, "sdk")
            };
            let mut extra = BTreeMap::new();
            source_files(base, directory, &mut extra, prefix, false)?;
            files.extend(normalize_keys(extra));
            if files.len() > MAX_FILES {
                return Ok(Some("local dependency inventory".into()));
            }
        }
        for path in &self.paths.literal_inputs {
            let key = path_key(path, &self.root, &self.sdk);
            let (hash, _) = crate::store::bounded_file_digest(path, MAX_SOURCE_BYTES)?;
            if expected.get(&key) != Some(&hash) {
                return Ok(Some(key));
            }
            files.entry(key).or_insert(hash);
        }
        if &files != expected {
            // Diagnostics name the first added, deleted or changed input. Never
            // advance the original observation to the replacement bytes.
            let key = files
                .keys()
                .chain(expected.keys())
                .find(|key| files.get(*key) != expected.get(*key))
                .expect("different inventories contain a changed key");
            return Ok(Some(key.clone()));
        }
        Ok(None)
    }
}
