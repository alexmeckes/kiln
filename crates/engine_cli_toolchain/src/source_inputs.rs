//! Source file fingerprinting, manifest input confinement, and persisted build status.
use super::*;

pub fn manifest_input(root: &Path, field: &str, relative: &str) -> Result<PathBuf, CliError> {
    confined_path(root, relative, false).map_err(|error| {
        // Preserve confinement/security errors. Attach context only to an absent
        // declared input; this validation happens before any Cargo invocation.
        if error.code == "io_error" && matches!(root.join(relative).try_exists(), Ok(false)) {
            CliError::new(
                "manifest_input_missing",
                "Create the declared input before building, or correct its engine.toml entry",
                json!({"manifest":"engine.toml","field":field,"path":relative,"cause":error}),
            )
        } else {
            error
        }
    })
}

pub fn source_files(
    root: &Path,
    directory: &Path,
    out: &mut BTreeMap<String, String>,
    prefix: &str,
    content: bool,
) -> Result<(), CliError> {
    let maximum = if content {
        64 * 1024 * 1024
    } else {
        MAX_SOURCE_BYTES
    };
    let mut paths = Vec::new();
    walk_source_files(directory, content, &mut |path, _| {
        check_source_count(out.len() + paths.len() + 1)?;
        paths.push(path.to_owned());
        Ok(())
    })?;
    let readers = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    if readers == 1 || paths.len() < 32 {
        for path in &paths {
            let (hash, _) = crate::store::bounded_file_digest(path, maximum)?;
            out.insert(source_file_key(root, path, prefix), hash);
        }
        return Ok(());
    }
    let chunks: Result<Vec<Vec<(String, String)>>, CliError> = std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for chunk in paths.chunks(paths.len().div_ceil(readers)) {
            let worker = std::thread::Builder::new()
                .name("source-file-hasher".into())
                .spawn_scoped(scope, move || {
                    chunk
                        .iter()
                        .map(|path| {
                            let (hash, _) = crate::store::bounded_file_digest(path, maximum)?;
                            Ok((source_file_key(root, path, prefix), hash))
                        })
                        .collect::<Result<Vec<_>, CliError>>()
                })
                .map_err(|error| CliError::io(directory, error))?;
            workers.push(worker);
        }
        let mut collected = Vec::with_capacity(workers.len());
        for worker in workers {
            let entries = worker.join().map_err(|_| {
                CliError::new(
                    "source_scan_failed",
                    "Source file reader panicked",
                    json!({"path": directory}),
                )
            })??;
            collected.push(entries);
        }
        Ok(collected)
    });
    for entries in chunks? {
        for (key, hash) in entries {
            out.insert(key, hash);
        }
    }
    Ok(())
}

/// Visit the same bytes we hash so identity analysis can avoid reopening sources.
pub fn visit_source_files(
    root: &Path,
    directory: &Path,
    out: &mut BTreeMap<String, String>,
    prefix: &str,
    content: bool,
    visit: &mut impl FnMut(&str, &[u8], &str),
) -> Result<(), CliError> {
    walk_source_files(directory, content, &mut |path, extension| {
        let maximum = if content {
            64 * 1024 * 1024
        } else {
            MAX_SOURCE_BYTES
        };
        let bytes = read_bounded(path, maximum)?;
        let hash = digest(&bytes);
        visit(extension, &bytes, &hash);
        out.insert(source_file_key(root, path, prefix), hash);
        check_source_count(out.len())
    })
}

pub fn source_file_key(root: &Path, path: &Path, prefix: &str) -> String {
    format!(
        "{prefix}/{}",
        path.strip_prefix(root).unwrap().to_string_lossy()
    )
}

pub fn check_source_count(count: usize) -> Result<(), CliError> {
    if count > 10_000 {
        return Err(CliError::new(
            "file_limit",
            "Build input scan exceeded 10000 files",
            json!({}),
        ));
    }
    Ok(())
}

pub fn walk_source_files(
    directory: &Path,
    content: bool,
    visit: &mut impl FnMut(&Path, &str) -> Result<(), CliError>,
) -> Result<(), CliError> {
    for entry in fs::read_dir(directory).map_err(|e| CliError::io(directory, e))? {
        let entry = entry.map_err(|e| CliError::io(directory, e))?;
        let raw_name = entry.file_name();
        let name = raw_name.to_string_lossy();
        // Code-bearing files outside these output directories are build inputs,
        // even when they are verification helpers or exported player copies.
        // Export under exports/ (or outside the project) to avoid making the
        // just-published application stale by adding its own generated sources.
        if name.starts_with('.')
            || ["target", "node_modules", "exports", "dist", "pkg"].contains(&name.as_ref())
        {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|e| CliError::io(&entry.path(), e))?;
        if kind.is_symlink() {
            return Err(CliError::new(
                "source_symlink",
                "Build inputs may not be symlinks",
                json!({"path":entry.path()}),
            ));
        }
        let path = entry.path();
        if kind.is_dir() {
            walk_source_files(&path, content, visit)?;
        } else if kind.is_file() {
            let extension = path.extension().and_then(|v| v.to_str()).unwrap_or("");
            if content
                || ["rs", "toml", "lock", "js", "mjs", "css", "html", "wgsl"].contains(&extension)
            {
                visit(&path, extension)?;
            }
        }
    }
    Ok(())
}

pub fn cargo_config_inputs(
    root: &Path,
    files: &mut BTreeMap<String, String>,
) -> Result<(), CliError> {
    let mut locations = root
        .ancestors()
        .enumerate()
        .map(|(index, directory)| {
            (
                format!("cargo_config/ancestor-{index}"),
                directory.join(".cargo"),
            )
        })
        .collect::<Vec<_>>();
    if let Some(home) = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo")))
    {
        locations.push(("cargo_config/home".into(), home));
    }
    for (label, directory) in locations {
        for name in ["config", "config.toml"] {
            let file = directory.join(name);
            if file.is_file() {
                files.insert(
                    format!("{label}/{name}"),
                    digest(&read_bounded(&file, MAX_SOURCE_BYTES)?),
                );
            }
        }
    }
    Ok(())
}

#[cfg(feature = "full")]
pub fn fingerprint(
    root: &Path,
    manifest: &Manifest,
    profile: BuildProfile,
) -> Result<String, CliError> {
    Ok(identity::observe(root, manifest, profile)?.source_hash)
}

#[cfg(feature = "full")]
pub fn metadata_path(root: &Path) -> PathBuf {
    root.join(".engine/build-status.json")
}
#[cfg(feature = "full")]
pub fn saved_status(root: &Path) -> Value {
    fs::read(metadata_path(root))
        .ok()
        .and_then(|v| serde_json::from_slice(&v).ok())
        .unwrap_or_else(|| json!({"status":"unbuilt","build_id":null,"diagnostics":[]}))
}
#[cfg(feature = "full")]
pub fn save_status(root: &Path, value: &Value) -> Result<(), CliError> {
    fs::create_dir_all(root.join(".engine")).map_err(|e| CliError::io(root, e))?;
    atomic_write(
        &metadata_path(root),
        &serde_json::to_vec_pretty(value).unwrap(),
    )
}

#[cfg(feature = "full")]
pub fn profile_status_path(root: &Path, profile: BuildProfile) -> PathBuf {
    root.join(format!(".engine/build-status-{}.json", profile.name()))
}

#[cfg(feature = "full")]
pub fn saved_profile_status(root: &Path, profile: BuildProfile) -> Value {
    fs::read(profile_status_path(root, profile))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(
            || json!({"status":"unbuilt","profile":profile,"build_id":null,"diagnostics":[]}),
        )
}

#[cfg(feature = "full")]
pub fn save_profile_status(
    root: &Path,
    profile: BuildProfile,
    value: &Value,
    select: bool,
) -> Result<(), CliError> {
    atomic_write(
        &profile_status_path(root, profile),
        &serde_json::to_vec_pretty(value).unwrap(),
    )?;
    if select {
        save_status(root, value)?;
    }
    Ok(())
}

/// Record an unsuccessful attempt without discarding the selected preview,
/// including when the requested profile has never compiled successfully.
#[cfg(feature = "full")]
pub fn save_failed_status(
    root: &Path,
    profile: BuildProfile,
    failed: &Value,
    select: bool,
) -> Result<(), CliError> {
    save_profile_status(root, profile, failed, false)?;
    if select {
        let mut selected = saved_status(root);
        if selected["build_id"].is_null() {
            selected = failed.clone();
        }
        selected["status"] = json!("failed");
        selected["attempted_profile"] = json!(profile);
        selected["diagnostics"] = failed["diagnostics"].clone();
        selected["error"] = failed["error"].clone();
        selected["stale"] = json!(true);
        save_status(root, &selected)?;
    }
    Ok(())
}

#[cfg(feature = "full")]
pub fn refresh_status_from_inputs(
    root: &Path,
    mut value: Value,
    current: &identity::BuildInputs,
) -> Result<Value, CliError> {
    let profile = selected_profile(&value);
    value["profile"] = json!(profile);
    value["build_settings"] = json!(current.build_settings);
    value["caller_job_limit_overridden"] = json!(std::env::var_os("CARGO_BUILD_JOBS").is_some());
    value["current_source_hash"] = json!(current.source_hash);
    value["current_identities"] = json!(current.identities);
    value["stale"] = json!(value["source_hash"].as_str() != Some(&current.source_hash));
    value["rebuild_plan"] = identity::rebuild_plan(&value, current);
    value["stale_domains"] = json!(
        [
            "simulation",
            "authoring",
            "presentation",
            "editor",
            "native",
            "wasm"
        ]
        .into_iter()
        .filter(|domain| value["identities"][*domain] != value["current_identities"][*domain])
        .collect::<Vec<_>>()
    );
    value["invalidation"] = input_changes(root, &value, current)?;

    if value["stale"] == true && value["status"] == "ready" {
        value["status"] = json!("stale");
    }
    value["project_id"] = json!(digest(root.as_os_str().as_encoded_bytes()));
    Ok(value)
}

#[cfg(feature = "full")]
pub fn published_inputs(root: &Path, build: &Value) -> Option<identity::BuildInputs> {
    let id = build["build_id"]
        .as_str()
        .filter(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let bytes = read_bounded(
        &root.join(".engine/builds").join(id).join("inputs.json"),
        MAX_SOURCE_BYTES,
    )
    .ok()?;
    if build["provenance"]["input_hash"].as_str() != Some(&digest(&bytes)) {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

#[cfg(feature = "full")]
pub fn verify_web_binding_input(
    root: &Path,
    build: &Value,
    bytes: Option<&[u8]>,
) -> Result<(), CliError> {
    let inputs = published_inputs(root, build).ok_or_else(|| {
        CliError::new(
            "invalid_build",
            "Cannot verify web bindings against the release input index",
            json!({"build_id":build["build_id"]}),
        )
    })?;
    if inputs.files.get("project/platform.toml") != bytes.map(digest).as_ref() {
        return Err(CliError::new(
            "build_inputs_changed",
            "Platform bindings changed during export; retry export",
            json!({"path":"platform.toml"}),
        ));
    }
    Ok(())
}

#[cfg(feature = "full")]
pub fn input_changes(
    root: &Path,
    previous: &Value,
    current: &identity::BuildInputs,
) -> Result<Value, CliError> {
    let old = published_inputs(root, previous);
    let empty = BTreeMap::new();
    let before = old.as_ref().map(|inputs| &inputs.files).unwrap_or(&empty);
    let files = input_difference(before, &current.files, "path");
    let old_configuration = old
        .as_ref()
        .map(|inputs| &inputs.configuration)
        .unwrap_or(&empty);
    let configuration = input_difference(old_configuration, &current.configuration, "key");
    let configuration_available = !old_configuration.is_empty();
    Ok(json!({
        "changed_inputs":files["changed_inputs"],"total_changed":files["total_changed"],"truncated":files["truncated"],
        "previous_input_index_available":old.is_some(),
        "configuration_changes":configuration,
        "previous_configuration_available":configuration_available,
        "environment_or_policy_changed":if configuration_available { configuration["total_changed"] != 0 } else { previous["source_hash"] != current.source_hash && files["total_changed"] == 0 },
        "remediation":if previous["source_hash"] != current.source_hash { json!({"command":["engine","build","--project",display_path(root),"--profile",selected_profile(previous).name()],"note":"Rebuild explicitly after reviewing the changed inputs; original scene/edit guards still require reconsideration."}) } else { Value::Null }
    }))
}

/// Keep provenance diagnostics bounded and disclose hashes, never compiler values.
#[cfg(feature = "full")]
pub fn input_difference(
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
    label: &str,
) -> Value {
    let paths = before
        .keys()
        .chain(after.keys())
        .collect::<std::collections::BTreeSet<_>>();
    let changed = paths
        .into_iter()
        .filter(|path| before.get(*path) != after.get(*path))
        .collect::<Vec<_>>();
    let rows = changed
        .iter()
        .take(32)
        .map(|path| {
            json!({label:path.chars().take(1024).collect::<String>(),
            "path_truncated":path.chars().count()>1024,
            "before":before.get(*path),"after":after.get(*path)})
        })
        .collect::<Vec<_>>();
    json!({"changed_inputs":rows,"total_changed":changed.len(),"truncated":changed.len()>32})
}

/// Recompute freshness without compiling, selecting a build, or writing status.
/// Use this for observation; `ensure_current_build` may execute trusted Cargo code.
#[cfg(feature = "full")]
pub fn status(path: &Path) -> Result<Value, CliError> {
    let (root, manifest) = manifest(path)?;
    let sources = identity::observe_sources(&root, &manifest)?;
    status_from_sources(&root, &sources)
}

#[cfg(feature = "full")]
pub fn status_from_sources(
    root: &Path,
    sources: &identity::SourceObservation,
) -> Result<Value, CliError> {
    let dev = sources.for_profile(BuildProfile::Dev);
    let release = sources.for_profile(BuildProfile::Release);
    let refresh = |value: Value| {
        let inputs = match selected_profile(&value) {
            BuildProfile::Dev => &dev,
            BuildProfile::Release => &release,
        };
        refresh_status_from_inputs(root, value, inputs)
    };
    let mut value = refresh(saved_status(root))?;
    // Export preserves the selected preview. Check each retained profile against
    // its own build environment so callers can verify a release without selecting
    // it or accidentally treating an older publication as current source.
    value["retained_profiles"] = json!({
        "dev": refresh(saved_profile_status(root, BuildProfile::Dev))?,
        "release": refresh(saved_profile_status(root, BuildProfile::Release))?
    });
    Ok(value)
}

/// Reuse parsed dependencies locally. Every observation rechecks source bytes,
/// lookup paths, build settings and the current environment for each profile.
#[cfg(feature = "full")]
#[derive(Default)]
pub struct BuildObservations {
    resolved: Option<(identity::SourceReadSet, identity::SourceObservation)>,
}

#[cfg(feature = "full")]
impl BuildObservations {
    pub fn status(&mut self, root: &Path, manifest: &Manifest) -> Result<Value, CliError> {
        let sources = match &self.resolved {
            Some((reads, sources)) if reads.matches(root, manifest, sources) => sources,
            _ => {
                &self
                    .resolved
                    .insert(identity::SourceReadSet::resolve(root, manifest)?)
                    .1
            }
        };
        status_from_sources(root, sources)
    }
}
