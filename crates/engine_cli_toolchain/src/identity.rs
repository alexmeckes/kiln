//! Versioned build inputs and conservative, dependency-checked compatibility domains.
//!
//! Exclusion is deliberately narrow: unknown code is simulation code. Cargo
//! edges and literal Rust includes can promote excluded inputs back into that
//! domain; unsupported source generators disable every exclusion.
#[cfg(not(feature = "full"))]
use super::mini_toml as toml;
use super::{
    BINDGEN_VERSION, BuildProfile, MAX_SOURCE_BYTES, Manifest, cargo_config_inputs, source_files,
};
use crate::{
    CliError,
    store::{digest, read_bounded},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};

mod inventory;
mod recheck;
use recheck::Resolution;
pub use recheck::{NativeObservation, SourceReadSet};

const FORMAT_VERSION: u32 = 2;
const MAX_FILES: usize = 10_000;
const MAX_REASONS: usize = 128;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Identities {
    pub simulation: String,
    pub authoring: String,
    pub presentation: String,
    pub editor: String,
    pub native: String,
    pub wasm: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct BoundaryEvidence {
    pub promotions: Vec<String>,
    pub fallback_reasons: Vec<String>,
    // The source hash includes this uncapped set. Two resolvers that classify
    // the same files differently must never select the same publication.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    simulation_authoring_crates: BTreeSet<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BuildInputs {
    pub format_version: u32,
    pub source_hash: String,
    pub identities: Identities,
    pub files: BTreeMap<String, String>,
    pub boundary: BoundaryEvidence,
    #[serde(default)]
    pub configuration: BTreeMap<String, String>,
    #[serde(default)]
    pub build_settings: super::BuildSettings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Domain {
    Simulation,
    Authoring,
    Renderer,
    /// The shared platform host driver (`engine_platform_host`): linked by hosts, never
    /// by a game factory, so editing it changes the native and Wasm applications and
    /// nothing a checkpoint depends on (I12).
    Host,
    Presentation,
    Editor,
}

/// These modules are only imported by Studio today. Shared player/device/save
/// code stays in simulation, including progress-panel.js (the player uses it).
fn domain(key: &str) -> Domain {
    // Export reads these host bindings. Only an explicit code include promotes them.
    if key == "project/platform.toml" {
        return Domain::Presentation;
    }
    let name = key.rsplit('/').next().unwrap_or(key);
    if name.ends_with(".toml") || name.ends_with(".lock") || key.starts_with("cargo_config/") {
        return Domain::Simulation;
    }
    if key.starts_with("sdk/crates/engine_cli/")
        || key.starts_with("sdk/crates/engine_cli_")
        || key.starts_with("sdk/crates/engine_desktop/")
        || key.starts_with("sdk/crates/engine_desktop_")
    {
        return Domain::Authoring;
    }
    if key.starts_with("sdk/crates/engine_render/") {
        return Domain::Renderer;
    }
    if key.starts_with("sdk/crates/engine_platform_host/") {
        return Domain::Host;
    }
    match key.strip_prefix("sdk/web/") {
        Some("player.css") => Domain::Presentation,
        Some(
            "app.js"
            | "index.html"
            | "style.css"
            | "audio-panel.js"
            | "content2d-preview.js"
            | "debug-panel.js"
            | "effects-panel.js"
            | "navigation-overlay.js"
            | "sprites-panel.js"
            | "tiles-panel.js"
            | "visual-preview.js",
        ) => Domain::Editor,
        Some(rest) if rest.starts_with("app/") => Domain::Editor,
        _ => Domain::Simulation,
    }
}

pub fn observe(
    root: &Path,
    manifest: &Manifest,
    profile: BuildProfile,
) -> Result<BuildInputs, CliError> {
    Ok(observe_sources(root, manifest)?.for_profile(profile))
}

fn environment(profile: BuildProfile) -> BTreeMap<String, Option<String>> {
    let mut values = [
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "CARGO_INCREMENTAL",
        "WASM_BINDGEN",
    ]
    .into_iter()
    .map(|name| (name.to_owned(), std::env::var(name).ok()))
    .collect::<BTreeMap<_, _>>();
    for (name, value) in std::env::vars().filter(|(key, _)| {
        key != "CARGO_BUILD_BUILD_DIR"
            && (key.starts_with("CARGO_PROFILE_")
                || key.starts_with("CARGO_BUILD_")
                || key.starts_with("CARGO_TARGET_"))
    }) {
        values.insert(name, Some(value));
    }
    for (name, value) in profile.environment() {
        values.insert(name.into(), Some(value.into()));
    }
    if profile == BuildProfile::Dev
        && let Ok(value) = std::env::var(super::settings::DYLIB_OVERRIDE)
    {
        values.insert(super::settings::DYLIB_OVERRIDE.into(), Some(value));
    }
    values
}

#[cfg(test)]
fn observe_with_environment(
    root: &Path,
    manifest: &Manifest,
    profile: BuildProfile,
    environment: BTreeMap<String, Option<String>>,
) -> Result<BuildInputs, CliError> {
    Ok(observe_sources(root, manifest)?.with_environment(profile, environment))
}

/// One source observation can derive every profile's identity. Reuse across
/// requests requires rechecking its complete filesystem read set.
pub struct SourceObservation {
    files: BTreeMap<String, String>,
    domains: BTreeMap<String, Domain>,
    boundary: BoundaryEvidence,
    settings: super::BuildSettings,
}

pub fn observe_sources(root: &Path, manifest: &Manifest) -> Result<SourceObservation, CliError> {
    let (root, sdk) = observation_roots(root, manifest)?;
    resolve_sources(&root, &sdk, manifest, &mut Resolution::default())
}

fn source_inventory(
    root: &Path,
    sdk: &Path,
    mut directives: Option<&mut inventory::DirectiveIndex>,
) -> Result<BTreeMap<String, String>, CliError> {
    let mut files = BTreeMap::new();
    if let Some(index) = directives.as_deref_mut() {
        let mut inspect = |extension: &str, bytes: &[u8], hash: &str| {
            if inventory::has_no_directives(extension, bytes) {
                index.insert(hash.to_owned(), inventory::Directives::Absent);
            }
        };
        super::visit_source_files(root, root, &mut files, "project", false, &mut inspect)?;
    } else {
        source_files(root, root, &mut files, "project", false)?;
    }
    cargo_config_inputs(root, &mut files)?;
    for name in [
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "web/package.json",
        "examples/arena.scene.json",
    ] {
        let path = sdk.join(name);
        if path.is_file() {
            check_path(&path, root, sdk)?;
            let (hash, _) = crate::store::bounded_file_digest(&path, MAX_SOURCE_BYTES)?;
            files.insert(format!("sdk/{name}"), hash);
        }
    }
    let web = sdk.join("web");
    if web.is_dir() {
        // `sdk/web` contains no Rust sources, so streaming parallel hashing always applies.
        source_files(sdk, &web, &mut files, "sdk", true)?;
    }
    let crates = sdk.join("crates");
    if crates.is_dir() {
        inventory::sdk_crates(sdk, &crates, &mut files, directives)?;
    }
    Ok(normalize_keys(files))
}

fn observation_roots(root: &Path, manifest: &Manifest) -> Result<(PathBuf, PathBuf), CliError> {
    let root = fs::canonicalize(root).map_err(|e| CliError::io(root, e))?;
    let sdk = fs::canonicalize(&manifest.engine_path)
        .map_err(|e| CliError::io(&manifest.engine_path, e))?;
    Ok((root, sdk))
}

fn resolve_sources(
    root: &Path,
    sdk: &Path,
    manifest: &Manifest,
    resolution: &mut Resolution<'_>,
) -> Result<SourceObservation, CliError> {
    // Key by content, since a literal include can add or replace a file entry
    // during closure expansion. Unindexed files always use the full parser.
    let mut directives = inventory::DirectiveIndex::new();
    let mut files = source_inventory(root, sdk, Some(&mut directives))?;
    let mut boundary = BoundaryEvidence::default();
    local_dependency_closure(root, sdk, &mut files, resolution)?;
    let promotions = inspect_manifests(root, sdk, &files, &mut boundary, resolution)?;
    let mut domains = files
        .keys()
        .map(|key| (key.clone(), domain(key)))
        .collect::<BTreeMap<_, _>>();
    for (key, value) in &mut domains {
        let owner = key
            .strip_prefix("sdk/crates/")
            .and_then(|path| path.split_once('/'));
        if (*value == Domain::Authoring
            && owner.is_some_and(|(name, _)| {
                boundary.simulation_authoring_crates.contains(name)
                    || (name.starts_with("engine_cli_")
                        && boundary.simulation_authoring_crates.contains("engine_cli"))
                    || (name.starts_with("engine_desktop_")
                        && boundary
                            .simulation_authoring_crates
                            .contains("engine_desktop"))
            }))
            || (*value == Domain::Renderer && promotions.renderer)
            || (*value == Domain::Host && promotions.host)
        {
            *value = Domain::Simulation;
        }
    }
    include_closure(
        root,
        sdk,
        &mut files,
        &mut domains,
        &mut boundary,
        &directives,
        resolution,
    )?;
    promote_shared_web_imports(root, sdk, &files, &mut domains, &mut boundary, resolution)?;
    if !boundary.fallback_reasons.is_empty() {
        domains
            .values_mut()
            .for_each(|value| *value = Domain::Simulation);
    }
    Ok(SourceObservation {
        files,
        domains,
        boundary,
        settings: manifest.build,
    })
}

impl SourceObservation {
    pub fn for_profile(&self, profile: BuildProfile) -> BuildInputs {
        self.with_environment(profile, environment(profile))
    }

    fn with_environment(
        &self,
        profile: BuildProfile,
        mut environment: BTreeMap<String, Option<String>>,
    ) -> BuildInputs {
        let Self {
            files,
            domains,
            boundary,
            settings,
        } = self;
        settings.normalize_for_profile(profile, &mut environment);
        environment.remove("CARGO_BUILD_BUILD_DIR");
        let dylib_active = profile == BuildProfile::Dev
            && environment
                .get(super::settings::DYLIB_OVERRIDE)
                .and_then(|v| v.as_deref())
                == Some("1");
        let mut context = json!({"execution_policy":1,"format_version":FORMAT_VERSION,"toolchain":crate::prerequisites::rust_channel(),"bindgen":BINDGEN_VERSION,"profile":profile,"build_environment":environment,"physics2d":settings.physics2d,"native_os":std::env::consts::OS,"native_arch":std::env::consts::ARCH});
        if dylib_active {
            context["dylib"] = json!(true);
        }
        let subset = |selected| {
            files
                .iter()
                .filter(|(key, _)| domains[*key] == selected)
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect::<BTreeMap<&str, &str>>()
        };
        // Host driver files join the native and Wasm applications and nothing below
        // them; without any, the identities keep their earlier values.
        // Struct field orders match `serde_json::Map`'s alphabetical key ordering
        // so streaming SHA-256 produces bit-identical hashes with zero DOM/String clones.
        let host = subset(Domain::Host);
        #[derive(Serialize)]
        struct SimHash<'a> {
            context: &'a Value,
            files: BTreeMap<&'a str, &'a str>,
        }
        #[derive(Serialize)]
        struct AuthHash<'a> {
            files: BTreeMap<&'a str, &'a str>,
            simulation: &'a str,
        }
        #[derive(Serialize)]
        struct NativeHash<'a> {
            authoring: &'a str,
            #[serde(skip_serializing_if = "BTreeMap::is_empty")]
            host: &'a BTreeMap<&'a str, &'a str>,
            simulation: &'a str,
        }
        #[derive(Serialize)]
        struct WasmHash<'a> {
            files: BTreeMap<&'a str, &'a str>,
            #[serde(skip_serializing_if = "BTreeMap::is_empty")]
            host: &'a BTreeMap<&'a str, &'a str>,
            simulation: &'a str,
        }
        #[derive(Serialize)]
        struct PresHash<'a> {
            files: BTreeMap<&'a str, &'a str>,
            wasm: &'a str,
        }
        #[derive(Serialize)]
        struct EditorHash<'a> {
            files: BTreeMap<&'a str, &'a str>,
            format_version: u32,
        }
        #[derive(Serialize)]
        struct SourceHash<'a> {
            boundary: &'a Value,
            context: &'a Value,
            files: &'a BTreeMap<String, String>,
        }
        let boundary_value = json!(boundary);
        let simulation = hash_serializable(&SimHash {
            context: &context,
            files: subset(Domain::Simulation),
        });
        let authoring = hash_serializable(&AuthHash {
            files: subset(Domain::Authoring),
            simulation: &simulation,
        });
        let native = hash_serializable(&NativeHash {
            authoring: &authoring,
            host: &host,
            simulation: &simulation,
        });
        let wasm = hash_serializable(&WasmHash {
            files: subset(Domain::Renderer),
            host: &host,
            simulation: &simulation,
        });
        let presentation = hash_serializable(&PresHash {
            files: subset(Domain::Presentation),
            wasm: &wasm,
        });
        let editor = hash_serializable(&EditorHash {
            files: subset(Domain::Editor),
            format_version: FORMAT_VERSION,
        });
        let source_hash = hash_serializable(&SourceHash {
            boundary: &boundary_value,
            context: &context,
            files,
        });
        let mut configuration = environment
            .iter()
            .map(|(name, value)| (format!("environment/{name}"), hash_serializable(value)))
            .collect::<BTreeMap<_, _>>();
        for (name, value) in context.as_object().unwrap() {
            if name != "build_environment" {
                configuration.insert(name.clone(), hash_serializable(value));
            }
        }
        BuildInputs {
            format_version: FORMAT_VERSION,
            source_hash,
            identities: Identities {
                simulation,
                authoring,
                presentation,
                editor,
                native,
                wasm,
            },
            files: files.clone(),
            boundary: boundary.clone(),
            configuration,
            build_settings: *settings,
        }
    }
}

fn hash_serializable<T: Serialize + ?Sized>(value: &T) -> String {
    use sha2::{Digest, Sha256};
    struct HashWriter(Sha256);
    impl std::io::Write for HashWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = HashWriter(Sha256::new());
    serde_json::to_writer(&mut writer, value).expect("identity JSON serializes");
    format!("{:x}", writer.0.finalize())
}

#[cfg(test)]
fn hash(value: Value) -> String {
    hash_serializable(&value)
}

pub fn rebuild_plan(previous: &Value, current: &BuildInputs) -> Value {
    let version = previous["format_version"]
        .as_u64()
        .or_else(|| previous["provenance"]["format_version"].as_u64())
        .or_else(|| previous["inputs"]["format_version"].as_u64());
    let prior = previous
        .get("identities")
        .or_else(|| {
            previous
                .get("inputs")
                .and_then(|inputs| inputs.get("identities"))
        })
        .filter(|_| version == Some(u64::from(FORMAT_VERSION)))
        .unwrap_or(&Value::Null);
    let same = |key: &str, value: &str| prior[key].as_str() == Some(value);
    let simulation_compatible = same("simulation", &current.identities.simulation);
    let authoring_compatible = same("authoring", &current.identities.authoring);
    let wasm = !same("wasm", &current.identities.wasm);
    // The Wasm identity includes the shared renderer. An opted-in native
    // executable also links it, so it must follow renderer-only edits.
    let capture_renderer_changed = previous["provenance"]["native_capture"] == true && wasm;
    let native = !same("native", &current.identities.native) || capture_renderer_changed;
    let web = prior.is_null() || previous["source_hash"].as_str() != Some(&current.source_hash);
    let mut reason = Vec::new();
    if prior.is_null() {
        reason.push("missing_versioned_build_identity");
    }
    if capture_renderer_changed {
        reason.push("native_capture_renderer_changed");
    }
    if !simulation_compatible {
        reason.push("simulation_inputs_changed");
    }
    if !authoring_compatible {
        reason.push("authoring_inputs_changed");
    }
    if !same("presentation", &current.identities.presentation) {
        reason.push("presentation_inputs_changed");
    }
    if !same("editor", &current.identities.editor) {
        reason.push("editor_inputs_changed");
    }
    json!({"native":native,"wasm":wasm,"web":web,"simulation_compatible":simulation_compatible,"authoring_compatible":authoring_compatible,"reason":reason})
}

fn record(reasons: &mut Vec<String>, reason: String) {
    if reasons.len() < MAX_REASONS && !reasons.contains(&reason) {
        reasons.push(reason);
    }
}

fn key_path(key: &str, root: &Path, sdk: &Path) -> Option<PathBuf> {
    key.strip_prefix("project/")
        .map(|path| root.join(path))
        .or_else(|| key.strip_prefix("sdk/").map(|path| sdk.join(path)))
}

/// Canonical Windows roots are verbatim (`\\?\C:\`), but a manifest names an
/// absolute dependency as `C:/`. Spell it the same way so the two can be
/// compared. Keep every segment, including `..`, for the checks that follow.
fn match_verbatim(path: &Path, root: &Path, sdk: &Path) -> PathBuf {
    use std::path::Prefix;
    fn prefix(path: &Path) -> Option<Prefix<'_>> {
        match path.components().next() {
            Some(Component::Prefix(prefix)) => Some(prefix.kind()),
            _ => None,
        }
    }
    let lead = match prefix(path) {
        Some(Prefix::Disk(_)) => r"\\?\",
        // `\\server\share` becomes `\\?\UNC\server\share`.
        Some(Prefix::UNC(..)) => r"\\?\UNC",
        _ => return path.to_path_buf(),
    };
    let verbatim = |base| prefix(base).is_some_and(|prefix| prefix.is_verbatim());
    match path.to_str() {
        Some(text) if verbatim(root) || verbatim(sdk) => {
            let text = text.replace('/', r"\");
            PathBuf::from(format!(
                "{lead}{}",
                text.strip_prefix('\\').unwrap_or(&text)
            ))
        }
        _ => path.to_path_buf(),
    }
}

/// Normalize without following links, then inspect each segment before reading.
fn check_path(path: &Path, root: &Path, sdk: &Path) -> Result<PathBuf, CliError> {
    check_path_segments(path, root, sdk, |_| {})
}

fn check_path_segments(
    path: &Path,
    root: &Path,
    sdk: &Path,
    mut observed: impl FnMut(&Path),
) -> Result<PathBuf, CliError> {
    let path = &match_verbatim(path, root, sdk);
    let mut normalized = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    let base = if normalized.starts_with(root) {
        root
    } else if normalized.starts_with(sdk) {
        sdk
    } else {
        return Err(CliError::new(
            "source_outside_root",
            "Build dependencies must stay inside the project or SDK",
            json!({"path":path}),
        ));
    };
    // Check original segments as well as the normalized destination. A symlink
    // followed by `..` must not disappear during lexical normalization: the
    // compiler would resolve it before traversing the parent directory.
    let original_base = if path.starts_with(root) {
        root
    } else if path.starts_with(sdk) {
        sdk
    } else {
        base
    };
    let mut current = original_base.to_path_buf();
    for part in path
        .strip_prefix(original_base)
        .map_err(|_| {
            CliError::new(
                "source_outside_root",
                "Build dependency path has no confined base",
                json!({"path":path}),
            )
        })?
        .components()
    {
        if part == Component::ParentDir {
            current.pop();
            continue;
        }
        if part == Component::CurDir {
            continue;
        }
        current.push(part.as_os_str());
        check_source_segment(&current)?;
        observed(&current);
    }
    Ok(normalized)
}

fn check_source_segment(path: &Path) -> Result<(), CliError> {
    let metadata = fs::symlink_metadata(path).map_err(|e| CliError::io(path, e))?;
    if metadata.file_type().is_symlink() {
        return Err(CliError::new(
            "source_symlink",
            "Build inputs may not be symlinks",
            json!({"path":path}),
        ));
    }
    Ok(())
}

fn path_key(path: &Path, root: &Path, sdk: &Path) -> String {
    if let Ok(relative) = path.strip_prefix(root) {
        format!(
            "project/{}",
            relative
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/")
        )
    } else {
        format!(
            "sdk/{}",
            path.strip_prefix(sdk)
                .unwrap()
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/")
        )
    }
}

fn normalize_keys(files: BTreeMap<String, String>) -> BTreeMap<String, String> {
    files
        .into_iter()
        .map(|(key, hash)| (key.replace(std::path::MAIN_SEPARATOR, "/"), hash))
        .collect()
}

/// A declared local package may live elsewhere inside the SDK. Observe its
/// complete code tree before assigning domains, including transitive paths.
fn local_dependency_closure(
    root: &Path,
    sdk: &Path,
    files: &mut BTreeMap<String, String>,
    resolution: &mut Resolution<'_>,
) -> Result<(), CliError> {
    let mut visited = BTreeSet::new();
    loop {
        let pending = files
            .keys()
            .filter(|key| key.ends_with("/Cargo.toml") && !visited.contains(*key))
            .cloned()
            .collect::<Vec<_>>();
        if pending.is_empty() {
            break;
        }
        for key in pending {
            visited.insert(key.clone());
            let Some(path) = key_path(&key, root, sdk) else {
                continue;
            };
            let bytes = resolution.read_source(&path, &files[&key])?;
            let Ok(text) = std::str::from_utf8(&bytes) else {
                continue;
            };
            let Ok(value) = toml::from_str::<toml::Value>(text) else {
                continue;
            };
            let mut dependencies = Vec::new();
            dependency_tables(&value, &mut dependencies);
            if let Some(workspace) = value.get("workspace") {
                dependency_tables(workspace, &mut dependencies);
            }
            if let Some(patches) = value.get("patch").and_then(toml::Value::as_table) {
                for registry in patches.values().filter_map(toml::Value::as_table) {
                    dependencies
                        .extend(registry.iter().map(|(name, value)| (name.as_str(), value)));
                }
            }
            for (_, declaration) in dependencies {
                let Some(relative) = declaration.get("path").and_then(toml::Value::as_str) else {
                    continue;
                };
                let directory =
                    resolution.checked_path(&path.parent().unwrap().join(relative), root, sdk)?;
                let manifest_key = path_key(&directory.join("Cargo.toml"), root, sdk);
                if files.contains_key(&manifest_key) {
                    continue;
                }
                let (base, prefix) = if directory.starts_with(root) {
                    (root, "project")
                } else {
                    (sdk, "sdk")
                };
                if let Some(plan) = resolution.plan.as_mut() {
                    plan.extra_trees.insert(directory.clone());
                }
                let mut additions = BTreeMap::new();
                source_files(base, &directory, &mut additions, prefix, false)?;
                for (key, hash) in normalize_keys(additions) {
                    resolution.insert_hash(files, key, hash)?;
                }
                if files.len() > MAX_FILES {
                    return Err(CliError::new(
                        "file_limit",
                        "Local dependency closure exceeded 10000 files",
                        json!({}),
                    ));
                }
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Promotions {
    renderer: bool,
    host: bool,
}

struct CargoDocument {
    directory: PathBuf,
    value: toml::Value,
    role: PackageRole,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PackageRole {
    Common,
    Cli,
    Desktop,
    Renderer,
    /// `engine_platform_host`.
    Host,
    Web,
    NativeWrapper,
    WebWrapper,
}

impl PackageRole {
    fn authoring(self) -> bool {
        matches!(self, Self::Cli | Self::Desktop)
    }
}

fn package_role(directory: &Path, root: &Path, sdk: &Path) -> PackageRole {
    if directory == sdk.join("crates/engine_cli")
        || (directory.parent().is_some_and(|p| p == sdk.join("crates"))
            && directory
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("engine_cli_")))
    {
        PackageRole::Cli
    } else if directory == sdk.join("crates/engine_desktop")
        || (directory.parent().is_some_and(|p| p == sdk.join("crates"))
            && directory
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("engine_desktop_")))
    {
        PackageRole::Desktop
    } else if directory == sdk.join("crates/engine_render") {
        PackageRole::Renderer
    } else if directory == sdk.join("crates/engine_platform_host") {
        PackageRole::Host
    } else if directory == sdk.join("crates/engine_web") {
        PackageRole::Web
    } else if directory == root.join("app_native") {
        PackageRole::NativeWrapper
    } else if directory == root.join("app_web") {
        PackageRole::WebWrapper
    } else {
        PackageRole::Common
    }
}

fn inspect_manifests(
    root: &Path,
    sdk: &Path,
    files: &BTreeMap<String, String>,
    boundary: &mut BoundaryEvidence,
    resolution: &mut Resolution<'_>,
) -> Result<Promotions, CliError> {
    let mut documents = BTreeMap::new();
    for key in files.keys().filter(|key| key.ends_with("/Cargo.toml")) {
        let Some(path) = key_path(key, root, sdk) else {
            continue;
        };
        let bytes = resolution.read_source(&path, &files[key])?;
        let text = std::str::from_utf8(&bytes).map_err(|error| {
            CliError::new("invalid_manifest", error.to_string(), json!({"path":path}))
        })?;
        let value: toml::Value = match toml::from_str(text) {
            Ok(value) => value,
            Err(_) => {
                record(
                    &mut boundary.fallback_reasons,
                    format!("unparsed_cargo_manifest:{key}"),
                );
                continue;
            }
        };
        let directory = path.parent().unwrap().to_path_buf();
        documents.insert(
            directory.clone(),
            CargoDocument {
                role: package_role(&directory, root, sdk),
                directory,
                value,
            },
        );
    }
    let mut result = Promotions::default();
    let mut edges = Vec::new();
    let mut build_scripts = Vec::new();
    for document in documents
        .values()
        .filter(|document| document.value.get("package").is_some())
    {
        if target_leaves_package(&document.value) {
            record(
                &mut boundary.fallback_reasons,
                format!(
                    "external_cargo_target:{}",
                    path_key(&document.directory, root, sdk)
                ),
            );
        }
        let build = document
            .value
            .get("package")
            .and_then(|value| value.get("build"));
        let has_build_script = match build {
            Some(toml::Value::Boolean(false)) => false,
            Some(_) => true,
            None => resolution.implicit_build_script(document.directory.join("build.rs")),
        };
        if document
            .value
            .get("lib")
            .and_then(|value| value.get("proc-macro"))
            .and_then(toml::Value::as_bool)
            == Some(true)
        {
            record(
                &mut boundary.fallback_reasons,
                format!(
                    "local_proc_macro:{}",
                    path_key(&document.directory, root, sdk)
                ),
            );
        }
        if has_build_script {
            build_scripts.push((document.role, path_key(&document.directory, root, sdk)));
        }
        let mut dependencies = Vec::new();
        dependency_tables(&document.value, &mut dependencies);
        for (alias, declaration) in dependencies {
            let mut declaration = declaration.clone();
            let mut relative_to: &Path = &document.directory;
            if declaration.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                let inherited = document.directory.ancestors().find_map(|directory| {
                    documents
                        .get(directory)
                        .and_then(|candidate| candidate.value.get("workspace"))
                        .and_then(|workspace| workspace.get("dependencies"))
                        .and_then(|dependencies| dependencies.get(alias))
                        .map(|value| (directory, value))
                });
                let Some((directory, value)) = inherited else {
                    record(
                        &mut boundary.fallback_reasons,
                        format!("unresolved_workspace_dependency:{alias}"),
                    );
                    continue;
                };
                relative_to = directory;
                declaration = value.clone();
            }
            let target = if let Some(path) = declaration.get("path").and_then(toml::Value::as_str) {
                let directory = resolution.checked_path(&relative_to.join(path), root, sdk)?;
                if !documents.contains_key(&directory) {
                    record(
                        &mut boundary.fallback_reasons,
                        format!(
                            "unobserved_path_dependency:{}",
                            path_key(&directory, root, sdk)
                        ),
                    );
                }
                package_role(&directory, root, sdk)
            } else {
                match declaration
                    .get("package")
                    .and_then(toml::Value::as_str)
                    .unwrap_or(alias)
                {
                    name if name == "engine_cli" || name.starts_with("engine_cli_") => {
                        PackageRole::Cli
                    }
                    name if name == "engine_desktop" || name.starts_with("engine_desktop_") => {
                        PackageRole::Desktop
                    }
                    "engine_render" => PackageRole::Renderer,
                    "engine_platform_host" => PackageRole::Host,
                    "engine_web" => PackageRole::Web,
                    _ => PackageRole::Common,
                }
            };
            edges.push((
                document.role,
                target,
                format!("{}:{alias}", path_key(&document.directory, root, sdk)),
            ));
        }
    }
    // Follow promotions transitively: once gameplay consumes authoring, an
    // authoring dependency on rendering is now a gameplay dependency too.
    // Both crates share a content-hash domain, but their outgoing edges differ:
    // promoting desktop through a mobile adapter must not also follow CLI-only imports.
    let mut promoted_authoring = BTreeSet::new();
    loop {
        let prior = (promoted_authoring.len(), result.renderer, result.host);
        for (raw_consumer, target, edge) in &edges {
            let consumer = if promoted_authoring.contains(raw_consumer) {
                PackageRole::Common
            } else {
                *raw_consumer
            };
            if *target == PackageRole::NativeWrapper {
                promoted_authoring.extend([PackageRole::Cli, PackageRole::Desktop]);
                record(
                    &mut boundary.promotions,
                    format!("native_wrapper_dependency:{edge}"),
                );
            }
            if *target == PackageRole::WebWrapper {
                result.renderer = true;
                record(
                    &mut boundary.promotions,
                    format!("web_wrapper_dependency:{edge}"),
                );
            }
            if target.authoring()
                && *raw_consumer != *target
                && !consumer.authoring()
                && consumer != PackageRole::NativeWrapper
            {
                promoted_authoring.insert(*target);
                record(
                    &mut boundary.promotions,
                    format!("authoring_dependency:{edge}"),
                );
            }
            // Hosts, authoring, the browser bindings and the wrappers link the driver; any
            // other package (a game crate) compiles it into the game factory.
            if *target == PackageRole::Host
                && !consumer.authoring()
                && !matches!(
                    consumer,
                    PackageRole::Host
                        | PackageRole::Web
                        | PackageRole::NativeWrapper
                        | PackageRole::WebWrapper
                )
            {
                result.host = true;
                record(&mut boundary.promotions, format!("host_dependency:{edge}"));
            }
            if !consumer.authoring()
                && ((*target == PackageRole::Renderer
                    && !matches!(consumer, PackageRole::Renderer | PackageRole::Web))
                    || (*target == PackageRole::Web
                        && !matches!(consumer, PackageRole::Web | PackageRole::WebWrapper)))
            {
                result.renderer = true;
                record(
                    &mut boundary.promotions,
                    format!("renderer_dependency:{edge}"),
                );
            }
        }
        if prior == (promoted_authoring.len(), result.renderer, result.host) {
            break;
        }
    }
    for (role, name) in [
        (PackageRole::Cli, "engine_cli"),
        (PackageRole::Desktop, "engine_desktop"),
    ] {
        if promoted_authoring.contains(&role) {
            boundary.simulation_authoring_crates.insert(name.to_owned());
        }
    }
    for (_, key) in build_scripts {
        record(
            &mut boundary.fallback_reasons,
            format!("unbounded_build_script:{key}"),
        );
    }
    Ok(result)
}

/// A Cargo target can use a different package's source tree without a dependency
/// edge. Keep the full simulation input set for these atypical layouts.
fn target_leaves_package(manifest: &toml::Value) -> bool {
    let listed = ["bin", "example", "test", "bench"]
        .into_iter()
        .filter_map(|name| manifest.get(name)?.as_array())
        .flatten();
    manifest
        .get("lib")
        .into_iter()
        .chain(listed)
        .filter_map(|target| target.get("path")?.as_str())
        .any(|path| {
            Path::new(path)
                .components()
                .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
        })
}

/// Cargo may place normal, dev and build edges under target selectors. Inspect
/// all of them: an unused target is a conservative promotion, never an omission.
fn dependency_tables<'a>(value: &'a toml::Value, output: &mut Vec<(&'a str, &'a toml::Value)>) {
    let Some(table) = value.as_table() else {
        return;
    };
    for (name, child) in table {
        if matches!(
            name.as_str(),
            "dependencies" | "dev-dependencies" | "build-dependencies"
        ) {
            if let Some(dependencies) = child.as_table() {
                output.extend(
                    dependencies
                        .iter()
                        .map(|(name, value)| (name.as_str(), value)),
                );
            }
        } else if name == "target"
            && let Some(targets) = child.as_table()
        {
            for target in targets.values() {
                dependency_tables(target, output);
            }
        }
    }
}

fn include_closure(
    root: &Path,
    sdk: &Path,
    files: &mut BTreeMap<String, String>,
    domains: &mut BTreeMap<String, Domain>,
    boundary: &mut BoundaryEvidence,
    directives: &inventory::DirectiveIndex,
    resolution: &mut Resolution<'_>,
) -> Result<(), CliError> {
    let mut visited = BTreeMap::new();
    let mut included_text = BTreeSet::new();
    loop {
        let pending = files
            .keys()
            .filter(|key| {
                (key.ends_with(".rs") || included_text.contains(*key))
                    && visited.get(*key) != domains.get(*key)
            })
            .cloned()
            .collect::<Vec<_>>();
        if pending.is_empty() {
            break;
        }
        for key in pending {
            let selected = domains[&key];
            visited.insert(key.clone(), selected);
            let expected_hash = &files[&key];
            let indexed = directives.get(expected_hash);
            if matches!(indexed, Some(inventory::Directives::Absent)) {
                continue;
            }
            let Some(path) = key_path(&key, root, sdk) else {
                continue;
            };
            let bytes = resolution.read_source(&path, expected_hash)?;
            // Pinned reads already checked the digest. Read-only status can
            // race an edit and must parse the bytes it actually read.
            let includes = if let Some(inventory::Directives::Parsed(paths)) = indexed
                && (resolution.plan.is_some() || digest(&bytes) == *expected_hash)
            {
                std::borrow::Cow::Borrowed(paths.as_ref())
            } else {
                std::borrow::Cow::Owned(rust_includes(&String::from_utf8_lossy(&bytes)))
            };
            for include in includes.iter() {
                let Some(relative) = include else {
                    record(
                        &mut boundary.fallback_reasons,
                        format!("dynamic_rust_include:{key}"),
                    );
                    continue;
                };
                let target =
                    resolution.checked_path(&path.parent().unwrap().join(relative), root, sdk)?;
                let target_key = path_key(&target, root, sdk);
                let target_domain = *domains
                    .entry(target_key.clone())
                    .or_insert_with(|| domain(&target_key));
                let target_bytes = read_bounded(&target, MAX_SOURCE_BYTES)?;
                if let Some(plan) = resolution.plan.as_mut() {
                    plan.literal_inputs.insert(target.clone());
                }
                resolution.insert_hash(files, target_key.clone(), digest(&target_bytes))?;
                if std::str::from_utf8(&target_bytes).is_ok() {
                    included_text.insert(target_key.clone());
                }
                if files.len() > MAX_FILES {
                    return Err(CliError::new(
                        "file_limit",
                        "Build input closure exceeded 10000 files",
                        json!({}),
                    ));
                }
                // A cross-boundary textual inclusion is not a crate dependency:
                // the consumer compiles these bytes directly. Common is safe
                // even for unknown data extensions and mixed consumers.
                if selected != Domain::Authoring && target_domain == Domain::Authoring {
                    // An included Rust module can bring in siblings through plain
                    // `mod name;` without any Cargo edge or literal include path.
                    record(
                        &mut boundary.fallback_reasons,
                        format!("cross_crate_authoring_include:{key}:{target_key}"),
                    );
                }
                if selected != target_domain && target_domain != Domain::Simulation {
                    domains.insert(target_key.clone(), Domain::Simulation);
                    record(
                        &mut boundary.promotions,
                        format!("literal_include:{key}:{target_key}"),
                    );
                }
            }
        }
    }
    Ok(())
}

/// Rust tokenization only needs identifiers, string literals and punctuation.
/// Comments/string contents cannot manufacture a fake include. Complex macro
/// arguments produce None and explicitly disable exclusion for runtime code.
#[derive(Debug)]
enum Token<'a> {
    AmbiguousJavascript,
    Identifier(&'a str),
    Literal(Literal<'a>),
    Punctuation(u8),
}
/// Tokens borrow the current file. Decode or allocate a literal only when an
/// include/import actually consumes it; unrelated source strings stay opaque.
#[derive(Debug)]
enum Literal<'a> {
    Unknown,
    Text(&'a str),
    Json(&'a str),
}
impl Literal<'_> {
    fn value(&self) -> Option<String> {
        match self {
            Self::Unknown => None,
            Self::Text(text) => Some((*text).to_owned()),
            Self::Json(text) => serde_json::from_str(text).ok(),
        }
    }
}

fn rust_includes(source: &str) -> Vec<Option<String>> {
    if !may_have_rust_include(source) {
        return Vec::new();
    }
    parse_rust_includes(source)
}

fn parse_rust_includes(source: &str) -> Vec<Option<String>> {
    let tokens = tokens(source);
    let mut output = Vec::new();
    if source.contains("cfg_attr") && source.contains("path") {
        conditional_module_paths(&tokens, &mut output);
    }
    for (index, token) in tokens.iter().enumerate() {
        if matches!(token, Token::Punctuation(b'#'))
            && matches!(tokens.get(index + 1), Some(Token::Punctuation(b'[')))
            && matches!(tokens.get(index+2), Some(Token::Identifier(name)) if *name == "path")
        {
            let value = match (
                tokens.get(index + 3),
                tokens.get(index + 4),
                tokens.get(index + 5),
            ) {
                (
                    Some(Token::Punctuation(b'=')),
                    Some(Token::Literal(value)),
                    Some(Token::Punctuation(b']')),
                ) => value.value(),
                _ => None,
            };
            output.push(value);
        }

        if !matches!(token, Token::Identifier(name) if matches!(*name, "include" | "include_str" | "include_bytes"))
            || !matches!(tokens.get(index + 1), Some(Token::Punctuation(b'!')))
        {
            continue;
        }
        let literal = match (
            tokens.get(index + 2),
            tokens.get(index + 3),
            tokens.get(index + 4),
            tokens.get(index + 5),
        ) {
            (
                Some(Token::Punctuation(b'(')),
                Some(Token::Literal(value)),
                Some(Token::Punctuation(b')')),
                _,
            )
            | (
                Some(Token::Punctuation(b'(')),
                Some(Token::Literal(value)),
                Some(Token::Punctuation(b',')),
                Some(Token::Punctuation(b')')),
            ) => value.value(),
            _ => None,
        };
        output.push(literal);
    }
    output
}

/// Each comma after a cfg_attr predicate can start an attribute. A `path`
/// inside the predicate or inside a different attribute is not a module path.
fn conditional_module_paths(tokens: &[Token<'_>], output: &mut Vec<Option<String>>) {
    let mut depth = 0usize;
    let mut conditionals = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let previous = index.checked_sub(1).and_then(|i| tokens.get(i));
        match token {
            Token::Punctuation(b'(') => {
                depth += 1;
                if matches!(previous, Some(Token::Identifier("cfg_attr"))) {
                    conditionals.push(depth);
                }
            }
            Token::Punctuation(b')') => {
                if conditionals.last() == Some(&depth) {
                    conditionals.pop();
                }
                depth = depth.saturating_sub(1);
            }
            Token::Identifier("path")
                if conditionals.last() == Some(&depth)
                    && matches!(previous, Some(Token::Punctuation(b',')))
                    && matches!(tokens.get(index + 1), Some(Token::Punctuation(b'='))) =>
            {
                output.push(match tokens.get(index + 2) {
                    Some(Token::Literal(value)) => value.value(),
                    _ => None,
                });
            }
            _ => {}
        }
    }
}

/// Reject only text that cannot start a recognized directive. Ordinary `path`
/// variables are common in large Rust files; they do not warrant tokenizing the
/// entire file. Comments and character literals can disappear in the lexer, so
/// encountering either near an attribute deliberately falls back to full parsing.
fn may_have_rust_include(source: &str) -> bool {
    // Names such as include_runtime and included_assets are ordinary identifiers.
    // For a macro, the lexer must reach a bang after the complete name. Fall
    // back to lexing when a comment or character literal could disappear.
    // A conditional module path requires an assignment. Serde's conditional
    // derives often share a file with ordinary path variables.
    let conditional_path = source.contains("cfg_attr")
        && source
            .match_indices("path")
            .any(|(index, name)| trim(&source[index + name.len()..]).starts_with(['=', '/', '\'']));
    if conditional_path && source.contains("include") {
        // Attribute tokens can also appear inside a macro input.
        return true;
    }
    if source.match_indices("include").any(|(index, name)| {
        let suffix = &source[index + name.len()..];
        let suffix = suffix
            .strip_prefix("_bytes")
            .or_else(|| suffix.strip_prefix("_str"))
            .unwrap_or(suffix);
        trim(suffix).starts_with(['!', '/', '\''])
    }) {
        return true;
    }
    if !source.contains("path") {
        return false;
    }
    fn trim(text: &str) -> &str {
        text.trim_start_matches(|c: char| c.is_ascii_whitespace())
    }
    source.match_indices('#').any(|(index, _)| {
        let after_hash = trim(&source[index + 1..]);
        if after_hash.starts_with(['/', '\'']) {
            return true;
        }
        let Some(attribute) = after_hash.strip_prefix('[') else {
            return false;
        };
        let attribute = trim(attribute);
        attribute.starts_with("path")
            || (conditional_path && attribute.starts_with("cfg_attr"))
            || attribute.starts_with(['/', '\''])
    })
}

fn tokens(source: &str) -> Vec<Token<'_>> {
    tokenize(source, false)
}

/// Rust include recognition looks forward by at most five tokens from `#` or
/// an include identifier. Keep those overlapping windows, not every token in a
/// function body. JavaScript retains its full history for regex disambiguation.
struct SourceTokens<'a> {
    values: Vec<Token<'a>>,
    keep_all: bool,
    remaining: usize,
}
impl<'a> SourceTokens<'a> {
    fn push(&mut self, token: Token<'a>) {
        if self.keep_all {
            self.values.push(token);
            return;
        }
        if matches!(&token, Token::Punctuation(b'#'))
            || matches!(
                &token,
                Token::Identifier("include" | "include_str" | "include_bytes")
            )
        {
            self.remaining = 6;
        }
        if self.remaining > 0 {
            self.values.push(token);
            self.remaining -= 1;
        }
    }
}

fn tokenize(source: &str, javascript: bool) -> Vec<Token<'_>> {
    let bytes = source.as_bytes();
    let mut index = 0;
    let mut output = SourceTokens {
        values: Vec::new(),
        keep_all: javascript || (source.contains("cfg_attr") && source.contains("path")),
        remaining: 0,
    };
    while index < bytes.len() {
        if bytes[index] == b'r'
            && let Some((end, value)) = raw_literal(source, index)
        {
            output.push(Token::Literal(Literal::Text(value)));
            index = end;
            continue;
        }
        match bytes[index] {
            byte if byte.is_ascii_whitespace() => index += 1,
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                let mut depth = 1;
                while index < bytes.len() && depth > 0 {
                    if bytes[index..].starts_with(b"/*") {
                        depth += 1;
                        index += 2;
                    } else if bytes[index..].starts_with(b"*/") {
                        depth -= 1;
                        index += 2;
                    } else {
                        index += 1;
                    }
                }
            }
            b'/' if javascript => {
                let regex = regex_can_start(&output.values);
                if let Some(end) = javascript_regex_end(bytes, index).filter(|_| {
                    regex || matches!(output.values.last(), Some(Token::Punctuation(b'}')))
                }) {
                    if !regex {
                        output.push(Token::AmbiguousJavascript);
                    }
                    output.push(Token::Literal(Literal::Unknown));
                    index = end;
                } else {
                    output.push(Token::Punctuation(b'/'));
                    index += 1;
                }
            }
            quote @ (b'\'' | b'`') if javascript => {
                let start = index + 1;
                index += 1;
                let mut escaped = false;
                while index < bytes.len() && bytes[index] != quote {
                    if bytes[index] == b'\\' {
                        escaped = true;
                        index = (index + 2).min(bytes.len());
                    } else {
                        index += 1;
                    }
                }
                let value = &source[start..index];
                if quote == b'`' && value.contains("${") && value.contains("import") {
                    output.push(Token::AmbiguousJavascript);
                }
                output.push(Token::Literal(
                    if escaped || (quote == b'`' && value.contains("${")) {
                        Literal::Unknown
                    } else {
                        Literal::Text(value)
                    },
                ));
                index = (index + 1).min(bytes.len());
            }
            b'\'' if char_literal_end(bytes, index).is_some() => {
                index = char_literal_end(bytes, index).unwrap();
            }
            b'"' => {
                let start = index;
                index += 1;
                while index < bytes.len() {
                    if bytes[index] == b'\\' {
                        index = (index + 2).min(bytes.len());
                    } else if bytes[index] == b'"' {
                        index += 1;
                        break;
                    } else {
                        index += 1;
                    }
                }
                output.push(Token::Literal(Literal::Json(&source[start..index])));
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' => {
                let start = index;
                index += 1;
                while bytes
                    .get(index)
                    .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
                {
                    index += 1;
                }
                output.push(Token::Identifier(&source[start..index]));
            }
            byte => {
                output.push(Token::Punctuation(byte));
                index += 1;
            }
        }
    }
    output.values
}

fn regex_can_start(tokens: &[Token<'_>]) -> bool {
    match tokens.last() {
        None => true,
        Some(Token::Identifier(name)) => matches!(
            *name,
            "return"
                | "throw"
                | "case"
                | "yield"
                | "await"
                | "delete"
                | "void"
                | "typeof"
                | "instanceof"
                | "in"
                | "of"
                | "else"
                | "do"
        ),
        Some(Token::Punctuation(b')')) => {
            // A control statement's body may begin with a regex expression.
            // A call/grouping result followed by slash is ordinary division.
            let mut depth = 0;
            for (index, token) in tokens.iter().enumerate().rev() {
                if matches!(token, Token::Punctuation(b')')) {
                    depth += 1;
                }
                if matches!(token, Token::Punctuation(b'(')) {
                    depth -= 1;
                    if depth == 0 {
                        return index.checked_sub(1).and_then(|prior| tokens.get(prior)).is_some_and(|token| matches!(token, Token::Identifier(name) if matches!(*name, "if" | "while" | "for" | "with" | "switch" | "catch")));
                    }
                }
            }
            false
        }
        Some(Token::Punctuation(byte @ (b'+' | b'-'))) => {
            !matches!(tokens.iter().rev().nth(1), Some(Token::Punctuation(previous)) if previous == byte)
        }
        Some(Token::Punctuation(byte)) => b"=([{,:;!&|?*%^~<>".contains(byte),
        _ => false,
    }
}

fn javascript_regex_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut index = start + 1;
    let mut character_class = false;
    while index < bytes.len() && !matches!(bytes[index], b'\n' | b'\r') {
        match bytes[index] {
            b'\\' => index = (index + 2).min(bytes.len()),
            b'[' => {
                character_class = true;
                index += 1;
            }
            b']' => {
                character_class = false;
                index += 1;
            }
            b'/' if !character_class => {
                index += 1;
                while bytes.get(index).is_some_and(u8::is_ascii_alphabetic) {
                    index += 1;
                }
                return Some(index);
            }
            _ => index += 1,
        }
    }
    None
}

fn char_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut end = start + 1;
    if *bytes.get(end)? == b'\\' {
        end += 1;
        if *bytes.get(end)? == b'u' && bytes.get(end + 1) == Some(&b'{') {
            end += 2;
            while bytes.get(end).is_some_and(|byte| *byte != b'}') {
                end += 1;
            }
            end += 1;
        } else if *bytes.get(end)? == b'x' {
            end += 3;
        } else {
            end += 1;
        }
    } else {
        end += 1;
        while bytes.get(end).is_some_and(|byte| byte & 0xc0 == 0x80) {
            end += 1;
        }
    }
    (bytes.get(end) == Some(&b'\'')).then_some(end + 1)
}

fn raw_literal(source: &str, start: usize) -> Option<(usize, &str)> {
    let bytes = source.as_bytes();
    let mut cursor = start + 1;
    while bytes.get(cursor) == Some(&b'#') {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    let hashes = cursor - start - 1;
    let content = cursor + 1;
    cursor = content;
    while cursor < bytes.len() {
        if bytes[cursor] == b'"'
            && bytes
                .get(cursor + 1..cursor + 1 + hashes)
                .is_some_and(|suffix| suffix.iter().all(|byte| *byte == b'#'))
        {
            return Some((cursor + 1 + hashes, &source[content..cursor]));
        }
        cursor += 1;
    }
    None
}

/// Static module imports reveal when a shared host starts consuming Studio code.
/// Dynamic specifiers cannot establish a closed boundary and disable exclusions.
fn javascript_imports(source: &str) -> Vec<Option<String>> {
    let tokens = tokenize(source, true);
    if tokens
        .iter()
        .any(|token| matches!(token, Token::AmbiguousJavascript))
    {
        return vec![None];
    }
    let mut imports = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let Token::Identifier(name) = token else {
            continue;
        };
        if *name != "import" && *name != "export" {
            continue;
        }
        if matches!(tokens.get(index + 1), Some(Token::Punctuation(b'.'))) {
            continue;
        }
        if *name == "import" && matches!(tokens.get(index + 1), Some(Token::Punctuation(b'('))) {
            let value = match (tokens.get(index + 2), tokens.get(index + 3)) {
                (Some(Token::Literal(value)), Some(Token::Punctuation(b')' | b','))) => {
                    value.value()
                }
                _ => None,
            };
            imports.push(value);
        } else if *name == "import"
            && let Some(Token::Literal(value)) = tokens.get(index + 1)
        {
            imports.push(value.value());
        } else {
            for pair in tokens[index + 1..].windows(2) {
                if matches!(&pair[0], Token::Punctuation(b';')) {
                    break;
                }
                if matches!(&pair[0], Token::Identifier(name) if *name == "from") {
                    imports.push(if let Token::Literal(value) = &pair[1] {
                        value.value()
                    } else {
                        None
                    });
                    break;
                }
            }
        }
    }
    imports
}

fn promote_shared_web_imports(
    root: &Path,
    sdk: &Path,
    files: &BTreeMap<String, String>,
    domains: &mut BTreeMap<String, Domain>,
    boundary: &mut BoundaryEvidence,
    resolution: &mut Resolution<'_>,
) -> Result<(), CliError> {
    loop {
        let mut changes = Vec::new();
        for (key, _) in domains.iter().filter(|(key, selected)| {
            key.starts_with("sdk/web/") && key.ends_with(".js") && **selected == Domain::Simulation
        }) {
            let path = key_path(key, root, sdk).unwrap();
            let bytes = resolution.read_source(&path, &files[key])?;
            let source = String::from_utf8_lossy(&bytes);
            for import in javascript_imports(&source) {
                let Some(relative) = import else {
                    record(
                        &mut boundary.fallback_reasons,
                        format!("dynamic_shared_web_import:{key}"),
                    );
                    continue;
                };
                // Bindgen modules are generated from the already guarded Wasm
                // dependency closure; packaged output is verified separately.
                if relative.starts_with("./pkg/") || relative.starts_with("/pkg/") {
                    continue;
                }
                if !relative.starts_with('.') {
                    record(
                        &mut boundary.fallback_reasons,
                        format!("external_shared_web_import:{key}:{relative}"),
                    );
                    continue;
                }
                let relative_path = relative.split(['?', '#']).next().unwrap();
                let target = resolution.checked_path(
                    &path.parent().unwrap().join(relative_path),
                    root,
                    sdk,
                )?;
                let target_key = path_key(&target, root, sdk);
                if !files.contains_key(&target_key) {
                    record(
                        &mut boundary.fallback_reasons,
                        format!("unobserved_shared_web_import:{key}:{target_key}"),
                    );
                } else if domains[&target_key] != Domain::Simulation {
                    changes.push((key.clone(), target_key));
                }
            }
        }
        if changes.is_empty() {
            break;
        }
        for (source, target) in changes {
            domains.insert(target.clone(), Domain::Simulation);
            record(
                &mut boundary.promotions,
                format!("shared_web_import:{source}:{target}"),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "identity/tests.rs"]
mod tests;

#[cfg(test)]
mod streaming_hash_tests {
    use super::*;

    fn legacy_hash(value: Value) -> String {
        digest(&serde_json::to_vec(&value).unwrap())
    }

    #[test]
    fn streaming_identity_hashes_match_legacy_value_serialization_bit_for_bit() {
        for include_host in [false, true] {
            let mut files = BTreeMap::from([
                ("project/game/src/lib.rs".into(), "1".repeat(64)),
                ("sdk/crates/engine_cli/src/lib.rs".into(), "2".repeat(64)),
                ("sdk/crates/engine_render/src/lib.rs".into(), "3".repeat(64)),
                ("sdk/web/player.js".into(), "4".repeat(64)),
                ("sdk/web/app.js".into(), "5".repeat(64)),
            ]);
            let mut domains = BTreeMap::from([
                ("project/game/src/lib.rs".into(), Domain::Simulation),
                ("sdk/crates/engine_cli/src/lib.rs".into(), Domain::Authoring),
                (
                    "sdk/crates/engine_render/src/lib.rs".into(),
                    Domain::Renderer,
                ),
                ("sdk/web/player.js".into(), Domain::Presentation),
                ("sdk/web/app.js".into(), Domain::Editor),
            ]);
            if include_host {
                files.insert(
                    "sdk/crates/engine_platform_host/src/lib.rs".into(),
                    "6".repeat(64),
                );
                domains.insert(
                    "sdk/crates/engine_platform_host/src/lib.rs".into(),
                    Domain::Host,
                );
            }
            let boundary = BoundaryEvidence {
                promotions: vec!["promoted:a".into()],
                fallback_reasons: vec!["reason:b".into()],
                simulation_authoring_crates: BTreeSet::from(["engine_cli".into()]),
            };
            let obs = SourceObservation {
                files: files.clone(),
                domains: domains.clone(),
                boundary: boundary.clone(),
                settings: super::super::BuildSettings::default(),
            };
            let mut env = BTreeMap::from([
                ("RUSTFLAGS".into(), Some("-C opt-level=2".into())),
                ("WASM_BINDGEN".into(), None),
            ]);
            let actual = obs.with_environment(BuildProfile::Dev, env.clone());
            obs.settings.normalize(&mut env);
            let context = json!({
                "execution_policy": 1,
                "format_version": FORMAT_VERSION,
                "toolchain": crate::prerequisites::rust_channel(),
                "bindgen": BINDGEN_VERSION,
                "profile": BuildProfile::Dev,
                "build_environment": env,
                "physics2d": obs.settings.physics2d,
                "native_os": std::env::consts::OS,
                "native_arch": std::env::consts::ARCH
            });
            let subset = |selected| {
                files
                    .iter()
                    .filter(|(k, _)| domains[*k] == selected)
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect::<BTreeMap<_, _>>()
            };
            let host = subset(Domain::Host);
            let with_host = |mut value: Value| {
                if !host.is_empty() {
                    value["host"] = json!(host);
                }
                value
            };
            let sim = legacy_hash(json!({"context":context,"files":subset(Domain::Simulation)}));
            let auth = legacy_hash(json!({"simulation":sim,"files":subset(Domain::Authoring)}));
            let nat = legacy_hash(with_host(json!({"simulation":sim,"authoring":auth})));
            let wasm = legacy_hash(with_host(
                json!({"simulation":sim,"files":subset(Domain::Renderer)}),
            ));
            let pres = legacy_hash(json!({"wasm":wasm,"files":subset(Domain::Presentation)}));
            let ed = legacy_hash(
                json!({"format_version":FORMAT_VERSION,"files":subset(Domain::Editor)}),
            );
            let src = legacy_hash(json!({"context":context,"files":files,"boundary":boundary}));

            assert_eq!(actual.identities.simulation, sim);
            assert_eq!(actual.identities.authoring, auth);
            assert_eq!(actual.identities.native, nat);
            assert_eq!(actual.identities.wasm, wasm);
            assert_eq!(actual.identities.presentation, pres);
            assert_eq!(actual.identities.editor, ed);
            assert_eq!(actual.source_hash, src);
        }
    }

    #[test]
    fn parallel_source_files_matches_serial_visit_bit_for_bit() {
        let dir = tempfile::tempdir().unwrap();
        let src_dir = dir.path().join("src");
        fs::create_dir_all(&src_dir).unwrap();
        // Exceed the 32-file parallel threshold.
        for i in 0..48 {
            fs::write(
                src_dir.join(format!("mod_{i:02}.rs")),
                format!("pub const VALUE_{i}: u32 = {i};\n"),
            )
            .unwrap();
        }
        let mut parallel_out = BTreeMap::new();
        source_files(dir.path(), &src_dir, &mut parallel_out, "project", false).unwrap();
        let mut serial_out = BTreeMap::new();
        super::super::visit_source_files(
            dir.path(),
            &src_dir,
            &mut serial_out,
            "project",
            false,
            &mut |_, _, _| {},
        )
        .unwrap();
        assert_eq!(parallel_out.len(), 48);
        assert_eq!(parallel_out, serial_out);
    }

    #[test]
    fn dylib_mode_separates_dev_identities_and_never_perturbs_release() {
        let files = BTreeMap::from([("project/game/src/lib.rs".into(), "aa".repeat(32))]);
        let domains = BTreeMap::from([("project/game/src/lib.rs".into(), Domain::Simulation)]);
        let static_obs = SourceObservation {
            files: files.clone(),
            domains: domains.clone(),
            boundary: BoundaryEvidence::default(),
            settings: super::super::BuildSettings::default(),
        };
        let dylib_obs = SourceObservation {
            files,
            domains,
            boundary: BoundaryEvidence::default(),
            settings: super::super::BuildSettings {
                dylib: true,
                ..Default::default()
            },
        };

        let dev_static = static_obs.with_environment(BuildProfile::Dev, BTreeMap::new());
        let dev_dylib_manifest = dylib_obs.with_environment(BuildProfile::Dev, BTreeMap::new());
        let dev_dylib_env = static_obs.with_environment(
            BuildProfile::Dev,
            BTreeMap::from([(
                super::super::settings::DYLIB_OVERRIDE.into(),
                Some("1".into()),
            )]),
        );
        let dev_dylib_disabled_by_env = dylib_obs.with_environment(
            BuildProfile::Dev,
            BTreeMap::from([(
                super::super::settings::DYLIB_OVERRIDE.into(),
                Some("0".into()),
            )]),
        );

        assert_ne!(dev_static.source_hash, dev_dylib_manifest.source_hash);
        assert_ne!(
            dev_static.identities.native,
            dev_dylib_manifest.identities.native
        );
        assert_ne!(
            dev_static.identities.simulation,
            dev_dylib_manifest.identities.simulation
        );
        assert!(dev_dylib_manifest.configuration.contains_key("dylib"));
        assert!(!dev_static.configuration.contains_key("dylib"));

        // Manifest `dylib = true` and env `ENGINE_USE_DYLIB=1` produce identical dev identities.
        assert_eq!(dev_dylib_manifest.source_hash, dev_dylib_env.source_hash);
        assert_eq!(
            dev_dylib_manifest.identities.native,
            dev_dylib_env.identities.native
        );
        // `ENGINE_USE_DYLIB=0` overrides `build.dylib = true` back to exact static dev identity.
        assert_eq!(
            dev_static.source_hash,
            dev_dylib_disabled_by_env.source_hash
        );

        // Release builds are strictly static regardless of manifest or env opt-in.
        let rel_static = static_obs.with_environment(BuildProfile::Release, BTreeMap::new());
        let rel_manifest = dylib_obs.with_environment(BuildProfile::Release, BTreeMap::new());
        let rel_env = static_obs.with_environment(
            BuildProfile::Release,
            BTreeMap::from([(
                super::super::settings::DYLIB_OVERRIDE.into(),
                Some("1".into()),
            )]),
        );
        assert_eq!(rel_static.source_hash, rel_manifest.source_hash);
        assert_eq!(rel_static.source_hash, rel_env.source_hash);
        assert!(!rel_manifest.configuration.contains_key("dylib"));
    }
}
