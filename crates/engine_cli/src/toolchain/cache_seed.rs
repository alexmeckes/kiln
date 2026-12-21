//! Optional, bounded copies of a trusted project's compatible Cargo dependencies.
//!
//! This is a private cache seed, never a shared Cargo target or a publication.
//! Cargo must revalidate every copied fingerprint; final source/factory/payload
//! admission is unchanged. A missing/busy/stale donor simply leaves a cold build.
use super::{
    BuildProfile, Manifest, identity, prerequisites, saved_profile_status, target_directory,
    verified_build,
};
use crate::{CliError, store::read_bounded};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

const MAX_FILES: usize = 50_000;
const MAX_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 32;
const MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;
pub(super) const SOURCE_VARIABLE: &str = "ENGINE_BUILD_CACHE_SOURCE";

#[derive(Clone, Copy)]
pub(super) enum SeedTargets {
    Host,
    HostAndWasm,
}

impl SeedTargets {
    fn roots(self) -> &'static [&'static str] {
        match self {
            Self::Host => &[""],
            Self::HostAndWasm => &["", "wasm32-unknown-unknown"],
        }
    }
}

pub(super) fn seed(
    root: &Path,
    manifest: &Manifest,
    inputs: &identity::BuildInputs,
    profile: BuildProfile,
    graph: &Value,
    targets: SeedTargets,
) -> Value {
    let Some(source) = std::env::var_os(SOURCE_VARIABLE) else {
        return json!({"status":"not_requested"});
    };
    let started = Instant::now();
    let _progress = super::PhaseProgress::start("build_cache_seed");
    let result = seed_from(
        root,
        manifest,
        inputs,
        profile,
        graph,
        targets,
        Path::new(&source),
    );
    let mut receipt = match result {
        Ok(receipt) => receipt,
        Err(error) => json!({"status":"skipped","reason":error.code,"details":error.details}),
    };
    receipt["elapsed_ms"] = json!(started.elapsed().as_secs_f64() * 1000.0);
    receipt["max_bytes"] = json!(MAX_BYTES);
    receipt["max_files"] = json!(MAX_FILES);
    super::emit(json!({"phase":"build_cache_seed","receipt":receipt}));
    receipt
}

fn skip(reason: &str) -> CliError {
    CliError::new(
        reason,
        "Cargo cache seeding was skipped; continuing with the private target",
        json!({}),
    )
}

fn plain_directory(path: &Path) -> Result<(), CliError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| CliError::io(path, error))?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(skip("cache_seed_unsafe_directory"));
    }
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        use std::os::unix::fs::MetadataExt;
        let parent_metadata = fs::metadata(parent).map_err(|error| CliError::io(parent, error))?;
        if parent_metadata.dev() != metadata.dev() {
            return Err(skip("cache_seed_mounted_directory"));
        }
    }
    Ok(())
}

/// The donor's build lock for the length of one seed attempt. Closing the file
/// does not reliably release it: a process spawn on any other thread briefly
/// shares every descriptor, close-on-exec ones included, so the lock can outlive
/// the close and the next attempt on the same donor reads busy. Unlocking
/// releases it for every duplicate.
struct SourceLock(fs::File);
impl Drop for SourceLock {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

fn seed_from(
    root: &Path,
    manifest: &Manifest,
    inputs: &identity::BuildInputs,
    profile: BuildProfile,
    graph: &Value,
    targets: SeedTargets,
    source: &Path,
) -> Result<Value, CliError> {
    // The destination build lock is held by the caller. Never wait for another
    // project's lock: reciprocal seed requests must not deadlock.
    let source = fs::canonicalize(source).map_err(|error| CliError::io(source, error))?;
    if source == root {
        return Err(skip("cache_seed_same_project"));
    }
    if target_directory(root)
        .try_exists()
        .map_err(|error| CliError::io(root, error))?
        || fs::symlink_metadata(target_directory(root)).is_ok()
    {
        return Err(skip("cache_seed_target_exists"));
    }
    plain_directory(&source.join(".engine"))?;
    let source_target = target_directory(&source);
    plain_directory(&source_target)?;
    let lock_path = source.join(".engine/build.lock");
    let lock_metadata =
        fs::symlink_metadata(&lock_path).map_err(|error| CliError::io(&lock_path, error))?;
    if !lock_metadata.is_file() || lock_metadata.file_type().is_symlink() {
        return Err(skip("cache_seed_unsafe_lock"));
    }
    let source_lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|error| CliError::io(&lock_path, error))?;
    fs2::FileExt::try_lock_exclusive(&source_lock).map_err(|_| skip("cache_seed_source_busy"))?;
    let _source_lock = SourceLock(source_lock);
    let (source_root, source_manifest) = super::manifest(&source)?;
    if source_root != source || source_manifest.engine_path != manifest.engine_path {
        return Err(skip("cache_seed_sdk_mismatch"));
    }
    let status = saved_profile_status(&source, profile);
    if status["status"] != "ready" {
        return Err(skip("cache_seed_source_not_ready"));
    }
    let source_inputs = identity::observe(&source, &source_manifest, profile)?;
    if status["source_hash"] != source_inputs.source_hash {
        return Err(skip("cache_seed_source_stale"));
    }
    verified_build(&source, &status)?;
    if source_inputs.configuration != inputs.configuration
        || compatibility_files(&source_inputs) != compatibility_files(inputs)
    {
        return Err(skip("cache_seed_inputs_mismatch"));
    }
    check_compiler(&source_target)?;
    let excluded = project_packages(root, graph)?;
    let profile_directory = if profile == BuildProfile::Dev {
        "debug"
    } else {
        "release"
    };
    let mut plan = CopyPlan::default();
    for target in targets.roots() {
        for directory in ["deps", "build", ".fingerprint"] {
            let relative = Path::new(target).join(profile_directory).join(directory);
            let path = source_target.join(&relative);
            if path
                .try_exists()
                .map_err(|error| CliError::io(&path, error))?
            {
                plan.collect(&source_target, &relative, &excluded, MAX_BYTES, MAX_FILES)?;
            }
        }
    }
    if plan.files.is_empty() {
        return Err(skip("cache_seed_empty"));
    }
    let available = fs2::available_space(root).map_err(|error| CliError::io(root, error))?;
    if available < plan.bytes.saturating_add(1024 * 1024 * 1024) {
        return Err(skip("cache_seed_disk_headroom"));
    }
    let stage = tempfile::Builder::new()
        .prefix(".cache-seed-")
        .tempdir_in(root.join(".engine"))
        .map_err(|error| CliError::io(root, error))?;
    plan.copy(&source_target, stage.path())?;
    // Recheck donor source inputs after copying, just as normal build admission
    // checks its original observation. Raw Cargo/external build-script state is
    // still trusted caller-controlled input, as with ordinary compiler caches.
    super::require_unchanged_inputs(
        &source,
        &source_manifest,
        profile,
        &source_inputs.source_hash,
    )?;
    if fs::symlink_metadata(target_directory(root)).is_ok() {
        return Err(skip("cache_seed_target_exists"));
    }
    fs::rename(stage.path(), target_directory(root)).map_err(|error| CliError::io(root, error))?;
    Ok(
        json!({"status":"seeded","source":source,"copied_files":plan.files.len(),"copied_bytes":plan.bytes,
        "strategy":"independent_copies","cargo_revalidation_required":true,
        "project_packages_excluded":excluded}),
    )
}

fn compatibility_files(inputs: &identity::BuildInputs) -> BTreeMap<&str, &str> {
    inputs
        .files
        .iter()
        .filter(|(key, _)| {
            key.starts_with("sdk/")
                || key.starts_with("cargo_config/")
                || key.ends_with("/Cargo.toml")
                || key.ends_with("/Cargo.lock")
                || key.ends_with("/rust-toolchain.toml")
        })
        .map(|(key, hash)| (key.as_str(), hash.as_str()))
        .collect()
}

fn check_compiler(target: &Path) -> Result<(), CliError> {
    if std::env::var_os("RUSTC").is_some() {
        return Err(skip("cache_seed_compiler_override"));
    }
    let mut command = Command::new("rustc");
    command.arg(prerequisites::rust_selector()).arg("-vV");
    let output = command
        .output()
        .map_err(|error| prerequisites::start_error("cache_seed_compiler", &command, error))?;
    if !output.status.success() {
        return Err(skip("cache_seed_compiler_unavailable"));
    }
    let actual = String::from_utf8_lossy(&output.stdout);
    let path = target.join(".rustc_info.json");
    let info: Value = serde_json::from_slice(&read_bounded(&path, 1024 * 1024)?)
        .map_err(crate::serialization_error)?;
    if !info["outputs"].as_object().is_some_and(|outputs| {
        outputs.values().any(|record| {
            record["success"] == true && record["stdout"].as_str() == Some(actual.as_ref())
        })
    }) {
        return Err(skip("cache_seed_compiler_mismatch"));
    }
    Ok(())
}

fn project_packages(root: &Path, graph: &Value) -> Result<BTreeSet<String>, CliError> {
    let mut names = BTreeSet::new();
    let canonical_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    for package in graph["packages"].as_array().into_iter().flatten() {
        if package["source"].is_null()
            && package["manifest_path"].as_str().is_some_and(|path| {
                let raw = Path::new(path);
                let canonical = fs::canonicalize(raw).unwrap_or_else(|_| raw.to_path_buf());
                canonical.starts_with(&canonical_root)
            })
        {
            // Project build scripts can consume undeclared project/external
            // inputs. Leave that uncommon case cold rather than transferring
            // their generated files to another project root.
            if package["targets"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|target| {
                    target["kind"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|kind| kind == "custom-build")
                })
            {
                return Err(skip("cache_seed_project_build_script"));
            }
            for target in package["targets"].as_array().into_iter().flatten() {
                if let Some(name) = target["name"].as_str() {
                    names.insert(name.to_owned());
                    names.insert(name.replace('-', "_"));
                }
            }
            if let Some(name) = package["name"].as_str() {
                names.insert(name.to_owned());
                names.insert(name.replace('-', "_"));
            }
        }
    }
    if names.is_empty() {
        return Err(skip("cache_seed_project_packages_missing"));
    }
    Ok(names)
}

#[derive(Default)]
struct CopyPlan {
    files: Vec<(PathBuf, u64)>,
    bytes: u64,
    entries: usize,
}

fn excluded_name(name: &str, excluded: &BTreeSet<String>) -> bool {
    [Some(name), name.strip_prefix("lib")]
        .into_iter()
        .flatten()
        .any(|name| {
            excluded.iter().any(|package| {
                name == package
                    || name
                        .strip_prefix(package.as_str())
                        .is_some_and(|suffix| suffix.starts_with(['-', '.']))
            })
        })
}

impl CopyPlan {
    fn collect(
        &mut self,
        source: &Path,
        relative: &Path,
        excluded: &BTreeSet<String>,
        max_bytes: u64,
        max_files: usize,
    ) -> Result<(), CliError> {
        let mut directory = source.to_path_buf();
        for component in relative.components() {
            directory.push(component);
            plain_directory(&directory)?;
        }
        #[cfg(unix)]
        let source_device = {
            use std::os::unix::fs::MetadataExt;
            fs::metadata(source)
                .map_err(|error| CliError::io(source, error))?
                .dev()
        };
        #[cfg(not(unix))]
        let source_device = 0_u64;
        self.walk(
            source,
            relative,
            excluded,
            max_bytes,
            max_files,
            true,
            source_device,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        &mut self,
        source: &Path,
        relative: &Path,
        excluded: &BTreeSet<String>,
        max_bytes: u64,
        max_files: usize,
        slice_root: bool,
        source_device: u64,
    ) -> Result<(), CliError> {
        if relative.components().count() > MAX_DEPTH {
            return Err(skip("cache_seed_scan_budget"));
        }
        let path = source.join(relative);
        for entry in fs::read_dir(&path).map_err(|error| CliError::io(&path, error))? {
            let entry = entry.map_err(|error| CliError::io(&path, error))?;
            self.entries += 1;
            if self.entries > MAX_ENTRIES {
                return Err(skip("cache_seed_scan_budget"));
            }
            let name = entry.file_name();
            if slice_root && excluded_name(&name.to_string_lossy(), excluded) {
                continue;
            }
            let relative = relative.join(name);
            let metadata = fs::symlink_metadata(entry.path())
                .map_err(|error| CliError::io(&entry.path(), error))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if source_device != metadata.dev() {
                    return Err(skip("cache_seed_mounted_directory"));
                }
            }
            #[cfg(not(unix))]
            let _ = source_device;
            if metadata.file_type().is_symlink() {
                return Err(skip("cache_seed_symlink"));
            }
            if metadata.is_dir() {
                self.walk(
                    source,
                    &relative,
                    excluded,
                    max_bytes,
                    max_files,
                    false,
                    source_device,
                )?;
            } else if metadata.is_file() {
                self.bytes = self
                    .bytes
                    .checked_add(metadata.len())
                    .ok_or_else(|| skip("cache_seed_budget"))?;
                if self.bytes > max_bytes || self.files.len() >= max_files {
                    return Err(skip("cache_seed_budget"));
                }
                self.files.push((relative, metadata.len()));
            } else {
                return Err(skip("cache_seed_special_file"));
            }
        }
        Ok(())
    }

    fn copy(&self, source: &Path, destination: &Path) -> Result<(), CliError> {
        let mut created_dirs = HashSet::new();
        for (relative, _) in &self.files {
            if let Some(parent) = relative.parent()
                && created_dirs.insert(parent)
            {
                let dir = destination.join(parent);
                fs::create_dir_all(&dir).map_err(|error| CliError::io(&dir, error))?;
            }
        }
        let copy_one = |relative: &Path, length: u64, buf: &mut [u8]| -> Result<(), CliError> {
            let from = source.join(relative);
            let to = destination.join(relative);
            let metadata =
                fs::symlink_metadata(&from).map_err(|error| CliError::io(&from, error))?;
            if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() != length
            {
                return Err(skip("cache_seed_changed_file"));
            }
            let mut reader = fs::File::open(&from).map_err(|error| CliError::io(&from, error))?;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&to)
                .map_err(|error| CliError::io(&to, error))?;
            // Bound actual writes to the admitted length even if raw Cargo
            // changes a file outside the cooperating donor lock.
            let mut remaining = length;
            while remaining > 0 {
                let want = (remaining as usize).min(buf.len());
                let n = reader
                    .read(&mut buf[..want])
                    .map_err(|error| CliError::io(&from, error))?;
                if n == 0 {
                    return Err(skip("cache_seed_changed_file"));
                }
                file.write_all(&buf[..n])
                    .map_err(|error| CliError::io(&to, error))?;
                remaining -= n as u64;
            }
            let mut extra = [0u8; 1];
            if reader
                .read(&mut extra)
                .map_err(|error| CliError::io(&from, error))?
                != 0
            {
                return Err(skip("cache_seed_changed_file"));
            }
            file.set_permissions(metadata.permissions())
                .map_err(|error| CliError::io(&to, error))?;
            let modified = metadata
                .modified()
                .map_err(|error| CliError::io(&from, error))?;
            file.set_times(fs::FileTimes::new().set_modified(modified))
                .map_err(|error| CliError::io(&to, error))?;
            Ok(())
        };
        let workers = if self.files.len() >= 16 {
            std::thread::available_parallelism()
                .map_or(1, |n| n.get().min(8))
                .min(self.files.len())
        } else {
            1
        };
        if workers <= 1 {
            let mut buf = vec![0_u8; 128 * 1024];
            for (relative, length) in &self.files {
                copy_one(relative, *length, &mut buf)?;
            }
            return Ok(());
        }
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let next = AtomicUsize::new(0);
        let failed = AtomicBool::new(false);
        let files = &self.files;
        let copy_ref = &copy_one;
        let results: Vec<Result<(), CliError>> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    let next_ref = &next;
                    let failed_ref = &failed;
                    scope.spawn(move || {
                        let mut buf = vec![0_u8; 128 * 1024];
                        loop {
                            if failed_ref.load(Ordering::Relaxed) {
                                return Ok(());
                            }
                            let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                            if idx >= files.len() {
                                return Ok(());
                            }
                            let (ref relative, length) = files[idx];
                            if let Err(err) = copy_ref(relative, length, &mut buf) {
                                failed_ref.store(true, Ordering::Relaxed);
                                return Err(err);
                            }
                        }
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err(skip("cache_seed_worker_panic")))
                })
                .collect()
        });
        for res in results {
            res?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(root: &Path) -> Manifest {
        Manifest {
            format_version: 1,
            runtime: Default::default(),
            name: "fixture".into(),
            entry_scene: "scene.json".into(),
            game_crate: "game".into(),
            engine_path: root.to_owned(),
            engine_git: None,
            tests: vec![],
            build: Default::default(),
        }
    }

    fn inputs(files: &[(&str, &str)]) -> identity::BuildInputs {
        identity::BuildInputs {
            format_version: 2,
            source_hash: "a".repeat(64),
            identities: identity::Identities {
                simulation: String::new(),
                authoring: String::new(),
                presentation: String::new(),
                editor: String::new(),
                native: String::new(),
                wasm: String::new(),
            },
            files: files
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
            boundary: identity::BoundaryEvidence::default(),
            configuration: BTreeMap::new(),
            build_settings: Default::default(),
        }
    }

    #[test]
    fn cache_key_keeps_dependency_inputs_and_ignores_game_bytes_and_name() {
        let first = inputs(&[
            ("project/game/src/lib.rs", "old"),
            ("project/engine.toml", "old-name"),
            ("project/game/Cargo.toml", "manifest"),
            ("project/Cargo.lock", "lock"),
            ("sdk/crates/engine_core/src/lib.rs", "sdk"),
            ("cargo_config/home/config.toml", "config"),
        ]);
        let mut second = first.clone();
        second
            .files
            .insert("project/game/src/lib.rs".into(), "new".into());
        second
            .files
            .insert("project/engine.toml".into(), "new-name".into());
        assert_eq!(compatibility_files(&first), compatibility_files(&second));
        for key in [
            "project/game/Cargo.toml",
            "project/Cargo.lock",
            "sdk/crates/engine_core/src/lib.rs",
            "cargo_config/home/config.toml",
        ] {
            let mut changed = second.clone();
            changed.files.insert(key.into(), "changed".into());
            assert_ne!(
                compatibility_files(&first),
                compatibility_files(&changed),
                "{key}"
            );
        }
    }

    #[test]
    fn self_and_existing_targets_skip_without_modifying_them() {
        let root = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(root.path()).unwrap();
        let source = tempfile::tempdir().unwrap();
        let empty = inputs(&[]);
        let error = seed_from(
            &root,
            &manifest(&root),
            &empty,
            BuildProfile::Dev,
            &json!({}),
            SeedTargets::Host,
            &root,
        )
        .unwrap_err();
        assert_eq!(error.code, "cache_seed_same_project");
        fs::create_dir_all(target_directory(&root)).unwrap();
        let sentinel = target_directory(&root).join("keep");
        fs::write(&sentinel, "untouched").unwrap();
        let error = seed_from(
            &root,
            &manifest(&root),
            &empty,
            BuildProfile::Dev,
            &json!({}),
            SeedTargets::Host,
            source.path(),
        )
        .unwrap_err();
        assert_eq!(error.code, "cache_seed_target_exists");
        assert_eq!(fs::read_to_string(sentinel).unwrap(), "untouched");
    }

    #[test]
    fn busy_source_does_not_wait_or_create_a_destination_target() {
        let root = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        fs::create_dir_all(target_directory(source.path())).unwrap();
        let path = source.path().join(".engine/build.lock");
        let lock = fs::File::create(&path).unwrap();
        fs2::FileExt::lock_exclusive(&lock).unwrap();
        let error = seed_from(
            root.path(),
            &manifest(root.path()),
            &inputs(&[]),
            BuildProfile::Dev,
            &json!({}),
            SeedTargets::Host,
            source.path(),
        )
        .unwrap_err();
        assert_eq!(error.code, "cache_seed_source_busy");
        assert!(!target_directory(root.path()).exists());
    }

    #[test]
    fn donor_lock_is_released_while_a_spawned_child_still_shares_its_descriptor() {
        let source = tempfile::tempdir().unwrap();
        let path = source.path().join("build.lock");
        let lock = fs::File::create(&path).unwrap();
        fs2::FileExt::try_lock_exclusive(&lock).unwrap();
        // A process spawned on another thread holds a duplicate of every open
        // descriptor until it execs; `try_clone` is the same duplicate.
        let child = lock.try_clone().unwrap();
        drop(SourceLock(lock));
        let next = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        assert!(fs2::FileExt::try_lock_exclusive(&next).is_ok());
        drop(child);
    }

    #[test]
    fn stale_and_unverified_donors_never_create_a_target() {
        let sdk = tempfile::tempdir().unwrap();
        fs::write(sdk.path().join("Cargo.toml"), "[workspace]\nmembers=[]\n").unwrap();
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let mut source_manifest = manifest(&fs::canonicalize(sdk.path()).unwrap());
        source_manifest.entry_scene = "scene.json".into();
        fs::create_dir_all(source.path().join("game/src")).unwrap();
        fs::write(source.path().join("scene.json"), "{}").unwrap();
        fs::write(
            source.path().join("Cargo.toml"),
            "[workspace]\nmembers=[\"game\"]\n",
        )
        .unwrap();
        fs::write(
            source.path().join("game/Cargo.toml"),
            "[package]\nname=\"game\"\nversion=\"0.1.0\"\n",
        )
        .unwrap();
        fs::write(source.path().join("game/src/lib.rs"), "pub fn game() {}\n").unwrap();
        fs::write(
            source.path().join("engine.toml"),
            toml::to_string(&source_manifest).unwrap(),
        )
        .unwrap();
        fs::create_dir_all(target_directory(source.path())).unwrap();
        fs::File::create(source.path().join(".engine/build.lock")).unwrap();
        let status_path = source.path().join(".engine/build-status-dev.json");
        fs::write(
            &status_path,
            serde_json::to_vec(&json!({"status":"ready","profile":"dev","source_hash":"stale"}))
                .unwrap(),
        )
        .unwrap();
        let current =
            identity::observe(source.path(), &source_manifest, BuildProfile::Dev).unwrap();
        let error = seed_from(
            destination.path(),
            &source_manifest,
            &current,
            BuildProfile::Dev,
            &json!({}),
            SeedTargets::Host,
            source.path(),
        )
        .unwrap_err();
        assert_eq!(error.code, "cache_seed_source_stale");
        fs::write(
            status_path,
            serde_json::to_vec(
                &json!({"status":"ready","profile":"dev","source_hash":current.source_hash}),
            )
            .unwrap(),
        )
        .unwrap();
        let error = seed_from(
            destination.path(),
            &source_manifest,
            &current,
            BuildProfile::Dev,
            &json!({}),
            SeedTargets::Host,
            source.path(),
        )
        .unwrap_err();
        assert_eq!(error.code, "build_missing");
        assert!(!target_directory(destination.path()).exists());
    }

    #[test]
    fn independent_copies_preserve_cached_timestamps_and_exclude_project_outputs() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let directory = source.path().join("debug/deps");
        fs::create_dir_all(&directory).unwrap();
        for name in [
            "libengine_core-123.rlib",
            "libgame-123.rlib",
            "engine_project-123",
            "libengine_project_web.wasm",
        ] {
            fs::write(directory.join(name), name).unwrap();
        }
        let kept = directory.join("libengine_core-123.rlib");
        let file = fs::File::options().write(true).open(&kept).unwrap();
        let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(123_456);
        file.set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
        let excluded = BTreeSet::from([
            "game".to_owned(),
            "engine_project".to_owned(),
            "engine_project_web".to_owned(),
        ]);
        let mut plan = CopyPlan::default();
        plan.collect(source.path(), Path::new("debug/deps"), &excluded, 1000, 10)
            .unwrap();
        assert_eq!(plan.files.len(), 1);
        plan.copy(source.path(), destination.path()).unwrap();
        let copied = destination
            .path()
            .join("debug/deps/libengine_core-123.rlib");
        assert_eq!(fs::metadata(&copied).unwrap().modified().unwrap(), modified);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_ne!(
                fs::metadata(&kept).unwrap().ino(),
                fs::metadata(&copied).unwrap().ino()
            );
        }
        fs::write(&copied, "new private bytes").unwrap();
        assert_eq!(
            fs::read_to_string(&kept).unwrap(),
            "libengine_core-123.rlib"
        );
    }

    #[test]
    fn collection_budgets_refuse_a_complete_slice_instead_of_copying_a_prefix() {
        let source = tempfile::tempdir().unwrap();
        let directory = source.path().join("debug/deps");
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("one.rlib"), [0u8; 12]).unwrap();
        fs::write(directory.join("two.rlib"), [0u8; 12]).unwrap();
        for (bytes, files) in [(23, 10), (100, 1)] {
            let mut plan = CopyPlan::default();
            let error = plan
                .collect(
                    source.path(),
                    Path::new("debug/deps"),
                    &BTreeSet::new(),
                    bytes,
                    files,
                )
                .unwrap_err();
            assert_eq!(error.code, "cache_seed_budget");
        }
    }

    #[test]
    fn lib_prefixed_project_names_are_excluded_in_all_cargo_spellings() {
        let names = BTreeSet::from(["libfoo".to_owned()]);
        for name in ["libfoo-123", "libfoo-123.d", "liblibfoo-123.rlib"] {
            assert!(excluded_name(name, &names), "{name}");
        }
        assert!(!excluded_name("libfoobar-123.rlib", &names));
    }

    #[test]
    fn dependency_build_outputs_remain_complete_when_names_match_the_game() {
        let source = tempfile::tempdir().unwrap();
        fs::create_dir_all(source.path().join("debug/build/dependency-123/out")).unwrap();
        fs::create_dir_all(source.path().join("debug/build/game-123/out")).unwrap();
        fs::write(
            source
                .path()
                .join("debug/build/dependency-123/out/game.json"),
            "dependency output",
        )
        .unwrap();
        fs::write(
            source.path().join("debug/build/game-123/out/private.json"),
            "project output",
        )
        .unwrap();
        let mut plan = CopyPlan::default();
        plan.collect(
            source.path(),
            Path::new("debug/build"),
            &BTreeSet::from(["game".to_owned()]),
            1000,
            10,
        )
        .unwrap();
        assert_eq!(
            plan.files,
            vec![(
                PathBuf::from("debug/build/dependency-123/out/game.json"),
                17
            )]
        );
    }

    #[test]
    fn changed_source_size_rejects_copy_and_staging_is_removed() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        fs::create_dir_all(source.path().join("debug/deps")).unwrap();
        let path = source.path().join("debug/deps/dependency.rlib");
        fs::write(&path, "small").unwrap();
        let mut plan = CopyPlan::default();
        plan.collect(
            source.path(),
            Path::new("debug/deps"),
            &BTreeSet::new(),
            100,
            10,
        )
        .unwrap();
        fs::write(path, "changed and longer").unwrap();
        {
            let staging = tempfile::tempdir_in(destination.path()).unwrap();
            assert_eq!(
                plan.copy(source.path(), staging.path()).unwrap_err().code,
                "cache_seed_changed_file"
            );
        }
        assert_eq!(fs::read_dir(destination.path()).unwrap().count(), 0);
    }

    #[test]
    fn directory_scan_is_bounded_even_without_files() {
        let source = tempfile::tempdir().unwrap();
        let path = Path::new("debug/deps").join(vec!["nested"; MAX_DEPTH].join("/"));
        fs::create_dir_all(source.path().join(&path)).unwrap();
        let error = CopyPlan::default()
            .collect(
                source.path(),
                Path::new("debug/deps"),
                &BTreeSet::new(),
                100,
                10,
            )
            .unwrap_err();
        assert_eq!(error.code, "cache_seed_scan_budget");
    }

    #[test]
    fn project_build_scripts_are_conservatively_left_cold_and_bin_names_are_excluded() {
        let graph = json!({"packages":[{"source":null,"manifest_path":"/project/game/Cargo.toml",
            "name":"game","targets":[{"name":"engine_project","kind":["bin"]}]}]});
        let names = project_packages(Path::new("/project"), &graph).unwrap();
        assert!(names.contains("engine_project"));
        let mut graph = graph;
        graph["packages"][0]["targets"][0]["kind"] = json!(["custom-build"]);
        assert_eq!(
            project_packages(Path::new("/project"), &graph)
                .unwrap_err()
                .code,
            "cache_seed_project_build_script"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_files_and_directories_are_never_followed() {
        use std::os::unix::fs::symlink;
        let source = tempfile::tempdir().unwrap();
        fs::create_dir_all(source.path().join("debug/deps")).unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("external.rlib"), "outside").unwrap();
        symlink(
            outside.path().join("external.rlib"),
            source.path().join("debug/deps/alias.rlib"),
        )
        .unwrap();
        let mut plan = CopyPlan::default();
        let error = plan
            .collect(
                source.path(),
                Path::new("debug/deps"),
                &BTreeSet::new(),
                1000,
                10,
            )
            .unwrap_err();
        assert_eq!(error.code, "cache_seed_symlink");
        assert!(plan.files.is_empty());
        fs::remove_file(source.path().join("debug/deps/alias.rlib")).unwrap();
        symlink(outside.path(), source.path().join("debug/deps/alias")).unwrap();
        assert_eq!(
            CopyPlan::default()
                .collect(
                    source.path(),
                    Path::new("debug/deps"),
                    &BTreeSet::new(),
                    1000,
                    10
                )
                .unwrap_err()
                .code,
            "cache_seed_symlink"
        );
    }
}
