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

pub(in crate::toolchain) struct NativeObservation {
    pub(in crate::toolchain) inputs: BuildInputs,
    profile: BuildProfile,
    root: PathBuf,
    sdk: PathBuf,
    paths: DependencyPaths,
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
        let mut environment = environment(profile);
        manifest.build.normalize(&mut environment);
        let inputs = sources.with_environment(profile, environment.clone());
        Ok(Self {
            inputs,
            profile,
            root,
            sdk,
            paths,
            environment,
        })
    }

    pub(in crate::toolchain) fn same_sdk(&self, manifest: &Manifest) -> bool {
        manifest.engine_path == self.sdk
    }

    pub(in crate::toolchain) fn verify(&self) -> Result<(), CliError> {
        let mut env = environment(self.profile);
        self.inputs.build_settings.normalize(&mut env);
        if env != self.environment {
            return Err(self.changed("build environment"));
        }
        for root in [&self.root, &self.sdk] {
            if fs::canonicalize(root).map_err(|e| CliError::io(root, e))? != *root {
                return Err(self.changed("source root"));
            }
        }
        for (path, existed) in &self.paths.implicit_scripts {
            if path.is_file() != *existed {
                return Err(self.changed("implicit build script"));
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
                return Err(self.changed("local dependency inventory"));
            }
        }
        for path in &self.paths.literal_inputs {
            let key = path_key(path, &self.root, &self.sdk);
            let hash = digest(&read_bounded(path, MAX_SOURCE_BYTES)?);
            if self.inputs.files.get(&key) != Some(&hash) {
                return Err(self.changed(&key));
            }
            files.entry(key).or_insert(hash);
        }
        if files != self.inputs.files {
            // Diagnostics name the first added, deleted or changed input. Never
            // advance the original observation to the replacement bytes.
            let key = files
                .keys()
                .chain(self.inputs.files.keys())
                .find(|key| files.get(*key) != self.inputs.files.get(*key))
                .expect("different inventories contain a changed key");
            return Err(self.changed(key));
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
