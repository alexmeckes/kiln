//! Trusted local Rust application builds and transport-independent project dispatch.
mod android;
mod application_identity;
mod cache_seed;
mod cargo;
mod cli_source_stamp;
mod desktop;
pub mod feedback;
pub mod native_authoring;
mod native_build;
pub(crate) mod native_play;
pub mod operation_session;
pub(crate) mod web_play;
pub(crate) use android::{build_android_player, features as android_features, package_android_apk};
mod identity;
mod physics_selection;
mod settings;
pub use settings::BuildSettings;
mod ios;
pub(crate) use ios::{build_ios_player, package_ios_app};
mod publication;
pub(crate) use desktop::{build_native_player, build_shell, executable_limit};
mod output;
mod packaging;
pub(crate) mod prerequisites;
mod progress;
mod service_process;
mod test_suite;
pub use test_suite::TestOptions;

use cargo::CargoArtifacts;
use cargo::{CargoPhase, run_cargo};
use progress::{PhaseProgress, emit};
use service_process::{ServiceChild, ServiceMode, ServiceRequest};

use crate::{
    Cli, CliError, Command, execute,
    project::{Project, confined_path},
    store::{atomic_write, atomic_write_new, digest, read_bounded},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command as Process, Stdio},
    time::{Duration, Instant},
};
use uuid::Uuid;

/// Cargo artifact names gain an executable suffix on Windows, including after
/// copying into the immutable application bundle.
fn executable_name(stem: &str) -> String {
    format!("{stem}{}", std::env::consts::EXE_SUFFIX)
}

const BINDGEN_VERSION: &str = "0.2.129";
const MAX_SOURCE_BYTES: u64 = 16 * 1024 * 1024;

/// Native and Wasm always use the same named build profile. The profile is part
/// of application identity, so checkpoints cannot silently cross optimizations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum BuildProfile {
    Dev,
    #[default]
    Release,
}

impl BuildProfile {
    fn name(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Release => "release",
        }
    }

    fn environment(self) -> BTreeMap<&'static str, &'static str> {
        match self {
            // Explicit overrides avoid a project's release LTO pipeline during
            // iteration. Dependency package overrides in Cargo.toml still apply.
            Self::Dev => BTreeMap::from([
                ("CARGO_PROFILE_DEV_DEBUG", "0"),
                ("CARGO_PROFILE_DEV_OPT_LEVEL", "0"),
                ("CARGO_PROFILE_DEV_LTO", "false"),
                ("CARGO_PROFILE_DEV_INCREMENTAL", "true"),
                ("CARGO_PROFILE_DEV_CODEGEN_UNITS", "256"),
                ("CARGO_PROFILE_DEV_SPLIT_DEBUGINFO", "off"),
            ]),
            Self::Release => BTreeMap::new(),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildRequest {
    #[serde(default)]
    pub profile: BuildProfile,
    #[serde(default)]
    pub native_only: bool,
}

fn selected_profile(value: &Value) -> BuildProfile {
    if value["status"] == "unbuilt" && value["profile"].is_null() {
        return BuildProfile::Dev;
    }
    serde_json::from_value(value["profile"].clone()).unwrap_or_default()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format_version: u32,
    pub name: String,
    pub entry_scene: String,
    pub game_crate: String,
    pub engine_path: PathBuf,
    #[serde(default)]
    pub tests: Vec<String>,
    #[serde(default)]
    pub build: BuildSettings,
}

pub fn has_manifest(root: &Path) -> bool {
    root.join("engine.toml").is_file()
}

/// File-oriented commands discover the nearest game manifest without changing
/// legacy single-file behavior for scenes outside an application project.
pub fn dispatch_cli(cli: &Cli) -> Option<Result<Value, CliError>> {
    // A job coordinator uses its recorded candidate and pinned worker. It must
    // not select a different application or rebuild after source changes.
    if matches!(cli.command, Command::ChangeJobWorker { .. }) {
        return None;
    }
    if engine_runtime::has_application()
        || matches!(
            cli.command,
            Command::Inspect {
                project: Some(_),
                ..
            }
        )
    {
        return None;
    }
    if matches!(cli.command, Command::Schema)
        && let Ok(root) = std::env::current_dir()
        && has_manifest(&root)
    {
        return Some(Project::open(&root).and_then(|project| project.schema()));
    }
    let scene = match &cli.command {
        Command::Inspect { scene, .. }
        | Command::Check { scene }
        | Command::Simulate { scene, .. }
        | Command::Apply {
            scene,
            project: None,
            ..
        }
        | Command::Undo {
            scene,
            project: None,
            ..
        }
        | Command::Transaction { scene, .. } => scene,
        _ => return None,
    };
    let path = fs::canonicalize(scene).ok()?;
    let root = path.parent()?.ancestors().find(|root| has_manifest(root))?;
    let relative = path.strip_prefix(root).ok()?.to_str()?.to_owned();
    Some((|| {
        let project = Project::open(root)?;
        match &cli.command {
            Command::Inspect {
                source_only: true, ..
            } => project.inspect_source(&relative),
            Command::Inspect { .. } => project.inspect(&relative),
            Command::Check { .. } => {
                let value = project.inspect_with_runtime(&relative, false)?;
                Ok(
                    json!({"valid":true,"document_id":value["document_id"],"document_revision":value["document_revision"],"scene_revision":value["scene_revision"],"validation_catalog":value["validation_catalog"],"diagnostics":[]}),
                )
            }
            Command::Simulate {
                ticks,
                seed,
                inputs,
                output,
                paths,
                no_checkpoint,
                ..
            } => {
                let inputs = match inputs {
                    Some(file) => serde_json::from_slice(&read_bounded(file, MAX_SOURCE_BYTES)?)
                        .map_err(crate::serialization_error)?,
                    None => Vec::new(),
                };
                let value = project.simulate_with_options(
                    &relative,
                    *ticks,
                    *seed,
                    inputs,
                    paths,
                    *no_checkpoint,
                )?;
                if let Some(output) = output {
                    if fs::canonicalize(output).ok().as_ref() == Some(&path) {
                        return Err(CliError::new(
                            "output_conflict",
                            "Simulation cannot replace its source",
                            json!({}),
                        ));
                    }
                    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
                        fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
                    }
                    atomic_write_new(output, &serde_json::to_vec_pretty(&value).unwrap())?;
                }
                Ok(value)
            }
            Command::Apply { request, .. } => project.apply(
                &relative,
                serde_json::from_slice(&read_bounded(request, MAX_SOURCE_BYTES)?)
                    .map_err(crate::serialization_error)?,
            ),
            Command::Undo {
                transaction,
                request_id,
                ..
            } => project.undo(
                &relative,
                transaction,
                request_id
                    .clone()
                    .unwrap_or_else(|| Uuid::new_v4().to_string()),
            ),
            Command::Transaction { request_id, .. } => dispatch(
                root,
                "transaction",
                json!({"path":relative,"request_id":request_id}),
            )
            .unwrap_or_else(|| {
                Err(CliError::new(
                    "application_dispatch",
                    "Expected a compiled application",
                    json!({}),
                ))
            }),
            _ => unreachable!(),
        }
    })())
}

pub fn manifest(root: &Path) -> Result<(PathBuf, Manifest), CliError> {
    let root = fs::canonicalize(root).map_err(|e| CliError::io(root, e))?;
    let file = confined_path(&root, "engine.toml", false)?;
    let text = String::from_utf8(read_bounded(&file, MAX_SOURCE_BYTES)?)
        .map_err(|e| CliError::new("invalid_manifest", e.to_string(), json!({})))?;
    let mut manifest: Manifest = toml::from_str(&text)
        .map_err(|e| CliError::new("invalid_manifest", e.to_string(), json!({"path":file})))?;
    if manifest.format_version != 1 || manifest.name.is_empty() || manifest.tests.len() > 128 {
        return Err(CliError::new(
            "invalid_manifest",
            "Expected format_version 1, a name, and at most 128 test scenarios",
            json!({}),
        ));
    }
    manifest.build.validate()?;
    manifest_input(&root, "entry_scene", &manifest.entry_scene)?;
    manifest_input(&root, "game_crate", &manifest.game_crate)?;
    if manifest.game_crate != "game" {
        return Err(CliError::new(
            "invalid_manifest",
            "This toolchain requires the game crate at game/ with package name game",
            json!({"game_crate":manifest.game_crate}),
        ));
    }
    for (index, test) in manifest.tests.iter().enumerate() {
        manifest_input(&root, &format!("tests[{index}]"), test)?;
    }
    let sdk = if manifest.engine_path.is_absolute() {
        manifest.engine_path.clone()
    } else {
        root.join(&manifest.engine_path)
    };
    manifest.engine_path = fs::canonicalize(&sdk).map_err(|e| CliError::io(&sdk, e))?;
    Ok((root, manifest))
}

fn manifest_input(root: &Path, field: &str, relative: &str) -> Result<PathBuf, CliError> {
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

fn source_files(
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
fn visit_source_files(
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

fn source_file_key(root: &Path, path: &Path, prefix: &str) -> String {
    format!(
        "{prefix}/{}",
        path.strip_prefix(root).unwrap().to_string_lossy()
    )
}

fn check_source_count(count: usize) -> Result<(), CliError> {
    if count > 10_000 {
        return Err(CliError::new(
            "file_limit",
            "Build input scan exceeded 10000 files",
            json!({}),
        ));
    }
    Ok(())
}

fn walk_source_files(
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

fn cargo_config_inputs(root: &Path, files: &mut BTreeMap<String, String>) -> Result<(), CliError> {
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

fn fingerprint(
    root: &Path,
    manifest: &Manifest,
    profile: BuildProfile,
) -> Result<String, CliError> {
    Ok(identity::observe(root, manifest, profile)?.source_hash)
}

fn metadata_path(root: &Path) -> PathBuf {
    root.join(".engine/build-status.json")
}
fn saved_status(root: &Path) -> Value {
    fs::read(metadata_path(root))
        .ok()
        .and_then(|v| serde_json::from_slice(&v).ok())
        .unwrap_or_else(|| json!({"status":"unbuilt","build_id":null,"diagnostics":[]}))
}
fn save_status(root: &Path, value: &Value) -> Result<(), CliError> {
    fs::create_dir_all(root.join(".engine")).map_err(|e| CliError::io(root, e))?;
    atomic_write(
        &metadata_path(root),
        &serde_json::to_vec_pretty(value).unwrap(),
    )
}

fn profile_status_path(root: &Path, profile: BuildProfile) -> PathBuf {
    root.join(format!(".engine/build-status-{}.json", profile.name()))
}

fn saved_profile_status(root: &Path, profile: BuildProfile) -> Value {
    fs::read(profile_status_path(root, profile))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(
            || json!({"status":"unbuilt","profile":profile,"build_id":null,"diagnostics":[]}),
        )
}

fn save_profile_status(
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
fn save_failed_status(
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

fn refresh_status_from_inputs(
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

fn published_inputs(root: &Path, build: &Value) -> Option<identity::BuildInputs> {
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

pub(crate) fn verify_web_binding_input(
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

fn input_changes(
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
fn input_difference(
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
pub fn status(path: &Path) -> Result<Value, CliError> {
    let (root, manifest) = manifest(path)?;
    let sources = identity::observe_sources(&root, &manifest)?;
    status_from_sources(&root, &sources)
}

fn status_from_sources(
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

// Cargo emits an unhashed libengine_web.rlib because that crate also builds a
// cdylib. Sharing targets across independent workspaces can overwrite that rlib
// while leaving another workspace's fingerprint fresh, duplicating runtime TLS.
// Keep each application's Cargo artifacts private; Cargo's registry/download
// cache remains shared normally.
fn target_directory(root: &Path) -> PathBuf {
    root.join(".engine/target")
}

fn artifact_path(root: &Path, path: Option<PathBuf>, kind: &str) -> Result<PathBuf, CliError> {
    let path = path.ok_or_else(|| {
        CliError::new(
            "build_artifact_missing",
            "Cargo did not report the expected application artifact",
            json!({"kind":kind}),
        )
    })?;
    let path = fs::canonicalize(&path).map_err(|error| CliError::io(&path, error))?;
    let target =
        fs::canonicalize(target_directory(root)).map_err(|error| CliError::io(root, error))?;
    if !path.starts_with(target)
        || (kind == "native"
            && path
                .extension()
                .is_some_and(|extension| extension == "wasm"))
    {
        return Err(CliError::new(
            "build_artifact_invalid",
            "Application artifacts must belong to the project-private target and native application must be executable on this host",
            json!({"kind":kind,"path":path}),
        ));
    }
    Ok(path)
}

fn copy_tree(source: &Path, target: &Path) -> Result<(), CliError> {
    fs::create_dir_all(target).map_err(|e| CliError::io(target, e))?;
    for entry in fs::read_dir(source).map_err(|e| CliError::io(source, e))? {
        let entry = entry.map_err(|e| CliError::io(source, e))?;
        let name = entry.file_name();
        if name == "pkg" || name == "scene.json" || name.to_string_lossy().starts_with('.') {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|e| CliError::io(&entry.path(), e))?;
        if kind.is_symlink() {
            return Err(CliError::new(
                "web_symlink",
                "SDK web inputs cannot be symlinks",
                json!({"path":entry.path()}),
            ));
        }
        if kind.is_dir() {
            copy_tree(&entry.path(), &target.join(name))?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target.join(name)).map_err(|e| CliError::io(target, e))?;
        }
    }
    Ok(())
}

pub fn build(path: &Path) -> Result<Value, CliError> {
    build_with_profile(path, BuildProfile::Release)
}

pub fn build_with_profile(path: &Path, profile: BuildProfile) -> Result<Value, CliError> {
    let result = build_profile_inner(path, profile, true, false);
    operation_session::invalidate_active(path);
    result
}

/// Compile and publish only the native application without Wasm or wasm-bindgen.
/// Native-only publications serve `engine test`, `engine profile`, `discover`,
/// `doctor`, and `inspect`, while web/export routes still require a paired build.
pub fn build_native_only(path: &Path, profile: BuildProfile) -> Result<Value, CliError> {
    let result = build_profile_inner(path, profile, true, true);
    operation_session::invalidate_active(path);
    result
}

pub fn build_request(path: &Path, request: BuildRequest) -> Result<Value, CliError> {
    if request.native_only {
        build_native_only(path, request.profile)
    } else {
        build_with_profile(path, request.profile)
    }
}

/// Production packaging must not change a development server's selected build.
pub fn production_build(path: &Path) -> Result<Value, CliError> {
    build_profile_inner(path, BuildProfile::Release, false, false)
}

/// Excludes compilation and selection while an operation verifies and publishes
/// against one selected application. Acquire only after application dispatch and
/// before any project/content/scene guard. Read-only status never takes this lock.
pub(crate) struct BuildSelectionGuard {
    _lock: fs::File,
}

pub(crate) fn guard_build_selection(root: &Path) -> Result<BuildSelectionGuard, CliError> {
    let directory = root.join(".engine");
    crate::store::create_durable_directory(&directory)?;
    let path = directory.join("build.lock");
    crate::store::history_file_exists(&path)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| CliError::io(&path, error))?;
    fs2::FileExt::lock_exclusive(&lock).map_err(|error| CliError::io(&path, error))?;
    Ok(BuildSelectionGuard { _lock: lock })
}

fn build_profile(path: &Path, profile: BuildProfile, select: bool) -> Result<Value, CliError> {
    build_profile_inner(path, profile, select, false)
}

fn build_profile_inner(
    path: &Path,
    profile: BuildProfile,
    select: bool,
    native_only: bool,
) -> Result<Value, CliError> {
    let (root, manifest) = manifest(path)?;
    // Fail before dependency resolution or compilation, not after an expensive Wasm build.
    if !native_only {
        prerequisites::check_bindgen(&manifest)?;
    }
    let waiting = PhaseProgress::start("build_lock");
    let _build_guard = guard_build_selection(&root)?;
    drop(waiting);
    fs::create_dir_all(root.join(".engine/builds")).map_err(|e| CliError::io(&root, e))?;
    let resolving = PhaseProgress::start("dependency_resolution");
    let mut metadata_command = cargo::project_metadata(&root);
    manifest.build.apply(&mut metadata_command);
    physics_selection::metadata_features(&manifest, &mut metadata_command)?;
    let metadata = metadata_command
        .output()
        .map_err(|e| prerequisites::start_error("cargo_metadata", &metadata_command, e))?;
    drop(resolving);
    if !metadata.status.success() {
        let error = CliError::new(
            "build_failed",
            String::from_utf8_lossy(&metadata.stderr),
            json!({"phase":"dependency_resolution","diagnostics":[],"exit_code":metadata.status.code()}),
        );
        let mut failed = saved_profile_status(&root, profile);
        failed["status"] = json!("failed");
        failed["current_source_hash"] = json!(fingerprint(&root, &manifest, profile)?);
        failed["stale"] = json!(true);
        failed["diagnostics"] = json!([]);
        failed["error"] = serde_json::to_value(&error).unwrap();
        save_failed_status(&root, profile, &failed, select)?;
        return Err(CliError::new(
            "build_failed",
            error.message.clone(),
            json!({"status":failed,"cause":error}),
        ));
    }
    let graph: Value =
        serde_json::from_slice(&metadata.stdout).map_err(crate::serialization_error)?;
    validate_dependency_roots(&root, &manifest, &graph)?;
    let observing = PhaseProgress::start("source_observation");
    let observed = identity::NativeObservation::resolve_profile(&root, &manifest, profile)?;
    drop(observing);
    let previous = saved_profile_status(&root, profile);
    let verifying = PhaseProgress::start("retained_artifact_verification");
    let reusable = if native_only {
        verified_native_build(&root, &previous)
    } else {
        verified_build(&root, &previous)
    }
    .ok()
    .filter(|_| previous["provenance"]["format_version"] == 2);
    let historical = if previous["status"] == "ready"
        && previous["source_hash"] == observed.inputs.source_hash
        && reusable.is_some()
    {
        None
    } else if native_only {
        find_historical_native_publication(
            &root,
            profile,
            &observed.inputs,
            previous["build_id"].as_str(),
            false,
        )
        .map(|(status, _)| status)
    } else {
        find_historical_publication(
            &root,
            profile,
            &observed.inputs,
            previous["build_id"].as_str(),
        )
    };
    drop(verifying);
    if let Some(matched) = if previous["status"] == "ready"
        && previous["source_hash"] == observed.inputs.source_hash
        && reusable.is_some()
    {
        Some((previous.clone(), false))
    } else {
        historical.map(|status| (status, true))
    } {
        let (candidate, from_history) = matched;
        // Payload verification may race a source edit. Read every input again
        // against the original dependency resolution before reusing the bundle.
        observed.verify()?;
        let mut current = refresh_status_from_inputs(&root, candidate, &observed.inputs)?;
        let is_native_only = current["provenance"]["native_only"] == true;
        current["artifact_actions"] = if is_native_only {
            json!({"native":"reused","wasm":"skipped","web":"skipped"})
        } else {
            json!({"native":"reused","wasm":"reused","web":"reused"})
        };
        current["build_reused"] = json!(true);
        current["successful_build_timings_ms"] =
            json!({"native_cargo":0,"wasm_cargo":0,"bindgen_and_staging":0});
        // Stored Cargo reports describe the original compile, not this reuse.
        current["cargo_output"] = json!({"native":null,"wasm":null});
        let (seed_reason, plan_reason) = if from_history {
            (
                "verified_historical_publication_reused",
                "unchanged_inputs_and_verified_historical_payloads",
            )
        } else {
            (
                "verified_publication_reused",
                "unchanged_inputs_and_verified_payloads",
            )
        };
        current["build_cache_seed"] = json!({"status":"not_needed","reason":seed_reason});
        emit(
            json!({"phase":"build_plan","profile":profile,"status":"reused",
            "reason":[plan_reason],"artifact_actions":current["artifact_actions"]}),
        );
        if from_history {
            save_profile_status(&root, profile, &current, select)?;
        } else if select {
            save_status(&root, &current)?;
        }
        return Ok(current);
    }
    let inputs = observed.inputs;
    let mut plan = identity::rebuild_plan(&previous, &inputs);
    if reusable.is_none() {
        plan["native"] = json!(true);
        plan["wasm"] = json!(!native_only);
        plan["web"] = json!(!native_only);
        plan["reason"]
            .as_array_mut()
            .expect("plan reasons")
            .push(json!("retained_payload_unverified"));
    }
    if native_only {
        plan["wasm"] = json!(false);
        plan["web"] = json!(false);
    }
    let compile_native = reusable.is_none() || plan["native"] == true;
    let compile_wasm = !native_only && (reusable.is_none() || plan["wasm"] == true);
    emit(
        json!({"phase":"build_plan","profile":profile,"status":"planned","plan":plan,
        "invalidation":input_changes(&root, &previous, &inputs)?}),
    );
    let mut diagnostics = Vec::new();
    let build_cache_seed = if compile_native || compile_wasm {
        cache_seed::seed(
            &root,
            &manifest,
            &inputs,
            profile,
            &graph,
            if native_only {
                cache_seed::SeedTargets::Host
            } else {
                cache_seed::SeedTargets::HostAndWasm
            },
        )
    } else {
        json!({"status":"not_needed","reason":"verified_native_and_wasm_reused"})
    };
    let attempt = (|| {
        let wasm_started = Instant::now();
        let wasm_artifacts = if compile_wasm {
            // Browser validators come from the simulation closure. Native CLI
            // authoring provenance must not force unrelated Wasm compilation.
            run_cargo(
                &root,
                &[
                    "build",
                    "--locked",
                    "-p",
                    "engine_project_web",
                    "--target",
                    "wasm32-unknown-unknown",
                ],
                cargo::FactoryEnvironment::wasm(&inputs),
                &mut diagnostics,
                profile,
                CargoPhase::WasmBuild,
            )?
        } else {
            CargoArtifacts::default()
        };
        let wasm_ms = if compile_wasm {
            wasm_started.elapsed().as_secs_f64() * 1000.0
        } else {
            0.0
        };
        let staging_started = Instant::now();
        let _staging_progress = PhaseProgress::start("bindgen_and_staging");
        let staging = root.join(format!(".engine/builds/.staging-{}", Uuid::new_v4()));
        fs::create_dir(&staging).map_err(|error| CliError::io(&staging, error))?;
        let result: Result<Value, CliError> = (|| {
            let web = staging.join("web");
            if !native_only {
                let copy_progress = PhaseProgress::start("package_copy_web");
                copy_tree(&manifest.engine_path.join("web"), &web)?;
                drop(copy_progress);
            }
            // Cargo targets share one private cache, so their builds remain
            // serial. Once Wasm is linked, bindgen owns only its staging output
            // and can overlap native linking and the factory identity probe.
            // Join both paths before observing sources or publishing any bytes.
            let native_build = packaging::with_native(
                || {
                    if native_only {
                        return Ok(());
                    }
                    let _bindgen_progress = PhaseProgress::start("package_bindgen");
                    if compile_wasm {
                        let wasm = artifact_path(&root, wasm_artifacts.wasm.clone(), "wasm")?;
                        bindgen_package(&manifest, &wasm, &web, profile)?;
                    } else {
                        publication::copy_package(
                            &reusable
                                .as_ref()
                                .expect("verified Wasm reuse")
                                .join("web/pkg"),
                            &web.join("pkg"),
                        )?;
                    }
                    Ok(())
                },
                || {
                    let native_started = Instant::now();
                    let native_artifacts = if compile_native {
                        run_cargo(
                            &root,
                            &["build", "--locked", "-p", "engine_project_native"],
                            cargo::FactoryEnvironment::native(&inputs),
                            &mut diagnostics,
                            profile,
                            CargoPhase::NativeBuild,
                        )?
                    } else {
                        CargoArtifacts::default()
                    };
                    let native_ms = if compile_native {
                        native_started.elapsed().as_secs_f64() * 1000.0
                    } else {
                        0.0
                    };
                    let native_artifact = if compile_native {
                        artifact_path(&root, native_artifacts.native.clone(), "native")?
                    } else {
                        reusable
                            .as_ref()
                            .expect("verified native reuse")
                            .join(executable_name("engine_project"))
                    };
                    let capabilities =
                        application_identity::verify(&root, &native_artifact, &inputs.identities)?;
                    Ok((native_artifacts, native_ms, native_artifact, capabilities))
                },
            )?;
            let (native_artifacts, native_ms, native_artifact, capabilities) = native_build;
            require_unchanged_inputs(&root, &manifest, profile, &inputs.source_hash)?;
            let payload_progress = PhaseProgress::start("package_payloads");
            if !native_only {
                verify_bridge(&web)?;
                fs::copy(
                    confined_path(&root, &manifest.entry_scene, false)?,
                    web.join("scene.json"),
                )
                .map_err(|error| CliError::io(&web, error))?;
            }
            let executable = staging.join(executable_name("engine_project"));
            fs::copy(&native_artifact, &executable)
                .map_err(|error| CliError::io(&executable, error))?;
            let input_bytes = serde_json::to_vec(&inputs).map_err(crate::serialization_error)?;
            let input_hash = digest(&input_bytes);
            atomic_write_new(&staging.join("inputs.json"), &input_bytes)?;
            let native_hash =
                digest(&fs::read(&executable).map_err(|error| CliError::io(&executable, error))?);
            // Older publications did not track the native renderer. Only carry
            // capture eligibility across reuse from a verified, attested bundle.
            let native_capture = capabilities.native_capture
                && (compile_native || previous["provenance"]["native_capture"] == true);
            let (build_id, mut provenance) = if native_only {
                let build_id = native_only_publication_identity(
                    &inputs.source_hash,
                    &input_hash,
                    &native_hash,
                    native_capture,
                );
                let payloads = json!({"native": native_hash});
                let provenance = json!({
                    "format_version": 2,
                    "native_only": true,
                    "build_id": build_id,
                    "source_hash": inputs.source_hash,
                    "identities": inputs.identities,
                    "input_hash": input_hash,
                    "application": manifest.name,
                    "payloads": payloads,
                    "cargo_target_scope": "project_private",
                    "profile": profile,
                    "profile_overrides": profile.environment()
                });
                (build_id, provenance)
            } else {
                let wasm_hash = digest(
                    &fs::read(web.join("pkg/engine_web_bg.wasm"))
                        .map_err(|error| CliError::io(&web, error))?,
                );
                let web_source_hash = publication::web_hash(&web, None)?;
                let build_id = publication_identity(
                    &inputs.source_hash,
                    &input_hash,
                    &native_hash,
                    &wasm_hash,
                    &web_source_hash,
                    native_capture,
                );
                publication::stamp_studio(&web, &build_id)?;
                let payloads = json!({"native":native_hash,"wasm":wasm_hash,"web":publication::web_hash(&web, None)?});
                let provenance = json!({
                    "format_version":2,"build_id":build_id,"source_hash":inputs.source_hash,
                    "identities":inputs.identities,"input_hash":input_hash,"web_source_hash":web_source_hash,
                    "application":manifest.name,"payloads":payloads,"bindgen":BINDGEN_VERSION,
                    "cargo_target_scope":"project_private","profile":profile,"profile_overrides":profile.environment()
                });
                (build_id, provenance)
            };
            if native_capture {
                provenance["native_capture"] = json!(true);
            }
            atomic_write_new(
                &staging.join("provenance.json"),
                &serde_json::to_vec_pretty(&provenance).map_err(crate::serialization_error)?,
            )?;
            drop(payload_progress);
            let guard_progress = PhaseProgress::start("package_source_guard");
            require_unchanged_inputs(&root, &manifest, profile, &inputs.source_hash)?;
            drop(guard_progress);
            let published = root.join(".engine/builds").join(&build_id);
            if published.exists() {
                fs::remove_dir_all(&staging).map_err(|error| CliError::io(&staging, error))?;
            } else {
                fs::rename(&staging, &published)
                    .map_err(|error| CliError::io(&published, error))?;
            }
            let artifact_actions = if native_only {
                json!({"native":if compile_native {"compiled"} else {"reused"},"wasm":"skipped","web":"skipped"})
            } else {
                json!({"native":if compile_native {"compiled"} else {"reused"},"wasm":if compile_wasm {"compiled"} else {"reused"},"web":"packaged"})
            };
            let web_path = if native_only {
                Value::Null
            } else {
                json!(published.join("web"))
            };
            let mut ready = json!({
                "build_cache_seed":build_cache_seed,
                "cargo_output":{"native":native_artifacts.report.summary(),"wasm":wasm_artifacts.report.summary()},
                "artifact_actions":artifact_actions,
                "last_build_plan":plan,"build_changes":input_changes(&root, &previous, &inputs)?,"build_reused":false,
                "status":"ready","native_only":native_only,"profile":profile,"build_settings":inputs.build_settings,"caller_job_limit_overridden":std::env::var_os("CARGO_BUILD_JOBS").is_some(),"build_id":build_id,"source_hash":inputs.source_hash,
                "identities":inputs.identities,"current_identities":inputs.identities,"current_source_hash":inputs.source_hash,
                "stale":false,"diagnostics":diagnostics,
                "successful_build_timings_ms":{"native_cargo":native_ms,"wasm_cargo":wasm_ms,"bindgen_and_staging":staging_started.elapsed().as_secs_f64()*1000.0},
                "native":published.join(executable_name("engine_project")),"web":web_path,"provenance":provenance
            });
            // Existing immutable publications must be just as intact as newly
            // staged ones; never bless corrupted retained bytes on a cache hit.
            let verify_progress = PhaseProgress::start("package_verify");
            if native_only {
                verified_native_build(&root, &ready)?;
            } else {
                verified_build(&root, &ready)?;
            }
            drop(verify_progress);
            ready["rebuild_plan"] = identity::rebuild_plan(&ready, &inputs);
            ready["stale_domains"] = json!([]);
            save_profile_status(&root, profile, &ready, select)?;
            Ok(ready)
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&staging);
        }
        result
    })();
    match attempt {
        Ok(value) => Ok(value),
        Err(error) => {
            let mut failed = previous;
            failed["build_cache_seed"] = build_cache_seed;
            failed["status"] = json!("failed");
            failed["current_source_hash"] = json!(inputs.source_hash);
            failed["current_identities"] = json!(inputs.identities);
            failed["stale"] = json!(true);
            failed["diagnostics"] = json!(diagnostics);
            failed["error"] = serde_json::to_value(&error).unwrap();
            save_failed_status(&root, profile, &failed, select)?;
            Err(CliError::new(
                "build_failed",
                error.message.clone(),
                json!({"status":failed,"cause":error}),
            ))
        }
    }
}

/// Strip the Windows `\\?\` verbatim path prefix (`\\?\C:\...` -> `C:\...`,
/// `\\?\UNC\srv\share` -> `\\srv\share`) for human-facing manifests and CLI
/// remediation commands. Keep `fs::canonicalize()` paths intact for internal
/// containment and provenance comparisons.
pub fn display_path(path: &Path) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path.to_path_buf();
    };
    let Some(rest) = raw.strip_prefix(r"\\?\") else {
        return path.to_path_buf();
    };
    if rest.len() > 4
        && rest
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"UNC\"))
    {
        return PathBuf::from(format!(r"\\{}", &rest[4..]));
    }
    let bytes = rest.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

fn canonical_or_raw(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn validate_dependency_roots(
    root: &Path,
    manifest: &Manifest,
    graph: &Value,
) -> Result<(), CliError> {
    physics_selection::validate_project(root, manifest, graph)?;
    let canonical_root = canonical_or_raw(root);
    let canonical_sdk = canonical_or_raw(&manifest.engine_path);
    for package in graph["packages"].as_array().into_iter().flatten() {
        if package["source"].is_null() {
            let file = Path::new(package["manifest_path"].as_str().unwrap_or(""));
            let canonical_file = canonical_or_raw(file);
            if !canonical_file.starts_with(&canonical_root)
                && !canonical_file.starts_with(&canonical_sdk)
            {
                return Err(CliError::new(
                    "untracked_path_dependency",
                    "Path dependencies must be inside the project or selected SDK for build provenance",
                    json!({"path":file}),
                ));
            }
        }
    }
    Ok(())
}

fn require_unchanged_inputs(
    root: &Path,
    manifest: &Manifest,
    profile: BuildProfile,
    expected: &str,
) -> Result<(), CliError> {
    let actual = fingerprint(root, manifest, profile)?;
    require_source_hash(expected, &actual)
}

fn require_source_hash(expected: &str, actual: &str) -> Result<(), CliError> {
    if actual != expected {
        return Err(CliError::new(
            "build_inputs_changed",
            "Source changed during the build; retry to publish a coherent application",
            json!({"before":expected,"after":actual}),
        ));
    }
    Ok(())
}

fn publication_identity(
    source: &str,
    inputs: &str,
    native: &str,
    wasm: &str,
    web: &str,
    native_capture: bool,
) -> String {
    let mut fields = json!({"source":source,"inputs":inputs,"native":native,"wasm":wasm,"web":web});
    // Bind the positive attestation to the exact executable while preserving
    // the content address of every ordinary and pre-capability publication.
    if native_capture {
        fields["native_capture"] = json!(true);
    }
    digest(&serde_json::to_vec(&fields).expect("publication identity JSON"))
}

fn native_only_publication_identity(
    source: &str,
    inputs: &str,
    native: &str,
    native_capture: bool,
) -> String {
    let mut fields = json!({"source":source,"inputs":inputs,"native":native,"native_only":true});
    if native_capture {
        fields["native_capture"] = json!(true);
    }
    digest(&serde_json::to_vec(&fields).expect("native-only publication identity JSON"))
}

fn bindgen_args(profile: BuildProfile) -> Vec<&'static str> {
    let mut args = vec!["--target", "web", "--out-name", "engine_web"];
    if profile == BuildProfile::Release {
        args.push("--remove-name-section");
    }
    args.push("--out-dir");
    args
}

fn bindgen_package(
    manifest: &Manifest,
    wasm: &Path,
    web: &Path,
    profile: BuildProfile,
) -> Result<(), CliError> {
    let bindgen = prerequisites::check_bindgen(manifest)?;
    let output = Process::new(&bindgen)
        .arg(wasm)
        .args(bindgen_args(profile))
        .arg(web.join("pkg"))
        .output()
        .map_err(|error| CliError::new("bindgen_failed", error.to_string(), json!({})))?;
    if !output.status.success() {
        return Err(CliError::new(
            "bindgen_failed",
            String::from_utf8_lossy(&output.stderr),
            json!({}),
        ));
    }
    Ok(())
}

fn verify_bridge(web: &Path) -> Result<(), CliError> {
    let js = fs::read_to_string(web.join("pkg/engine_web.js"))
        .map_err(|error| CliError::io(web, error))?;
    for symbol in [
        "class WasmSimulation",
        "class ArenaRenderer",
        "function initialize",
    ] {
        if !js.contains(symbol) {
            return Err(CliError::new(
                "bridge_link_failed",
                format!("Generated application omitted public binding {symbol}"),
                json!({}),
            ));
        }
    }
    Ok(())
}

fn verified_build(root: &Path, status: &Value) -> Result<PathBuf, CliError> {
    verified_build_inner(root, status, true)
}

/// Verify provenance, input index, publication identity and the native
/// executable SHA-256 without hashing the browser Wasm/web tree. Use only on
/// native-only routes (`NativeUse::Feedback`/`Authoring`/`Capture`).
fn verified_native_build(root: &Path, status: &Value) -> Result<PathBuf, CliError> {
    verified_build_inner(root, status, false)
}

fn verified_build_inner(
    root: &Path,
    status: &Value,
    verify_web: bool,
) -> Result<PathBuf, CliError> {
    let root = fs::canonicalize(root).map_err(|error| CliError::io(root, error))?;
    let id = status["build_id"]
        .as_str()
        .filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| {
            CliError::new(
                "build_missing",
                "No successful application build exists",
                json!({}),
            )
        })?;
    if !matches!(status["provenance"]["format_version"], Value::Null)
        && status["provenance"]["format_version"] != 1
        && status["provenance"]["format_version"] != 2
    {
        return Err(CliError::new(
            "build_corrupt",
            "Unsupported build provenance format",
            json!({"build_id":id}),
        ));
    }
    if selected_profile(status) != selected_profile(&status["provenance"])
        || status["source_hash"] != status["provenance"]["source_hash"]
    {
        return Err(CliError::new(
            "build_corrupt",
            "Selected profile or source identity differs from compiled provenance",
            json!({"build_id": id}),
        ));
    }
    let is_native_only = status["provenance"]["native_only"] == true;
    if is_native_only && verify_web {
        let profile = selected_profile(status).name();
        return Err(CliError::new(
            "build_not_fresh",
            "This operation requires a paired Wasm/web build; run engine build without --native-only",
            json!({
                "build_id": id,
                "native_only": true,
                "remediation": {
                    "command": ["engine", "build", "--project", root, "--profile", profile],
                    "mcp_tool": "engine_build",
                    "note": "Build the paired native+Wasm bundle before running browser/web/export operations."
                }
            }),
        ));
    }
    let base = root.join(".engine/builds").join(id);
    let web_matches = if is_native_only {
        status["web"].is_null()
    } else {
        status["web"].as_str().map(Path::new) == Some(base.join("web").as_path())
    };
    if status["native"].as_str().map(Path::new)
        != Some(base.join(executable_name("engine_project")).as_path())
        || !web_matches
    {
        return Err(CliError::new(
            "build_corrupt",
            "Build metadata paths differ from its content-addressed bundle",
            json!({"build_id":id}),
        ));
    }
    let verify_payload = |name: &str, file: PathBuf| {
        if status["provenance"]["payloads"][name] != crate::store::file_digest(&file)? {
            return Err(CliError::new(
                "build_corrupt",
                "Compiled payload differs from its provenance",
                json!({"path":file}),
            ));
        }
        Ok(())
    };
    let native = || verify_payload("native", base.join(executable_name("engine_project")));
    if status["provenance"]["format_version"] == 2 {
        // The metadata/browser scan can run alongside the native digest, with
        // native errors retaining their original priority.
        native_build::independent_reads(native, || {
            if verify_web {
                verify_publication(&base, status, id)
            } else {
                verify_publication_metadata(&base, status, id)
            }
        })?;
    } else {
        native()?;
        if verify_web {
            verify_payload("wasm", base.join("web/pkg/engine_web_bg.wasm"))?;
        }
    }
    Ok(base)
}

/// Verify `provenance.json`, `inputs.json`, `identities`, `input_hash`, and the
/// content-addressed `publication_identity` binding.
fn verify_publication_metadata(base: &Path, status: &Value, id: &str) -> Result<(), CliError> {
    let corrupt = || {
        CliError::new(
            "build_corrupt",
            "Published bundle differs from its provenance",
            json!({"build_id":id}),
        )
    };
    let provenance = &status["provenance"];
    let stored: Value = serde_json::from_slice(&read_bounded(
        &base.join("provenance.json"),
        MAX_SOURCE_BYTES,
    )?)
    .map_err(|_| corrupt())?;
    let input_bytes = read_bounded(&base.join("inputs.json"), MAX_SOURCE_BYTES)?;
    let inputs: identity::BuildInputs =
        serde_json::from_slice(&input_bytes).map_err(|_| corrupt())?;
    let input_hash = digest(&input_bytes);
    let identities =
        serde_json::to_value(&inputs.identities).map_err(crate::serialization_error)?;
    let expected_id = if provenance["native_only"] == true {
        native_only_publication_identity(
            &inputs.source_hash,
            &input_hash,
            provenance["payloads"]["native"]
                .as_str()
                .ok_or_else(corrupt)?,
            provenance["native_capture"] == true,
        )
    } else {
        publication_identity(
            &inputs.source_hash,
            &input_hash,
            provenance["payloads"]["native"]
                .as_str()
                .ok_or_else(corrupt)?,
            provenance["payloads"]["wasm"]
                .as_str()
                .ok_or_else(corrupt)?,
            provenance["web_source_hash"].as_str().ok_or_else(corrupt)?,
            provenance["native_capture"] == true,
        )
    };
    if &stored != provenance
        || provenance["build_id"] != id
        || inputs.format_version != 2
        || inputs.source_hash != status["source_hash"]
        || identities != status["identities"]
        || identities != provenance["identities"]
        || provenance["input_hash"] != input_hash
        || identities.as_object().is_none_or(|fields| {
            fields.values().any(|value| {
                value.as_str().is_none_or(|value| {
                    value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
            })
        })
        || expected_id != id
    {
        return Err(corrupt());
    }
    Ok(())
}

/// Compatibility and reuse rely on the complete immutable publication, not
/// merely its two executables. Verify the input index and executing Studio stamp
/// against the same content address before any bytes can be reused.
fn verify_publication(base: &Path, status: &Value, id: &str) -> Result<(), CliError> {
    verify_publication_metadata(base, status, id)?;
    let provenance = &status["provenance"];
    let web = base.join("web");
    let hashes = publication::observe_web(&web, Some(id))?;
    if provenance["payloads"]["web"] != hashes.payload
        || provenance["web_source_hash"] != hashes.source
        || hashes.wasm.as_deref() != provenance["payloads"]["wasm"].as_str()
        || hashes.wasm.is_none()
    {
        return Err(CliError::new(
            "build_corrupt",
            "Published bundle differs from its provenance",
            json!({"build_id":id}),
        ));
    }
    Ok(())
}

const MAX_HISTORICAL_BUILD_SCAN: usize = 256;

/// Scan `.engine/builds/*/` for a previously published, verified format-v2
/// bundle matching `(profile, source_hash, identities)` so rollbacks and branch
/// switches reuse intact publications without recompiling.
fn find_historical_publication(
    root: &Path,
    profile: BuildProfile,
    inputs: &identity::BuildInputs,
    skip_id: Option<&str>,
) -> Option<Value> {
    find_historical_publication_inner(root, profile, inputs, skip_id, true, false).map(|(s, _)| s)
}

fn find_historical_native_publication(
    root: &Path,
    profile: BuildProfile,
    inputs: &identity::BuildInputs,
    skip_id: Option<&str>,
    require_capture: bool,
) -> Option<(Value, PathBuf)> {
    find_historical_publication_inner(root, profile, inputs, skip_id, false, require_capture)
}

fn find_historical_publication_inner(
    root: &Path,
    profile: BuildProfile,
    inputs: &identity::BuildInputs,
    skip_id: Option<&str>,
    verify_web: bool,
    require_capture: bool,
) -> Option<(Value, PathBuf)> {
    if !inputs.boundary.fallback_reasons.is_empty() {
        return None;
    }
    let root = fs::canonicalize(root).ok()?;
    let builds_dir = root.join(".engine/builds");
    let entries = fs::read_dir(&builds_dir).ok()?;
    let mut ids = Vec::new();
    for entry in entries.flatten().take(MAX_HISTORICAL_BUILD_SCAN) {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_dir() || kind.is_symlink() {
            continue;
        }
        let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if id.len() == 64
            && id.bytes().all(|b| b.is_ascii_hexdigit())
            && skip_id != Some(id.as_str())
        {
            ids.push(id);
        }
    }
    ids.sort();
    let expected_identities = serde_json::to_value(&inputs.identities).ok()?;
    for id in ids {
        let base = builds_dir.join(&id);
        let Ok(bytes) = read_bounded(&base.join("provenance.json"), MAX_SOURCE_BYTES) else {
            continue;
        };
        let Ok(provenance) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let is_native_only = provenance["native_only"] == true;
        if provenance["format_version"] != 2
            || provenance["build_id"].as_str() != Some(id.as_str())
            || selected_profile(&provenance) != profile
            || provenance["source_hash"].as_str() != Some(inputs.source_hash.as_str())
            || provenance["identities"] != expected_identities
            || (verify_web && is_native_only)
            || (!is_native_only && provenance["bindgen"].as_str() != Some(BINDGEN_VERSION))
            || (require_capture && provenance["native_capture"] != true)
        {
            continue;
        }
        let candidate = json!({
            "status": "ready",
            "native_only": is_native_only,
            "profile": profile,
            "build_id": id,
            "source_hash": inputs.source_hash,
            "identities": expected_identities,
            "diagnostics": [],
            "native": base.join(executable_name("engine_project")),
            "web": if is_native_only { Value::Null } else { json!(base.join("web")) },
            "provenance": provenance,
        });
        if let Ok(verified_dir) = verified_build_inner(&root, &candidate, verify_web) {
            return Some((candidate, verified_dir));
        }
    }
    None
}

/// Read the atomically selected immutable bundle, including the last good bundle
/// while edits fail to build. The service must switch JS/Wasm with its API worker.
pub fn selected_web(root: &Path) -> Option<PathBuf> {
    let saved = saved_status(root);
    let id = saved["build_id"].as_str()?;
    if id.len() != 64 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(root.join(".engine/builds").join(id).join("web"))
}

/// Return a verified current bundle, compiling and selecting one when necessary.
/// This is an effectful operation: it can run Cargo and invalidate old saves by
/// publishing a changed simulation identity. Read-only callers should use `status`.
pub fn ensure_current_build(root: &Path) -> Result<Value, CliError> {
    let value = status(root)?;
    if value["status"] != "ready"
        || value["stale"] == true
        || value["provenance"]["native_only"] == true
    {
        return build_with_profile(root, selected_profile(&value));
    }
    verified_build(root, &value)?;
    Ok(value)
}

/// Return a verified current native build for native-only commands (`engine test`)
/// without requiring `wasm-bindgen` when it is absent. Reuses an intact paired
/// build if already current; falls back to `--native-only` when `wasm-bindgen`
/// is unavailable.
fn ensure_current_native_build(root: &Path) -> Result<Value, CliError> {
    let value = status(root)?;
    if value["status"] == "ready" && value["stale"] != true {
        verified_native_build(root, &value)?;
        return Ok(value);
    }
    let (_, manifest) = manifest(root)?;
    let profile = selected_profile(&value);
    if prerequisites::check_bindgen(&manifest).is_ok() {
        build_with_profile(root, profile)
    } else {
        build_native_only(root, profile)
    }
}

/// Compatibility alias for `ensure_current_build`; this may compile and select.
pub fn current_build(root: &Path) -> Result<Value, CliError> {
    ensure_current_build(root)
}

/// Verify a selected publication without compiling or persisting refreshed status.
pub(crate) fn observe_current_build(root: &Path) -> Result<Value, CliError> {
    verify_current_status(root, status(root)?)
}

/// Verify a selected publication's provenance, inputs and native executable
/// without hashing the ~48 MiB `web/` directory (for native-only read operations).
pub(crate) fn observe_current_native_build(root: &Path) -> Result<Value, CliError> {
    verify_current_status_inner(root, status(root)?, false)
}

fn verify_current_status(root: &Path, build: Value) -> Result<Value, CliError> {
    let verify_web = build["provenance"]["native_only"] != true;
    verify_current_status_inner(root, build, verify_web)
}

fn verify_current_status_inner(
    root: &Path,
    build: Value,
    verify_web: bool,
) -> Result<Value, CliError> {
    if build["status"] != "ready" || build["stale"] == true {
        let profile = selected_profile(&build).name();
        let remediation = json!({
            "command": ["engine", "build", "--project", display_path(root), "--profile", profile],
            "mcp_tool": "engine_build",
            "note": "Run an explicit build to refresh the selected application before retrying this read-only operation."
        });
        return Err(CliError::new(
            "build_not_fresh",
            "This read-only operation requires a fresh selected build; run engine build explicitly first",
            json!({
                "status": build["status"],
                "stale": build["stale"],
                "invalidation": build["invalidation"],
                "rebuild_plan": build["rebuild_plan"],
                "build_settings": build["build_settings"],
                "remediation": remediation,
            }),
        ));
    }
    if verify_web {
        verified_build(root, &build)?;
    } else {
        verified_native_build(root, &build)?;
    }
    Ok(build)
}

pub fn dispatch(root: &Path, operation: &str, args: Value) -> Option<Result<Value, CliError>> {
    dispatch_operation(root, operation, args, false)
}

/// Profiling must observe a previously selected, verified build. It may not
/// compile, select a profile, or refresh persistent build metadata as a side effect.
pub fn dispatch_read_only(
    root: &Path,
    operation: &str,
    args: Value,
) -> Option<Result<Value, CliError>> {
    dispatch_operation(root, operation, args, true)
}

/// Runs one project operation in an application worker and returns its result.
/// The worker reads `args` from stdin and answers with a JSON envelope on stdout.
fn call_application(
    native: &Path,
    root: &Path,
    operation: &str,
    args: &Value,
) -> Result<Value, CliError> {
    let mut child = Process::new(native)
        .args(["project-operation", "--project"])
        .arg(root)
        .args(["--operation", operation])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // Suite progress belongs to the outer command's stderr observer.
        .stderr(if operation == "test_scenarios" {
            Stdio::inherit()
        } else {
            Stdio::piped()
        })
        .spawn()
        .map_err(|e| CliError::io(native, e))?;
    {
        let mut stdin = std::io::BufWriter::with_capacity(64 * 1024, child.stdin.take().unwrap());
        serde_json::to_writer(&mut stdin, args)
            .and_then(|()| stdin.flush().map_err(serde_json::Error::io))
            .map_err(|e| CliError::new("application_input", e.to_string(), json!({})))?;
    }
    let result = child
        .wait_with_output()
        .map_err(|e| CliError::new("application_wait", e.to_string(), json!({})))?;
    let mut envelope: Value = serde_json::from_slice(&result.stdout).map_err(|e| {
        CliError::new(
            "application_protocol",
            e.to_string(),
            json!({"stderr":String::from_utf8_lossy(&result.stderr)}),
        )
    })?;
    if envelope["ok"] == true {
        Ok(envelope["result"].take())
    } else {
        let e = &envelope["error"];
        Err(CliError::new(
            e["code"].as_str().unwrap_or("application_error"),
            e["message"].as_str().unwrap_or("Application failed"),
            e["details"].clone(),
        ))
    }
}

fn current_exe_canonical() -> Option<&'static PathBuf> {
    static CURRENT_EXE: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    CURRENT_EXE
        .get_or_init(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| fs::canonicalize(p).ok())
        })
        .as_ref()
}

fn dispatch_operation(
    root: &Path,
    operation: &str,
    args: Value,
    read_only: bool,
) -> Option<Result<Value, CliError>> {
    if let Some(result) = native_authoring::local_dispatch(root, operation) {
        return result;
    }
    if !has_manifest(root) {
        return None;
    }
    // Inside a parent-verified `project-operation-worker`, the parent server has
    // already verified freshness for this exact `(root, build_id, native)` before
    // sending the request line; execute locally without re-hashing the project.
    if operation_session::is_supervised_worker()
        && operation != "export"
        && engine_runtime::has_application()
    {
        return None;
    }
    let current_executable = current_exe_canonical();
    let saved = saved_status(root);
    if !read_only
        && operation != "export"
        && engine_runtime::has_application()
        && saved["native"]
            .as_str()
            .and_then(|p| fs::canonicalize(p).ok())
            .as_ref()
            == current_executable
    {
        return None;
    }
    let result = (|| {
        let build = match if read_only {
            if matches!(
                operation,
                "export" | "dev_web_play" | "dev_web_play_package"
            ) {
                verify_current_status_inner(root, status(root)?, true)
            } else {
                observe_current_native_build(root)
            }
        } else if operation == "export" {
            production_build(root)
        } else {
            ensure_current_build(root)
        } {
            Ok(build) => build,
            Err(error) => {
                operation_session::invalidate_active(root);
                return Err(error);
            }
        };
        let native = PathBuf::from(build["native"].as_str().ok_or_else(|| {
            operation_session::invalidate_active(root);
            CliError::new(
                "build_missing",
                "Native application is unavailable",
                json!({}),
            )
        })?);
        if current_executable.is_some()
            && fs::canonicalize(&native).ok().as_ref() == current_executable
        {
            return Ok(None);
        }
        if !matches!(operation, "test_scenarios" | "export")
            && let Some(build_id) = build["build_id"].as_str()
            && let Some(outcome) = operation_session::invoke_active(
                root, build_id, &native, operation, &args, read_only,
            )
        {
            return outcome.map(Some);
        }
        call_application(&native, root, operation, &args).map(Some)
    })();
    match result {
        Ok(None) => None,
        Ok(Some(value)) => Some(Ok(value)),
        Err(error) => Some(Err(error)),
    }
}

pub fn execute_bridge(root: &Path, operation: &str) -> Result<Value, CliError> {
    // A compact, registration-only probe for the build publisher. It must not
    // open a project, dispatch to a previous build or execute gameplay startup.
    if operation == "build_identity" {
        let mut identity = application_identity::inspect()?;
        identity["native_capture"] = json!(cfg!(feature = "native-capture"));
        return Ok(identity);
    }
    let maximum = if operation == "discover" {
        crate::discovery::MAX_REQUEST_BYTES as u64
    } else {
        32 * 1024 * 1024
    };
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(maximum + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| CliError::new("bridge_input", e.to_string(), json!({})))?;
    if bytes.len() as u64 > maximum {
        return Err(CliError::new(
            "size_limit",
            "Bridge request too large",
            json!({}),
        ));
    }
    execute_bridge_bytes(root, operation, &bytes)
}

pub(super) fn execute_bridge_bytes(
    root: &Path,
    operation: &str,
    bytes: &[u8],
) -> Result<Value, CliError> {
    if operation == "build_identity" {
        let mut identity = application_identity::inspect()?;
        identity["native_capture"] = json!(cfg!(feature = "native-capture"));
        return Ok(identity);
    }
    let maximum = if operation == "discover" {
        crate::discovery::MAX_REQUEST_BYTES
    } else {
        32 * 1024 * 1024
    };
    if bytes.len() > maximum {
        return Err(CliError::new(
            "size_limit",
            "Bridge request too large",
            json!({}),
        ));
    }
    // Direct-decode operations avoid allocating an intermediate `Value` DOM.
    let validate_json_syntax = |bytes: &[u8]| -> Result<(), CliError> {
        serde_json::from_slice::<serde::de::IgnoredAny>(bytes)
            .map(|_| ())
            .map_err(|e| CliError::new("invalid_request", e.to_string(), json!({})))
    };
    let decode_typed = |error: serde_json::Error| -> CliError {
        if error.is_syntax() || error.is_eof() {
            CliError::new("invalid_request", error.to_string(), json!({}))
        } else {
            crate::serialization_error(error)
        }
    };
    match operation {
        "change" => {
            let request = crate::changes::ChangeRequest::from_json(bytes)?;
            return Project::open(root)?.change(request);
        }
        "discover" => {
            let request = crate::discovery::DiscoveryRequest::from_json(bytes)?;
            return Project::open(root)?.discover(request);
        }
        "project_query" => {
            let request = crate::query::QueryRequest::from_json(bytes)?;
            return Project::open(root)?.query(request);
        }
        "project_transaction"
        | "tiles"
        | "audio"
        | "sequence"
        | "behavior"
        | "sprites"
        | "trails"
        | "effects"
        | "material"
        | "collider"
        | "navigation"
        | "navigation2d"
        | "character"
        | "world"
        | "doctor"
        | "ui_layout"
        | "ui_layout_batch"
        | "scenario"
        | "asset_pipeline"
        | "progress"
        | "platform"
        | "profile" => {
            let project = match Project::open(root) {
                Ok(project) => project,
                Err(error) => {
                    validate_json_syntax(bytes)?;
                    return Err(error);
                }
            };
            return match operation {
                "project_transaction" => {
                    project.transaction(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "tiles" => project.tiles(serde_json::from_slice(bytes).map_err(decode_typed)?),
                "audio" => project.audio(serde_json::from_slice(bytes).map_err(decode_typed)?),
                "sequence" => {
                    project.sequence(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "behavior" => {
                    project.behavior(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "sprites" => project.sprites(serde_json::from_slice(bytes).map_err(decode_typed)?),
                "trails" => project.trails(serde_json::from_slice(bytes).map_err(decode_typed)?),
                "effects" => project.effects(serde_json::from_slice(bytes).map_err(decode_typed)?),
                "material" => {
                    project.material(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "collider" => {
                    project.collider(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "navigation" => {
                    project.navigation(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "navigation2d" => {
                    project.navigation2d(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "character" => {
                    project.character(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "world" => project.world(serde_json::from_slice(bytes).map_err(decode_typed)?),
                "doctor" => project.doctor(serde_json::from_slice(bytes).map_err(decode_typed)?),
                "ui_layout" => {
                    project.ui_layout(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "ui_layout_batch" => {
                    project.ui_layout_batch(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "scenario" => {
                    project.scenario(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "asset_pipeline" => {
                    project.asset_pipeline(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "progress" => {
                    project.progress(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "platform" => {
                    project.platform(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "profile" => {
                    project.profile_input(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                _ => unreachable!(),
            };
        }
        _ => {}
    }
    let mut args: Value = serde_json::from_slice(bytes)
        .map_err(|e| CliError::new("invalid_request", e.to_string(), json!({})))?;
    let project = Project::open(root)?;
    fn text<'a>(args: &'a Value, name: &str) -> Result<&'a str, CliError> {
        args[name]
            .as_str()
            .ok_or_else(|| CliError::new("invalid_request", format!("Missing {name}"), json!({})))
    }
    match operation {
        "prefab" => {
            let op = text(&args, "operation")?.to_owned();
            project.prefab_operation(&op, args["arguments"].take())
        }
        "schema" => execute(Cli {
            command: Command::Schema,
        }),
        "project" => project.describe(),
        "inspect" => {
            let include_runtime = match args.get("include_runtime") {
                Some(value) => value.as_bool().ok_or_else(|| {
                    CliError::new(
                        "invalid_request",
                        "include_runtime must be a boolean",
                        json!({}),
                    )
                })?,
                None => true,
            };
            project.inspect_with_runtime(text(&args, "path")?, include_runtime)
        }
        "inspect_source" => project.inspect_source(text(&args, "path")?),
        "transaction" => {
            let _guard = project.authored_guard()?;
            crate::store::SceneStore::open(&project.scene_path(text(&args, "path")?)?)?
                .transaction(text(&args, "request_id")?)
        }
        "apply" => {
            let path = text(&args, "path")?.to_owned();
            let request = serde_json::from_value(args["request"].take())
                .map_err(crate::serialization_error)?;
            project.apply(&path, request)
        }
        "undo" => project.undo(
            text(&args, "path")?,
            text(&args, "transaction_id")?,
            text(&args, "request_id")?.into(),
        ),
        "create" => project.create_scene(text(&args, "path")?, text(&args, "template")?),
        "simulate" => {
            let path = text(&args, "path")?.to_owned();
            let ticks = args["ticks"].as_u64().unwrap_or(0) as u32;
            let seed = args["seed"].as_u64().unwrap_or(1);
            let paths: Vec<String> = args
                .get_mut("paths")
                .map(Value::take)
                .map(serde_json::from_value)
                .transpose()
                .map_err(crate::serialization_error)?
                .unwrap_or_default();
            let no_checkpoint = args
                .get("no_checkpoint")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let inputs = serde_json::from_value(args["inputs"].take())
                .map_err(crate::serialization_error)?;
            project.simulate_with_options(&path, ticks, seed, inputs, &paths, no_checkpoint)
        }
        "test_scenarios" => test_suite::execute(&project, &args),
        "dev_web_play_package" => web_play::stage_pinned(
            &project,
            text(&args, "path")?,
            crate::project::package::Destination::DevPlay,
            text(&args, "build_id")?,
        ),
        "dev_web_play" => web_play::stage_pinned(
            &project,
            text(&args, "path")?,
            crate::project::package::Destination::Directory(Path::new(text(&args, "output")?)),
            text(&args, "build_id")?,
        ),
        "native_play_content" => native_play::execute_content(&project, &args),
        "export" => {
            let path = text(&args, "path")?.to_owned();
            let web = PathBuf::from(text(&args, "web")?);
            let output = PathBuf::from(text(&args, "output")?);
            let options = serde_json::from_value(
                args.get_mut("options")
                    .map(Value::take)
                    .unwrap_or_else(|| Value::Object(serde_json::Map::new())),
            )
            .map_err(crate::serialization_error)?;
            project.export_with_options(&path, &web, &output, options)
        }
        _ => Err(CliError::new(
            "unknown_operation",
            "Unknown application operation",
            json!({"operation":operation}),
        )),
    }
}

pub fn test_project(root: &Path) -> Result<Value, CliError> {
    test_project_with_options(root, TestOptions::default())
}

pub fn test_project_with_options(root: &Path, options: TestOptions) -> Result<Value, CliError> {
    test_project_scope(root, RustTestScope::WithScenarios, options)
}

/// Independent Rust-test evidence for coordinators that already own scenario results.
pub fn test_rust_project(root: &Path) -> Result<Value, CliError> {
    test_project_scope(root, RustTestScope::AllRust, TestOptions::default())
}

enum RustTestScope<'a> {
    WithScenarios,
    AllRust,
    IntegrationTarget(&'a str),
}

fn invalid_rust_target() -> CliError {
    CliError::new(
        "invalid_test_options",
        "rust_target must be a single Cargo integration test target name",
        json!({"field":"rust_target"}),
    )
}

/// Select one literal target. Cargo supports glob patterns for --test, which
/// could otherwise execute multiple targets under a single-target receipt.
pub fn test_rust_target(root: &Path, target: &str) -> Result<Value, CliError> {
    if target.is_empty()
        || target.starts_with('-')
        || !target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(invalid_rust_target());
    }
    test_project_scope(
        root,
        RustTestScope::IntegrationTarget(target),
        TestOptions::default(),
    )
}

pub(crate) fn test_project_request(root: &Path, args: &Value) -> Result<Value, CliError> {
    let options = TestOptions::from_args(args)?;
    match args.get("rust_target") {
        None => test_project_with_options(root, options),
        Some(target) => test_rust_target(root, target.as_str().ok_or_else(invalid_rust_target)?),
    }
}

fn test_project_scope(
    root: &Path,
    scope: RustTestScope<'_>,
    options: TestOptions,
) -> Result<Value, CliError> {
    let (root, manifest) = manifest(root)?;
    let native_host = physics_selection::supports_physics2d(&manifest.engine_path, "engine_cli")?;
    if let RustTestScope::IntegrationTarget(target) = scope {
        test_suite::check_rust_target(&root, target, native_host)?;
    }
    let build = ensure_current_native_build(&root)?;
    // Observe the complete declaration before Rust tests: neither source edits
    // nor a new selection may silently replace the suite midway through a run.
    let project = Project::open(&root)?;
    let suite = {
        let _guard = project.observation_guard()?;
        crate::regression_suite::observe(&root)?
    };
    let mut diagnostics = Vec::new();
    let rust_started = Instant::now();
    let mut arguments = vec!["test", "--locked", "-p", "game"];
    if native_host {
        // Select the wrapper too so the game tests see its runtime feature
        // union, including an enabled physics2d feature from the host.
        arguments.extend(["-p", "engine_project_native"]);
    }
    if let RustTestScope::IntegrationTarget(target) = scope {
        arguments.extend(["--test", target]);
    }
    let published = published_inputs(&root, &build);
    let bindings = cargo::FactoryEnvironment {
        simulation: build["identities"]["simulation"].as_str().unwrap(),
        authoring: build["identities"]["authoring"].as_str().unwrap(),
        sources: published.as_ref(),
    };
    let rust_tests = run_cargo(
        &root,
        &arguments,
        bindings,
        &mut diagnostics,
        selected_profile(&build),
        CargoPhase::RustTests,
    )
    .map_err(|mut error| {
        if let RustTestScope::IntegrationTarget(target) = scope {
            error.details["rust_target"] = json!(target);
        }
        error
    })?;
    let rust_seconds = rust_started.elapsed().as_secs_f64();
    if !matches!(scope, RustTestScope::WithScenarios) {
        // Rust test callbacks may edit sources or change the selected build.
        // This scope never substitutes a new suite for the original observation.
        let _guard = project.observation_guard()?;
        let current = observe_current_native_build(&root)?;
        let current_suite = crate::regression_suite::observe(&root)?;
        if current["build_id"] != build["build_id"] || current_suite.suite_id != suite.suite_id {
            return Err(CliError::new(
                "test_inputs_changed",
                "Build or declared suite changed during Rust tests",
                json!({}),
            ));
        }
        let mut report = json!({"passed":true,"scope":"rust_tests","scenario_tests":"not_run",
            "build_id":build["build_id"],"suite_id":suite.suite_id,"rust_tests":"passed",
            "rust_test_output":rust_tests.report.summary(),"diagnostics":diagnostics,
            "test_timings_seconds":{"rust":rust_seconds,"scenarios":0}});
        if let RustTestScope::IntegrationTarget(target) = scope {
            report["scope"] = json!("rust_target");
            report["rust_target"] = json!(target);
            report["rust_tests"] = json!("partial");
        }
        return Ok(report);
    }
    let scenario_started = Instant::now();
    let _scenarios_progress = PhaseProgress::start("scenarios");
    let mut args = json!({"build_id":build["build_id"], "suite_id":suite.suite_id});
    if options.compact {
        args["compact"] = json!(true);
    }
    // Read-only dispatch verifies the immutable selected executable and never
    // compiles. The worker prepares all authored sources before any callback.
    let result = match dispatch_read_only(&root, "test_scenarios", args.clone()) {
        Some(result) => result,
        None => test_suite::execute(&project, &args),
    };
    let mut result = match result {
        Ok(result) => result,
        Err(cause) => test_suite::failure(&args, cause),
    };
    if options.compact {
        test_suite::compact_worker_report(&mut result)?;
    }
    result["rust_tests"] = json!("passed");
    result["rust_test_output"] = json!(rust_tests.report.summary());
    result["test_timings_seconds"] =
        json!({"rust":rust_seconds,"scenarios":scenario_started.elapsed().as_secs_f64()});
    result["diagnostics"] = json!(diagnostics);
    Ok(result)
}

pub fn reload_status(root: &Path) -> Result<Value, CliError> {
    with_content_revision(root, status(root)?)
}

/// Reuse parsed dependencies locally. Every observation rechecks source bytes,
/// lookup paths, build settings and the current environment for each profile.
#[derive(Default)]
struct BuildObservations {
    resolved: Option<(identity::SourceReadSet, identity::SourceObservation)>,
}

impl BuildObservations {
    fn status(&mut self, root: &Path, manifest: &Manifest) -> Result<Value, CliError> {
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

/// A service owns one resolved dependency graph. Publication records and authored
/// revisions are always read fresh, including immediately after external writes.
#[derive(Default)]
pub(crate) struct ReloadStatus {
    sources: std::sync::Mutex<BuildObservations>,
}

impl ReloadStatus {
    pub(crate) fn poll(&self, path: &Path) -> Result<Value, CliError> {
        let (root, manifest) = manifest(path)?;
        let status = self
            .sources
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .status(&root, &manifest)?;
        with_content_revision(&root, status)
    }
}

fn with_content_revision(root: &Path, mut result: Value) -> Result<Value, CliError> {
    let project = Project::open(root)?;
    // The supervisor may not contain the project's registry. Polling observes
    // a coherent group or reports pending recovery; it never republishes data.
    let _guard = project.observation_guard()?;
    let mut files = BTreeMap::new();
    source_files(root, root, &mut files, "content", true)?;
    result["content_revision"] = json!(digest(&serde_json::to_vec(&files).unwrap()));
    Ok(result)
}

pub fn serve_network_project(
    root: &Path,
    scene: &str,
    port: u16,
    tickets: &Path,
    view: Option<&Path>,
    proxy: Option<&Path>,
    public_web: &Path,
) -> Result<Value, CliError> {
    serve_network_project_with_native(root, scene, port, tickets, view, proxy, public_web, None)
}

#[allow(clippy::too_many_arguments)]
pub fn serve_network_project_with_native(
    root: &Path,
    scene: &str,
    port: u16,
    tickets: &Path,
    view: Option<&Path>,
    proxy: Option<&Path>,
    public_web: &Path,
    native_bind: Option<&str>,
) -> Result<Value, CliError> {
    let tickets = fs::canonicalize(tickets).map_err(|error| CliError::io(tickets, error))?;
    let view = view
        .map(|p| fs::canonicalize(p).map_err(|e| CliError::io(p, e)))
        .transpose()?;
    let proxy = proxy
        .map(|p| fs::canonicalize(p).map_err(|e| CliError::io(p, e)))
        .transpose()?;
    let build = ensure_current_build(root)?;
    // Private views must not silently serve the game-linked Wasm publication:
    // it can contain private game resource defaults and source constants.
    let web = if view.is_some() {
        let public = fs::canonicalize(public_web).map_err(|e| CliError::io(public_web, e))?;
        let selected = fs::canonicalize(build["web"].as_str().unwrap())
            .map_err(|e| CliError::io(public_web, e))?;
        if public == selected {
            return Err(CliError::new(
                "network_private_web",
                "Private views require a separate reviewed public client bundle, not the game-linked Wasm publication",
                json!({}),
            ));
        }
        public
    } else {
        PathBuf::from(build["web"].as_str().unwrap())
    };
    let mut child = ServiceChild::spawn_network(
        ServiceRequest {
            native: Path::new(build["native"].as_str().unwrap()),
            project: root,
            web: &web,
            port,
        },
        scene,
        &tickets,
        view.as_deref(),
        proxy.as_deref(),
        native_bind,
    )?;
    let exit = child.wait()?;
    if exit.success() {
        Ok(Value::Null)
    } else {
        Err(exit.error(ServiceMode::Serve))
    }
}

pub fn serve_project(root: &Path, port: u16) -> Result<Value, CliError> {
    let build = ensure_current_build(root)?;
    let mut child = ServiceChild::spawn(
        ServiceRequest {
            native: Path::new(build["native"].as_str().unwrap()),
            project: root,
            web: Path::new(build["web"].as_str().unwrap()),
            port,
        },
        ServiceMode::Serve,
    )?;
    let exit = child.wait()?;
    if exit.success() {
        Ok(Value::Null)
    } else {
        Err(exit.error(ServiceMode::Serve))
    }
}

pub fn dev(root: &Path, port: u16) -> Result<Value, CliError> {
    let (root, _) = manifest(root)?;
    let initial = build_with_profile(&root, BuildProfile::Dev)?;
    let mut active = initial["build_id"].as_str().unwrap().to_owned();
    let start = |value: &Value| {
        ServiceChild::spawn(
            ServiceRequest {
                native: Path::new(value["native"].as_str().unwrap()),
                project: &root,
                web: Path::new(value["web"].as_str().unwrap()),
                port,
            },
            ServiceMode::Dev,
        )
    };
    let mut child = start(&initial)?;
    let mut attempted = initial["source_hash"].as_str().unwrap().to_owned();
    let mut observation: Option<identity::NativeObservation> = None;
    loop {
        std::thread::sleep(Duration::from_millis(750));
        // Check the owned service before fallible manifest reads. An invalid
        // edit must not hide an already-exited child behind an endless retry.
        if let Some(exit) = child.try_wait()? {
            return Err(exit.error(ServiceMode::Dev));
        }
        let current = match manifest(&root).and_then(|(_, manifest)| {
            // An idle watcher still reads the input bytes. Only resolve their
            // dependency paths again when an input or the selected SDK changes.
            if let Some(sources) = &observation
                && sources.same_sdk(&manifest)
                && sources.verify().is_ok()
            {
                return Ok(sources.inputs.source_hash.clone());
            }
            let sources = identity::NativeObservation::resolve(&root, &manifest)?;
            let current = sources.inputs.source_hash.clone();
            observation = Some(sources);
            Ok(current)
        }) {
            Ok(current) => current,
            Err(error) => {
                eprintln!(
                    "{}",
                    json!({"event":"manifest_invalid","error":error,"preview":"last_successful_build"})
                );
                continue;
            }
        };
        if current != attempted {
            attempted = current;
            match build_with_profile(&root, BuildProfile::Dev) {
                Ok(next) => {
                    if next["build_id"] != active {
                        // Reap the previous direct child before binding its port.
                        child.terminate()?;
                        child = start(&next)?;
                        active = next["build_id"].as_str().unwrap().into();
                    }
                    attempted = next["source_hash"].as_str().unwrap().into();
                }
                Err(error) => eprintln!(
                    "{}",
                    json!({"event":"build_failed","error":error,"preview":"last_successful_build"})
                ),
            }
        }
    }
}

fn find_sdk_root_in_ancestors(start: &Path) -> Option<PathBuf> {
    start.ancestors().find_map(|ancestor| {
        if ancestor.join("crates/engine_core/Cargo.toml").is_file() {
            fs::canonicalize(ancestor).ok()
        } else {
            None
        }
    })
}

fn resolve_sdk_root_from(
    compiled_manifest_dir: &Path,
    exe_path: Option<&Path>,
    cwd: Option<&Path>,
) -> Result<PathBuf, CliError> {
    let compiled_sdk = compiled_manifest_dir.join("../..");
    if let Ok(sdk) = fs::canonicalize(&compiled_sdk)
        && sdk.join("crates/engine_core/Cargo.toml").is_file()
    {
        return Ok(sdk);
    }
    if let Some(exe) = exe_path
        && let Some(sdk) = find_sdk_root_in_ancestors(exe)
    {
        return Ok(sdk);
    }
    if let Some(dir) = cwd
        && let Some(sdk) = find_sdk_root_in_ancestors(dir)
    {
        return Ok(sdk);
    }
    fs::canonicalize(&compiled_sdk).map_err(|e| CliError::io(&compiled_sdk, e))
}

pub fn scaffold(path: &Path) -> Result<Value, CliError> {
    if path.exists() {
        return Err(CliError::new(
            "path_exists",
            "Choose a new project directory",
            json!({"path":path}),
        ));
    }
    let exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    let sdk = display_path(&resolve_sdk_root_from(
        Path::new(env!("CARGO_MANIFEST_DIR")),
        exe.as_deref(),
        cwd.as_deref(),
    )?);
    fs::create_dir_all(path).map_err(|e| CliError::io(path, e))?;
    let root = fs::canonicalize(path).map_err(|e| CliError::io(path, e))?;
    let display_root = display_path(&root);
    let manifest = Manifest {
        format_version: 1,
        name: display_root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into(),
        entry_scene: "scenes/main.scene.json".into(),
        game_crate: "game".into(),
        engine_path: sdk.clone(),
        tests: vec!["tests/advance.scenario.json".into()],
        build: Default::default(),
    };
    let sdk_crate = |name: &str| {
        toml::to_string(&BTreeMap::from([(
            "path",
            sdk.join("crates").join(name).to_string_lossy().into_owned(),
        )]))
        .unwrap()
        .trim()
        .strip_prefix("path = ")
        .unwrap()
        .to_owned()
    };
    let workspace = include_str!("../templates/workspace.toml");
    let package = |name: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n")
    };
    let game = format!(
        "{}[dependencies]\nengine_core = {{ path = {} }}\nserde = {{ version = \"1\", features = [\"derive\"] }}\nserde_json = {{ version = \"1\", features = [\"float_roundtrip\"] }}\nbevy_ecs = {{ version = \"=0.19.1\", default-features = false, features = [\"std\"] }}\n",
        package("game"),
        sdk_crate("engine_core")
    );
    let game = format!(
        "{game}engine_features = {{ path = {} }}\nengine_physics = {{ path = {} }}\nengine_physics2d = {{ path = {} }}\n",
        sdk_crate("engine_features"),
        sdk_crate("engine_physics"),
        sdk_crate("engine_physics2d")
    );
    let game = format!(
        "{game}engine_model = {{ path = {} }}\nglam = {{ version = \"=0.30.10\", features = [\"scalar-math\", \"libm\"] }}\nlibm = \"=0.2.16\"\n",
        sdk_crate("engine_model")
    );
    let native = format!(
        r#"{}[[bin]]
name = "engine_project"
path = "src/main.rs"

[features]
engine-feedback-worker = []

[[example]]
name = "engine_project"
path = "src/feedback.rs"
required-features = ["engine-feedback-worker"]

[[example]]
name = "engine_authoring"
path = "src/authoring.rs"
required-features = ["engine-feedback-worker"]

[dependencies]
game = {{ path = "../game" }}
engine_runtime = {{ path = {}, default-features = false }}
engine_cli = {{ path = {}, default-features = false }}
"#,
        package("engine_project_native"),
        sdk_crate("engine_runtime"),
        sdk_crate("engine_cli")
    );
    let web = format!(
        "{}[lib]\ncrate-type = [\"cdylib\"]\n[dependencies]\ngame = {{ path = \"../game\" }}\nengine_runtime = {{ path = {}, default-features = false }}\nengine_web = {{ path = {}, default-features = false, features = [\"webgpu\", \"webgl\"] }}\nwasm-bindgen = \"={BINDGEN_VERSION}\"\n",
        package("engine_project_web"),
        sdk_crate("engine_runtime"),
        sdk_crate("engine_web")
    );
    let mut files = BTreeMap::from([
        ("README.md", "# Game project\n\nRun `engine feedback --project . --request tests/advance.scenario.json` for the first gameplay assertion. Build the native/Wasm pair with `engine build --project . --profile dev` when you need Studio or cross-runtime verification.\n\nImport source art with `engine asset-import --project . --path sources/asset.png`; use `result.asset_id` in components. `engine sprites --project . --request REQUEST.json` supports guarded pixel-based setup.\n\nAfter edits finish, run `engine verify --project . --output .engine/evidence/acceptance-01` (use a fresh output directory each time). This builds, tests, checks authored/live UI, compares native/Wasm simulation and save continuation, exports, and checks WebGL/WebGPU. Requires Python 3.9+, Node 22+, the SDK npm dependencies and Chromium.\n\nFor development, add `--mode iteration` to run dev build/tests/authored UI/native-Wasm parity/save checks without release export or a browser. Reports mark skipped coverage and `full_acceptance:false`. Full mode remains the default and requires both backends for full acceptance.\n\nOptional `verification.json` selects a project browser hook and UI viewports/explicit allowances. See the SDK's `docs/game-verification.md`, `docs/sprites.md`, and `docs/agent-quickstart.md`. The default browser check proves startup; write a project hook to exercise gameplay.\n".into()),
        ("engine.toml", toml::to_string_pretty(&manifest).unwrap()),
        ("Cargo.toml", workspace.into()),
        // Resolved from the SDK pins for these three workspace members. Native
        // feedback uses --locked even on the first request.
        ("Cargo.lock", include_str!("../templates/game.Cargo.lock").into()),
        ("game/Cargo.toml", game),
        ("app_native/Cargo.toml", native),
        ("app_web/Cargo.toml", web),
        (
            "game/src/lib.rs",
            include_str!("../templates/game.rs").into(),
        ),
        (
            "app_native/src/main.rs",
            include_str!("../templates/native.rs").into(),
        ),
        (
            "app_native/src/feedback.rs",
            include_str!("../templates/feedback.rs").into(),
        ),
        (
            "app_native/src/authoring.rs",
            include_str!("../templates/authoring.rs").into(),
        ),
        (
            "app_web/src/lib.rs",
            include_str!("../templates/web.rs").into(),
        ),
        (
            "rust-toolchain.toml",
            include_str!("../../../rust-toolchain.toml").into(),
        ),
        (".gitignore", "/target/\n/.engine/\n/exports/\n".into()),
    ]);
    let entity = Uuid::new_v4().to_string();
    let scene = json!({
        "schema_version": 1,
        "id": Uuid::new_v4().to_string(),
        "label": "Independent game",
        "entities": {
            entity.clone(): {
                "label": "Custom counter",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [
                            0,
                            0,
                            0
                        ],
                        "rotation": [
                            0,
                            0,
                            0,
                            1
                        ],
                        "scale": [
                            1,
                            1,
                            1
                        ]
                    },
                    "engine.shape@1": {
                        "kind": "box",
                        "color": [
                            0.2,
                            0.7,
                            0.8
                        ]
                    },
                    "my_game.counter@1": {
                        "value": 0.0,
                        "speed": 1.0
                    },
                    "engine.input_map@1": {
                        "bindings": [
                            {
                                "kind": "keyboard",
                                "code": "ArrowRight",
                                "action": "advance",
                                "value": 1.0
                            },
                            {"kind":"keyboard", "code":"KeyP", "action":"pause", "value":1.0},
                            {"kind":"keyboard", "code":"Escape", "action":"pause", "value":1.0}
                        ]
                    }
                }
            }
        }
    });
    files.insert(
        "scenes/main.scene.json",
        serde_json::to_string_pretty(&scene).unwrap(),
    );
    let scenario = json!({
        "path": "scenes/main.scene.json",
        "ticks": 60,
        "seed": 17,
        "actions": vec![
            json!({
                "actions": {
                    "advance": 1.0
                }
            });60
        ],
        "assertions": [
            {
                "path": format!("/scene/entities/{entity}/components/my_game.counter@1/value"),
                "op": "gt",
                "value": 0.99
            },
            {
                "path": "/tick",
                "op": "eq",
                "value": 60
            }
        ]
    });
    files.insert(
        "tests/advance.scenario.json",
        serde_json::to_string_pretty(&scenario).unwrap(),
    );
    for (relative, text) in files {
        let target = root.join(relative);
        fs::create_dir_all(target.parent().unwrap()).map_err(|e| CliError::io(&target, e))?;
        atomic_write_new(&target, text.as_bytes())?;
    }
    Ok(
        json!({"project":display_root,"manifest":manifest,"next":"engine feedback --project <path> --request <path>/tests/advance.scenario.json","verify":"engine verify --project <path> --output <path>/.engine/evidence/acceptance-01","trusted_code":"Building executes this project's Rust code and Cargo build scripts on this computer"}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_target_rejects_nonliteral_or_invalid_input_before_building() {
        let root = tempfile::tempdir().unwrap();
        for selector in [
            json!(false),
            Value::Null,
            json!(""),
            json!("--all"),
            json!("audio*"),
            json!("game/tests/audio.rs"),
        ] {
            let error =
                test_project_request(root.path(), &json!({"rust_target":selector})).unwrap_err();
            assert_eq!(error.code, "invalid_test_options");
            assert_eq!(error.details["field"], "rust_target");
        }
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn resolve_sdk_root_falls_back_when_compiled_manifest_dir_is_missing() {
        let missing = Path::new("/nonexistent/moved/checkout/crates/engine_cli");
        let exe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/engine");
        let resolved = resolve_sdk_root_from(missing, Some(&exe), None).unwrap();
        assert!(resolved.join("crates/engine_core/Cargo.toml").is_file());
    }

    #[test]
    fn scaffold_opts_out_of_bundled_game_in_both_hosts() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("game");
        scaffold(&project).unwrap();
        for (host, dependency) in [("app_native", "engine_cli"), ("app_web", "engine_web")] {
            let source = fs::read_to_string(project.join(host).join("Cargo.toml")).unwrap();
            let manifest: toml::Value = toml::from_str(&source).unwrap();
            assert_eq!(
                manifest["dependencies"][dependency]["default-features"].as_bool(),
                Some(false)
            );
            if host == "app_web" {
                assert_eq!(
                    manifest["dependencies"][dependency]["features"]
                        .as_array()
                        .unwrap(),
                    &vec![
                        toml::Value::String("webgpu".into()),
                        toml::Value::String("webgl".into())
                    ]
                );
            }
        }
    }

    #[test]
    fn scaffold_resolves_the_native_workspace_with_its_original_lockfile() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("game");
        scaffold(&project).unwrap();
        let lock = project.join("Cargo.lock");
        let original = fs::read(&lock).unwrap();
        let resolved = Process::new("cargo")
            .arg(prerequisites::rust_selector())
            .args(["metadata", "--locked", "--offline", "--format-version", "1"])
            .current_dir(&project)
            .output()
            .unwrap();
        assert!(
            resolved.status.success(),
            "{}",
            String::from_utf8_lossy(&resolved.stderr)
        );
        let graph: Value = serde_json::from_slice(&resolved.stdout).unwrap();
        assert_eq!(
            native_build::compact_example(&graph, native_build::NativeUse::Feedback),
            Some("engine_project")
        );
        assert_eq!(
            native_build::compact_example(&graph, native_build::NativeUse::Authoring),
            Some("engine_authoring")
        );
        assert_eq!(
            fs::read_to_string(project.join("app_native/src/feedback.rs")).unwrap(),
            include_str!("../templates/feedback.rs")
        );
        assert_eq!(
            fs::read_to_string(project.join("app_native/src/authoring.rs")).unwrap(),
            include_str!("../templates/authoring.rs")
        );
        assert_eq!(fs::read(lock).unwrap(), original);
    }

    #[test]
    fn starter_registry_pins_match_the_sdk_lockfile() {
        fn pins(
            lock: &toml::Value,
        ) -> std::collections::BTreeSet<(&str, &str, &str, Option<&str>)> {
            lock["package"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|package| {
                    Some((
                        package["name"].as_str()?,
                        package["version"].as_str()?,
                        package.get("source")?.as_str()?,
                        package.get("checksum").and_then(toml::Value::as_str),
                    ))
                })
                .collect()
        }
        let starter: toml::Value =
            toml::from_str(include_str!("../templates/game.Cargo.lock")).unwrap();
        let sdk: toml::Value = toml::from_str(include_str!("../../../Cargo.lock")).unwrap();
        let sdk_pins = pins(&sdk);
        for pin in pins(&starter) {
            assert!(
                sdk_pins.contains(&pin),
                "Regenerate the starter lockfile from SDK pins: {pin:?}"
            );
        }
    }

    /// Profile independent admission costs without compiling a game. A retained
    /// publication may be stale: integrity is checked, but these timings do not
    /// establish current-source admission or gameplay correctness. Use absolute
    /// paths because Cargo runs this test from the crate directory.
    #[test]
    #[ignore = "requires ENGINE_SETUP_BENCH_PROJECT with a retained publication"]
    fn scenario_setup_benchmark() {
        let path = PathBuf::from(std::env::var_os("ENGINE_SETUP_BENCH_PROJECT").unwrap());
        let (root, manifest) = manifest(&path).unwrap();
        let saved = saved_status(&root);
        for _ in 0..4 {
            let start = Instant::now();
            let sources = identity::observe_sources(&root, &manifest).unwrap();
            let source_seconds = start.elapsed().as_secs_f64();
            let start = Instant::now();
            let inputs = sources.for_profile(selected_profile(&saved));
            let identity_seconds = start.elapsed().as_secs_f64();
            let start = Instant::now();
            refresh_status_from_inputs(&root, saved.clone(), &inputs).unwrap();
            let status_seconds = start.elapsed().as_secs_f64();
            let start = Instant::now();
            verified_build(&root, &saved).unwrap();
            let integrity_seconds = start.elapsed().as_secs_f64();
            println!(
                "{}",
                json!({"sources":source_seconds,"identities":identity_seconds,
                "status":status_seconds,"integrity":integrity_seconds})
            );
        }
    }

    #[test]
    fn missing_manifest_input_identifies_the_field_without_weakening_confinement() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let error = manifest_input(&root, "tests[0]", "tests/title.scenario.json").unwrap_err();
        assert_eq!(error.code, "manifest_input_missing");
        assert_eq!(error.details["field"], "tests[0]");
        assert_eq!(error.details["path"], "tests/title.scenario.json");
        assert_eq!(error.details["cause"]["code"], "io_error");
        assert_eq!(
            manifest_input(&root, "tests[0]", "../outside.json")
                .unwrap_err()
                .code,
            "path_outside_project"
        );
        assert_eq!(
            manifest_input(&root, "tests[0]", ".hidden/test.json")
                .unwrap_err()
                .code,
            "reserved_path"
        );
        fs::write(root.join("present.json"), "{}").unwrap();
        assert_eq!(
            manifest_input(&root, "entry_scene", "present.json").unwrap(),
            root.join("present.json")
        );
    }

    #[test]
    fn publication_guard_defers_concurrent_build_selection_until_after_release() {
        use std::{sync::mpsc, thread};
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_path_buf();
        let guard = guard_build_selection(&root).unwrap();
        save_status(&root, &json!({"build_id":"original"})).unwrap();

        // This is the same OS lock acquired by build_profile. A separate file
        // description cannot select a build while publication retains its guard.
        let competing = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.join(".engine/build.lock"))
            .unwrap();
        assert!(fs2::FileExt::try_lock_exclusive(&competing).is_err());
        drop(competing);

        let (attempted_tx, attempted_rx) = mpsc::channel();
        let (selected_tx, selected_rx) = mpsc::channel();
        let next_root = root.clone();
        let builder = thread::spawn(move || {
            attempted_tx.send(()).unwrap();
            let _guard = guard_build_selection(&next_root).unwrap();
            save_status(&next_root, &json!({"build_id":"next"})).unwrap();
            selected_tx.send(()).unwrap();
        });
        attempted_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(selected_rx.recv_timeout(Duration::from_millis(50)).is_err());
        assert_eq!(saved_status(&root)["build_id"], "original");
        drop(guard);
        selected_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        builder.join().unwrap();
        assert_eq!(saved_status(&root)["build_id"], "next");
    }

    #[test]
    fn vendored_http_source_participates_in_application_identity() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("project");
        let sdk = temporary.path().join("sdk");
        let source = sdk.join("crates/vendor/tiny_http-0.12.0/src/util/task_pool.rs");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::create_dir_all(sdk.join("web")).unwrap();
        fs::write(&source, "upstream allocation").unwrap();
        let manifest = Manifest {
            format_version: 1,
            name: "vendor-fingerprint".into(),
            entry_scene: "scene.json".into(),
            game_crate: "game".into(),
            engine_path: sdk,
            tests: Vec::new(),
            build: Default::default(),
        };
        let before = fingerprint(&root, &manifest, BuildProfile::Dev).unwrap();
        fs::write(&source, "reserved worker allocation").unwrap();
        assert_ne!(
            before,
            fingerprint(&root, &manifest, BuildProfile::Dev).unwrap()
        );
    }

    #[test]
    fn embedded_shader_and_sample_scene_edits_invalidate_application_identity() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("project");
        let sdk = temporary.path().join("sdk");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(sdk.join("crates/engine_render/src")).unwrap();
        fs::create_dir_all(sdk.join("web")).unwrap();
        fs::create_dir_all(sdk.join("examples")).unwrap();
        let shader = sdk.join("crates/engine_render/src/arena.wgsl");
        let sample = sdk.join("examples/arena.scene.json");
        fs::write(&shader, "fn shade() -> f32 { return 1.0; }").unwrap();
        fs::write(&sample, r#"{"name":"Starter"}"#).unwrap();
        fs::write(root.join("scene.json"), r#"{"name":"Authored"}"#).unwrap();
        let manifest = Manifest {
            format_version: 1,
            name: "test".into(),
            entry_scene: "scene.json".into(),
            game_crate: "game".into(),
            engine_path: sdk,
            tests: Vec::new(),
            build: Default::default(),
        };
        let previous = fingerprint(&root, &manifest, BuildProfile::Dev).unwrap();
        fs::write(root.join("scene.json"), r#"{"name":"Edited"}"#).unwrap();
        assert_eq!(
            previous,
            fingerprint(&root, &manifest, BuildProfile::Dev).unwrap(),
            "ordinary authored scene edits must not require a code rebuild"
        );
        fs::write(&shader, "fn shade() -> f32 { return 0.5; }").unwrap();
        let shader_edited = fingerprint(&root, &manifest, BuildProfile::Dev).unwrap();
        assert_ne!(
            previous, shader_edited,
            "included shader code must invalidate retained native/Wasm builds"
        );
        fs::write(&sample, r#"{"name":"Updated starter"}"#).unwrap();
        assert_ne!(
            shader_edited,
            fingerprint(&root, &manifest, BuildProfile::Dev).unwrap(),
            "the SDK sample is embedded by include_str! and changes compiled behavior"
        );
    }

    #[test]
    fn profile_identity_tracks_optimization_and_keeps_private_target() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("project");
        let sdk = temporary.path().join("sdk");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(sdk.join("crates")).unwrap();
        fs::create_dir_all(sdk.join("web")).unwrap();
        fs::write(root.join("game.rs"), "fn main() {}").unwrap();
        let manifest = Manifest {
            format_version: 1,
            name: "test".into(),
            entry_scene: "scene.json".into(),
            game_crate: "game".into(),
            engine_path: sdk,
            tests: Vec::new(),
            build: Default::default(),
        };
        let dev = fingerprint(&root, &manifest, BuildProfile::Dev).unwrap();
        let release = fingerprint(&root, &manifest, BuildProfile::Release).unwrap();
        assert_ne!(dev, release, "save compatibility must include profile");
        assert_eq!(
            dev,
            fingerprint(&root, &manifest, BuildProfile::Dev).unwrap()
        );
        assert_eq!(target_directory(&root), root.join(".engine/target"));
        assert_eq!(
            BuildProfile::Dev.environment()["CARGO_PROFILE_DEV_LTO"],
            "false"
        );
        assert_eq!(
            BuildProfile::Dev.environment()["CARGO_PROFILE_DEV_INCREMENTAL"],
            "true"
        );
    }

    #[test]
    fn inactive_release_freshness_is_observed_without_selecting_it() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("project");
        let sdk = temporary.path().join("sdk");
        fs::create_dir_all(root.join(".engine")).unwrap();
        fs::create_dir_all(root.join("game")).unwrap();
        fs::create_dir_all(sdk.join("crates")).unwrap();
        fs::create_dir_all(sdk.join("web")).unwrap();
        fs::write(root.join("engine.toml"), format!(
            "format_version = 1\nname = \"test\"\nentry_scene = \"scene.json\"\ngame_crate = \"game\"\nengine_path = {:?}\n",
            sdk.to_str().unwrap()
        )).unwrap();
        fs::write(root.join("game.rs"), "fn main() {}").unwrap();
        fs::write(root.join("scene.json"), "{}").unwrap();
        let (_, manifest) = manifest(&root).unwrap();
        for profile in [BuildProfile::Dev, BuildProfile::Release] {
            let value = json!({"status":"ready","profile":profile,"build_id":profile.name(),
                "source_hash":fingerprint(&root, &manifest, profile).unwrap()});
            save_profile_status(&root, profile, &value, profile == BuildProfile::Dev).unwrap();
        }
        let selected = fs::read(metadata_path(&root)).unwrap();
        let fresh = status(&root).unwrap();
        assert_eq!(fresh["profile"], "dev");
        assert_eq!(fresh["retained_profiles"]["release"]["stale"], false);
        fs::write(root.join("game.rs"), "fn main() { println!(\"edited\"); }").unwrap();
        let changed = status(&root).unwrap();
        assert_eq!(changed["retained_profiles"]["release"]["status"], "stale");
        assert_eq!(changed["retained_profiles"]["release"]["stale"], true);
        assert_eq!(
            fs::read(metadata_path(&root)).unwrap(),
            selected,
            "read-only status must not select or rewrite a retained publication"
        );
    }

    #[test]
    fn production_publication_and_failed_profile_switch_preserve_preview() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        fs::create_dir(root.join(".engine")).unwrap();
        let dev = json!({"status":"ready","profile":"dev","build_id":"working-dev","source_hash":"dev-source","native":"native-dev","web":"web-dev"});
        let release = json!({"status":"ready","profile":"release","build_id":"release-build"});
        save_profile_status(root, BuildProfile::Dev, &dev, true).unwrap();
        save_profile_status(root, BuildProfile::Release, &release, false).unwrap();
        assert_eq!(saved_status(root), dev, "export cannot change live preview");
        let failed = json!({"status":"failed","profile":"release","build_id":null,"diagnostics":[{"level":"error"}],"error":{"code":"build_failed"}});
        save_failed_status(root, BuildProfile::Release, &failed, false).unwrap();
        assert_eq!(
            saved_status(root),
            dev,
            "failed export cannot replace preview status"
        );
        save_failed_status(root, BuildProfile::Release, &failed, true).unwrap();
        let selected = saved_status(root);
        assert_eq!(selected["build_id"], dev["build_id"]);
        assert_eq!(selected["native"], dev["native"]);
        assert_eq!(selected["profile"], "dev");
        assert_eq!(selected["attempted_profile"], "release");
        assert_eq!(selected["status"], "failed");
        assert_eq!(
            saved_profile_status(root, BuildProfile::Release)["status"],
            "failed"
        );
        save_profile_status(root, BuildProfile::Dev, &dev, true).unwrap();
        assert_eq!(
            saved_status(root),
            dev,
            "successful retry clears failed attempt"
        );
    }

    #[test]
    fn cargo_reported_target_paths_cannot_reuse_a_stale_default_binary() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        let target = target_directory(root);
        let old = target.join("debug/engine_project");
        let current = target.join("aarch64-apple-darwin/debug/engine_project");
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        fs::create_dir_all(current.parent().unwrap()).unwrap();
        fs::write(&old, b"old default-target application").unwrap();
        fs::write(&current, b"new configured-target application").unwrap();
        let mut artifacts = CargoArtifacts::default();
        artifacts.observe(&json!({"reason":"compiler-artifact","target":{"name":"engine_project"},"executable":current}));
        let selected = artifact_path(root, artifacts.native, "native").unwrap();
        assert_eq!(
            fs::read(selected).unwrap(),
            b"new configured-target application"
        );
        let outside = root.join("unconfined");
        fs::write(&outside, b"outside").unwrap();
        assert_eq!(
            artifact_path(root, Some(outside), "native")
                .unwrap_err()
                .code,
            "build_artifact_invalid"
        );
    }

    #[test]
    fn project_cargo_target_configuration_changes_source_identity() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        fs::create_dir(root.join(".cargo")).unwrap();
        let mut before = BTreeMap::new();
        cargo_config_inputs(root, &mut before).unwrap();
        fs::write(
            root.join(".cargo/config.toml"),
            "[build]\ntarget = \"aarch64-apple-darwin\"\n",
        )
        .unwrap();
        let mut after = BTreeMap::new();
        cargo_config_inputs(root, &mut after).unwrap();
        assert_ne!(before, after);
        assert!(after.contains_key("cargo_config/ancestor-0/config.toml"));
    }

    #[test]
    fn build_profile_transport_defaults_and_validation_match() {
        use clap::Parser;
        let cli = Cli::try_parse_from(["engine", "build", "--profile", "dev"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Build {
                profile: BuildProfile::Dev,
                ..
            }
        ));
        let cli = Cli::try_parse_from(["engine", "build"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Build {
                profile: BuildProfile::Release,
                ..
            }
        ));
        let default_req = serde_json::from_value::<BuildRequest>(json!({})).unwrap();
        assert_eq!(default_req.profile, BuildProfile::Release);
        assert!(!default_req.native_only);
        let dev_native =
            serde_json::from_value::<BuildRequest>(json!({"profile":"dev","native_only":true}))
                .unwrap();
        assert_eq!(dev_native.profile, BuildProfile::Dev);
        assert!(dev_native.native_only);
        assert!(serde_json::from_value::<BuildRequest>(json!({"profile":"fast"})).is_err());
        assert!(serde_json::from_value::<BuildRequest>(json!({"unknown":true})).is_err());
    }

    #[test]
    fn versioned_publications_verify_every_payload_input_and_identity() {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        let stage = root.join("stage");
        fs::create_dir_all(stage.join("web/pkg")).unwrap();
        fs::write(
            stage.join("web/app.js"),
            "const loadedBuildId = null; // ENGINE_PACKAGED_BUILD_ID\n",
        )
        .unwrap();
        fs::write(stage.join("web/style.css"), "body {}").unwrap();
        fs::write(stage.join("web/pkg/engine_web.js"), "bridge").unwrap();
        fs::write(stage.join("web/pkg/engine_web_bg.wasm"), "wasm").unwrap();
        fs::write(stage.join(executable_name("engine_project")), "native").unwrap();
        let hash = digest(b"identity");
        let identities = json!({"simulation":hash,"authoring":hash,"presentation":hash,"editor":hash,"native":hash,"wasm":hash});
        let input_bytes = serde_json::to_vec(&json!({"format_version":2,"source_hash":hash,"identities":identities,"files":{},"boundary":{"promotions":[],"fallback_reasons":[]}})).unwrap();
        fs::write(stage.join("inputs.json"), &input_bytes).unwrap();
        let web_source_hash = publication::web_hash(&stage.join("web"), None).unwrap();
        let id = publication_identity(
            &hash,
            &digest(&input_bytes),
            &digest(b"native"),
            &digest(b"wasm"),
            &web_source_hash,
            false,
        );
        publication::stamp_studio(&stage.join("web"), &id).unwrap();
        let provenance = json!({"format_version":2,"build_id":id,"source_hash":hash,"identities":identities,"input_hash":digest(&input_bytes),"web_source_hash":web_source_hash,"payloads":{"native":digest(b"native"),"wasm":digest(b"wasm"),"web":publication::web_hash(&stage.join("web"), None).unwrap()}});
        fs::write(
            stage.join("provenance.json"),
            serde_json::to_vec(&provenance).unwrap(),
        )
        .unwrap();
        let bundle = root.join(".engine/builds").join(&id);
        fs::create_dir_all(bundle.parent().unwrap()).unwrap();
        fs::rename(&stage, &bundle).unwrap();
        let status = json!({"build_id":id,"source_hash":hash,"identities":identities,"provenance":provenance,"native":bundle.join(executable_name("engine_project")),"web":bundle.join("web")});
        assert_eq!(verified_build(&root, &status).unwrap(), bundle);
        let mut forged = status.clone();
        forged["provenance"]["native_capture"] = json!(true);
        let receipt = bundle.join("provenance.json");
        let original_receipt = fs::read(&receipt).unwrap();
        fs::write(&receipt, serde_json::to_vec(&forged["provenance"]).unwrap()).unwrap();
        assert_eq!(
            verified_build(&root, &forged).unwrap_err().code,
            "build_corrupt"
        );
        fs::write(receipt, original_receipt).unwrap();
        let native_name = executable_name("engine_project");
        for relative in [
            native_name.as_str(),
            "inputs.json",
            "provenance.json",
            "web/app.js",
            "web/style.css",
            "web/pkg/engine_web.js",
            "web/pkg/engine_web_bg.wasm",
        ] {
            let path = bundle.join(relative);
            let original = fs::read(&path).unwrap();
            let modified = fs::metadata(&path).unwrap().modified().unwrap();
            let mut corrupt = original.clone();
            corrupt[0] ^= 1;
            fs::write(&path, corrupt).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(modified)
                .unwrap();
            // Same size and mtime cannot authorize reuse on the next check.
            assert!(verified_build(&root, &status).is_err(), "{relative}");
            fs::write(&path, original).unwrap();
            assert_eq!(verified_build(&root, &status).unwrap(), bundle);
        }
        let wasm_path = bundle.join("web/pkg/engine_web_bg.wasm");
        let wasm = fs::read(&wasm_path).unwrap();
        fs::remove_file(&wasm_path).unwrap();
        assert!(verified_build(&root, &status).is_err());
        fs::write(&wasm_path, wasm).unwrap();
        fs::write(bundle.join("web/extra.bin"), b"unregistered").unwrap();
        assert!(verified_build(&root, &status).is_err());
        fs::remove_file(bundle.join("web/extra.bin")).unwrap();
        assert_eq!(verified_build(&root, &status).unwrap(), bundle);
        let mut wrong = status.clone();
        wrong["identities"]["simulation"] = json!(digest(b"other"));
        assert_eq!(
            verified_build(&root, &wrong).unwrap_err().code,
            "build_corrupt"
        );
        fs::write(bundle.join("provenance.json"), "{}").unwrap();
        assert_eq!(
            verified_build(&root, &status).unwrap_err().code,
            "build_corrupt"
        );
        let native = bundle.join(native_name);
        fs::write(&native, b"wrong native").unwrap();
        let error = verified_build(&root, &status).unwrap_err();
        assert_eq!(error.code, "build_corrupt");
        assert_eq!(error.details["path"], json!(native));
    }

    #[test]
    fn verified_bundle_resolves_relative_roots_and_rejects_redirected_paths() {
        let cwd = std::env::current_dir().unwrap();
        let temporary = tempfile::tempdir_in(&cwd).unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        let id = "a".repeat(64);
        let bundle = root.join(".engine/builds").join(&id);
        fs::create_dir_all(bundle.join("web/pkg")).unwrap();
        fs::write(bundle.join(executable_name("engine_project")), b"native").unwrap();
        fs::write(bundle.join("web/pkg/engine_web_bg.wasm"), b"wasm").unwrap();
        let mut value = json!({"build_id":id,"native":bundle.join(executable_name("engine_project")),"web":bundle.join("web"),"provenance":{"payloads":{"native":digest(b"native"),"wasm":digest(b"wasm")}}});
        let relative = root.strip_prefix(fs::canonicalize(&cwd).unwrap()).unwrap();
        assert_eq!(verified_build(relative, &value).unwrap(), bundle);
        value["profile"] = json!("dev");
        assert_eq!(
            verified_build(relative, &value).unwrap_err().code,
            "build_corrupt"
        );
        value["profile"] = json!("release");
        value["native"] = json!(root.join("outside-selected-build"));
        assert_eq!(
            verified_build(relative, &value).unwrap_err().code,
            "build_corrupt"
        );
    }

    #[test]
    fn bindgen_release_strips_name_section_and_dev_retains_it() {
        assert!(bindgen_args(BuildProfile::Release).contains(&"--remove-name-section"));
        assert!(!bindgen_args(BuildProfile::Dev).contains(&"--remove-name-section"));
    }

    #[test]
    fn build_not_fresh_includes_structured_remediation() {
        let root = Path::new("game-root");
        let stale = json!({
            "status": "stale",
            "profile": "dev",
            "stale": true,
            "invalidation": {},
            "rebuild_plan": {},
            "build_settings": {}
        });
        let error = verify_current_status(root, stale.clone()).unwrap_err();
        assert_eq!(error.code, "build_not_fresh");
        assert_eq!(
            error.details["remediation"]["command"],
            json!(["engine", "build", "--project", root, "--profile", "dev"])
        );
        assert_eq!(error.details["remediation"]["mcp_tool"], "engine_build");

        let verbatim = Path::new(r"\\?\C:\games\demo");
        let verbatim_error = verify_current_status(verbatim, stale).unwrap_err();
        assert_eq!(
            verbatim_error.details["remediation"]["command"],
            json!([
                "engine",
                "build",
                "--project",
                r"C:\games\demo",
                "--profile",
                "dev"
            ])
        );
    }

    #[test]
    fn display_path_strips_windows_verbatim_prefix_without_mutating_plain_paths() {
        assert_eq!(
            display_path(Path::new(r"\\?\C:\foo\bar")),
            PathBuf::from(r"C:\foo\bar")
        );
        assert_eq!(
            display_path(Path::new(r"\\?\c:\foo")),
            PathBuf::from(r"c:\foo")
        );
        assert_eq!(
            display_path(Path::new(r"\\?\UNC\srv\share\dir")),
            PathBuf::from(r"\\srv\share\dir")
        );
        assert_eq!(
            display_path(Path::new(r"\\?\unc\srv\share")),
            PathBuf::from(r"\\srv\share")
        );
        assert_eq!(
            display_path(Path::new(r"C:\foo\bar")),
            PathBuf::from(r"C:\foo\bar")
        );
        assert_eq!(
            display_path(Path::new("/tmp/foo/bar")),
            PathBuf::from("/tmp/foo/bar")
        );
        assert_eq!(
            display_path(Path::new("game-root")),
            PathBuf::from("game-root")
        );
        assert_eq!(
            display_path(Path::new(r"\\?\Volume{1234}\foo")),
            PathBuf::from(r"\\?\Volume{1234}\foo")
        );
    }

    #[test]
    fn scaffold_writes_manifests_without_windows_verbatim_prefix() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("clean-game");
        let result = scaffold(&project).unwrap();
        assert!(!result["project"].as_str().unwrap().starts_with(r"\\?\"));
        for relative in [
            "engine.toml",
            "game/Cargo.toml",
            "app_native/Cargo.toml",
            "app_web/Cargo.toml",
        ] {
            let text = fs::read_to_string(project.join(relative)).unwrap();
            assert!(
                !text.contains(r"\\?\") && !text.contains(r"\\\\?\\"),
                "{relative} contained Windows verbatim prefix:\n{text}"
            );
        }
    }

    #[test]
    fn verified_native_build_and_historical_lookup_verify_without_web_hashing() {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        let stage = root.join("stage");
        fs::create_dir_all(stage.join("web/pkg")).unwrap();
        fs::write(
            stage.join("web/app.js"),
            "const loadedBuildId = null; // ENGINE_PACKAGED_BUILD_ID\n",
        )
        .unwrap();
        fs::write(stage.join("web/pkg/engine_web.js"), "bridge").unwrap();
        fs::write(stage.join("web/pkg/engine_web_bg.wasm"), "wasm").unwrap();
        fs::write(stage.join(executable_name("engine_project")), "native").unwrap();
        let hash = digest(b"historical-source");
        let identities = identity::Identities {
            simulation: hash.clone(),
            authoring: hash.clone(),
            presentation: hash.clone(),
            editor: hash.clone(),
            native: hash.clone(),
            wasm: hash.clone(),
        };
        let inputs = identity::BuildInputs {
            format_version: 2,
            source_hash: hash.clone(),
            identities: identities.clone(),
            files: BTreeMap::new(),
            boundary: identity::BoundaryEvidence::default(),
            configuration: BTreeMap::new(),
            build_settings: BuildSettings::default(),
        };
        let input_bytes = serde_json::to_vec(&inputs).unwrap();
        fs::write(stage.join("inputs.json"), &input_bytes).unwrap();
        let web_source_hash = publication::web_hash(&stage.join("web"), None).unwrap();
        let id = publication_identity(
            &hash,
            &digest(&input_bytes),
            &digest(b"native"),
            &digest(b"wasm"),
            &web_source_hash,
            false,
        );
        publication::stamp_studio(&stage.join("web"), &id).unwrap();
        let provenance = json!({
            "format_version": 2,
            "build_id": id,
            "profile": "dev",
            "source_hash": hash,
            "identities": identities,
            "input_hash": digest(&input_bytes),
            "web_source_hash": web_source_hash,
            "bindgen": BINDGEN_VERSION,
            "payloads": {
                "native": digest(b"native"),
                "wasm": digest(b"wasm"),
                "web": publication::web_hash(&stage.join("web"), None).unwrap()
            }
        });
        fs::write(
            stage.join("provenance.json"),
            serde_json::to_vec(&provenance).unwrap(),
        )
        .unwrap();
        let bundle = root.join(".engine/builds").join(&id);
        fs::create_dir_all(bundle.parent().unwrap()).unwrap();
        fs::rename(&stage, &bundle).unwrap();

        // Full historical lookup finds the intact dev bundle and rejects release/capture mismatches.
        let found = find_historical_publication(&root, BuildProfile::Dev, &inputs, None).unwrap();
        assert_eq!(found["build_id"], id);
        assert!(find_historical_publication(&root, BuildProfile::Release, &inputs, None).is_none());
        assert!(
            find_historical_native_publication(&root, BuildProfile::Dev, &inputs, None, true)
                .is_none()
        );
        let (_, native_dir) =
            find_historical_native_publication(&root, BuildProfile::Dev, &inputs, None, false)
                .unwrap();
        assert_eq!(native_dir, bundle);

        // Tampering web/ breaks full verified_build & full historical lookup, while
        // verified_native_build still validates native/provenance/inputs/publication_identity.
        let wasm_path = bundle.join("web/pkg/engine_web_bg.wasm");
        let original_wasm = fs::read(&wasm_path).unwrap();
        fs::write(&wasm_path, b"corrupt-wasm").unwrap();
        assert!(verified_build(&root, &found).is_err());
        assert!(find_historical_publication(&root, BuildProfile::Dev, &inputs, None).is_none());
        assert_eq!(verified_native_build(&root, &found).unwrap(), bundle);
        fs::write(&wasm_path, original_wasm).unwrap();

        // Tampering native binary or inputs.json is rejected by verified_native_build.
        let native_path = bundle.join(executable_name("engine_project"));
        fs::write(&native_path, b"tampered-native").unwrap();
        assert_eq!(
            verified_native_build(&root, &found).unwrap_err().code,
            "build_corrupt"
        );
        assert!(
            find_historical_native_publication(&root, BuildProfile::Dev, &inputs, None, false)
                .is_none()
        );
    }

    #[test]
    fn native_only_publication_verifies_natively_and_rejects_paired_web_routes() {
        use clap::Parser;
        let cli =
            Cli::try_parse_from(["engine", "build", "--profile", "dev", "--native-only"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Build {
                profile: BuildProfile::Dev,
                native_only: true,
                ..
            }
        ));

        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let sdk = root.join("sdk");
        fs::create_dir_all(sdk.join("web")).unwrap();
        let manifest = Manifest {
            format_version: 1,
            name: "fixture".into(),
            entry_scene: "main.scene.json".into(),
            game_crate: "game".into(),
            engine_path: sdk,
            tests: vec![],
            build: Default::default(),
        };
        let inputs = identity::observe(&root, &manifest, BuildProfile::Dev).unwrap();
        let input_bytes = serde_json::to_vec(&inputs).unwrap();
        let hash = inputs.source_hash.clone();
        let identities = serde_json::to_value(&inputs.identities).unwrap();
        let native_hash = digest(b"native-only-bin");
        let id =
            native_only_publication_identity(&hash, &digest(&input_bytes), &native_hash, false);

        let bundle = root.join(".engine/builds").join(&id);
        fs::create_dir_all(&bundle).unwrap();
        fs::write(
            bundle.join(executable_name("engine_project")),
            b"native-only-bin",
        )
        .unwrap();
        fs::write(bundle.join("inputs.json"), &input_bytes).unwrap();
        let provenance = json!({
            "format_version": 2,
            "native_only": true,
            "build_id": id,
            "profile": "dev",
            "source_hash": hash,
            "identities": identities,
            "input_hash": digest(&input_bytes),
            "payloads": { "native": native_hash }
        });
        fs::write(
            bundle.join("provenance.json"),
            serde_json::to_vec(&provenance).unwrap(),
        )
        .unwrap();

        let status = json!({
            "status": "ready",
            "native_only": true,
            "stale": false,
            "profile": "dev",
            "build_id": id,
            "source_hash": hash,
            "identities": identities,
            "native": bundle.join(executable_name("engine_project")),
            "web": Value::Null,
            "provenance": provenance,
        });
        assert_eq!(verified_native_build(&root, &status).unwrap(), bundle);
        assert!(verify_current_status(&root, status.clone()).is_ok());
        assert_eq!(
            verified_build(&root, &status).unwrap_err().code,
            "build_not_fresh"
        );
        assert!(find_historical_publication(&root, BuildProfile::Dev, &inputs, None).is_none());
        let (found, dir) =
            find_historical_native_publication(&root, BuildProfile::Dev, &inputs, None, false)
                .unwrap();
        assert_eq!(dir, bundle);
        assert_eq!(found["native_only"], true);
    }

    #[test]
    fn release_profile_is_tuned_for_multicore_native_while_wasm_release_keeps_size_tuning() {
        let workspace: toml::Value = toml::from_str(include_str!("../../../Cargo.toml")).unwrap();
        let release = &workspace["profile"]["release"];
        assert_eq!(release["opt-level"].as_integer(), Some(3));
        assert_eq!(release["codegen-units"].as_integer(), Some(16));
        assert_eq!(release["lto"].as_str(), Some("thin"));
        let wasm_release = &workspace["profile"]["wasm-release"];
        assert!(matches!(
            wasm_release["opt-level"].as_str(),
            Some("s" | "z")
        ));
        assert_eq!(wasm_release["codegen-units"].as_integer(), Some(1));
        assert_eq!(wasm_release["lto"].as_bool(), Some(true));
        // Release profile injects no overriding CARGO_PROFILE_RELEASE_* vars so
        // engine play / engine build --release / cargo build --release share cache cleanly.
        assert!(BuildProfile::Release.environment().is_empty());
    }
}
