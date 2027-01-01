//! The `engine.module@1` merger (plan/spikes.md section 5, rules 1-7) for the Android host.
//!
//! `merge` reads the enabled modules under `hosts/modules/<id>/` and returns bytes: sorted,
//! LF, no timestamps. Conflicts are found by identity (Gradle `group:artifact`, plugin id,
//! manifest tag and `android:name`, permission name, `register`, service), so the same inputs
//! give the same output whatever order the modules are listed in.
use super::{ReleaseChannel, digest, release_manifest::secret_name};
use crate::{CliError, store::read_bounded};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path},
};

const HOST: &str = "android";
const MAX_FILE: u64 = 1024 * 1024;

fn error(code: &str, message: impl Into<String>, details: Value) -> CliError {
    CliError::new(code, message, details)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct DataType {
    #[serde(rename = "type")]
    pub kind: String,
    pub purpose: Vec<String>,
    pub linked: bool,
    pub tracking: String,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DisclosureTable {
    #[serde(default)]
    data_types: Vec<DataType>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LicenseTable {
    #[serde(default)]
    notices: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModuleToml {
    format: String,
    id: String,
    version: u32,
    hosts: Vec<String>,
    channels: Vec<String>,
    #[serde(default)]
    services: Vec<String>,
    #[serde(default)]
    disclosures: DisclosureTable,
    #[serde(default)]
    licenses: LicenseTable,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginToml {
    id: String,
    version: String,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct AndroidToml {
    #[serde(default)]
    gradle: Vec<String>,
    #[serde(default)]
    gradle_plugins: Vec<PluginToml>,
    #[serde(default)]
    config_files: Vec<String>,
    #[serde(default)]
    manifest_application: Vec<String>,
    #[serde(default)]
    permissions: Vec<String>,
    proguard: Option<String>,
    #[serde(default)]
    sources: Vec<String>,
    register: Option<String>,
    #[serde(default)]
    disclosures: DisclosureTable,
}

/// `${NAME}` values: the `platform.toml` bindings (`PLATFORM_ATT_*`), then `release.toml` tables,
/// then the non-secret environment.
pub trait PlaceholderSource {
    fn get(&self, module: &str, name: &str) -> Option<String>;
}

pub struct ReleaseTables<'a>(pub &'a BTreeMap<String, BTreeMap<String, String>>);
impl PlaceholderSource for ReleaseTables<'_> {
    fn get(&self, module: &str, name: &str) -> Option<String> {
        self.0.get(module)?.get(name).cloned()
    }
}

pub struct Environment;
impl PlaceholderSource for Environment {
    fn get(&self, _: &str, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MergedModule {
    pub id: String,
    pub version: u32,
    pub services: Vec<String>,
    pub register: Option<String>,
    /// Digest over the id, version and every input file's digest.
    pub sha256: String,
    /// Input file path inside the module to its SHA-256.
    pub files: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LicenseFile {
    pub module: String,
    pub path: String,
    pub text: String,
}

#[derive(Debug, Default, PartialEq)]
pub struct Merged {
    pub modules: Vec<MergedModule>,
    /// `group:artifact:version`, sorted.
    pub gradle: Vec<String>,
    /// `(id, version)`, sorted by id.
    pub gradle_plugins: Vec<(String, String)>,
    /// Manifest `<application>` children, sorted by (tag, `android:name`).
    pub manifest_application: Vec<String>,
    pub permissions: Vec<String>,
    /// The modules' ProGuard files, concatenated in module order.
    pub proguard: String,
    /// Path relative to `app/` to content.
    pub sources: BTreeMap<String, Vec<u8>>,
    pub disclosures: Vec<DataType>,
    pub licenses: Vec<LicenseFile>,
    pub sha256: String,
}

/// A path named by a fragment: relative, no `.` or `..`, and still inside the module once
/// symbolic links are resolved.
fn read_inside(module_dir: &Path, relative: &str, id: &str) -> Result<Vec<u8>, CliError> {
    let path = Path::new(relative);
    let plain = !relative.is_empty()
        && !relative.contains(['\\', '\0'])
        && path.components().all(|c| matches!(c, Component::Normal(_)));
    let resolved = plain
        .then(|| fs::canonicalize(module_dir.join(path)).ok())
        .flatten()
        .filter(|p| fs::canonicalize(module_dir).is_ok_and(|root| p.starts_with(root)));
    match resolved {
        Some(file) if file.is_file() => read_bounded(&file, MAX_FILE),
        _ => Err(error(
            "module_path",
            "A module path must name a file inside the module",
            json!({"module":id,"path":relative}),
        )),
    }
}

/// Everything read from one module, with its digests.
struct Reader<'a> {
    dir: &'a Path,
    id: &'a str,
    files: BTreeMap<String, String>,
}

impl Reader<'_> {
    fn read(&mut self, relative: &str) -> Result<Vec<u8>, CliError> {
        let bytes = read_inside(self.dir, relative, self.id)?;
        self.files.insert(relative.to_string(), digest(&bytes));
        Ok(bytes)
    }
    fn text(&mut self, relative: &str) -> Result<String, CliError> {
        let bytes = self.read(relative)?;
        String::from_utf8(bytes)
            .map_err(|_| {
                error(
                    "module_path",
                    "A module file is not UTF-8",
                    json!({"module":self.id,"path":relative}),
                )
            })
            .map(|text| text.replace("\r\n", "\n"))
    }
}

fn valid_id(id: &str) -> bool {
    id.len() <= 64
        && id.split('.').all(|part| {
            part.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

fn exact_version(version: &str) -> bool {
    version.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        && !version.to_ascii_uppercase().contains("SNAPSHOT")
}

fn plain_name(text: &str, extra: &[u8]) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || extra.contains(&b))
}

/// `(tag, android:name)` of one manifest element written as a single XML start tag.
fn manifest_key(entry: &str, id: &str) -> Result<(String, String), CliError> {
    let bad = || {
        error(
            "module_invalid",
            "manifest_application entries are XML elements with an android:name",
            json!({"module":id,"entry":entry}),
        )
    };
    let body = entry.strip_prefix('<').ok_or_else(bad)?;
    let tag: String = body
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
        .collect();
    let name = entry
        .split_once("android:name=\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(name, _)| name.to_string());
    match name {
        Some(name) if !tag.is_empty() && !name.is_empty() => Ok((tag, name)),
        _ => Err(bad()),
    }
}

/// Resolves `${NAME}` (`[A-Z][A-Z0-9_]*`) in `text`; other `${...}` forms belong to Gradle.
fn resolve(
    text: &str,
    module: &str,
    sources: &[&dyn PlaceholderSource],
) -> Result<String, CliError> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after.find('}');
        let name = end.map(|e| &after[..e]);
        let placeholder = name.filter(|n| {
            n.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                && n.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        });
        let Some(name) = placeholder else {
            out.push_str("${");
            rest = after;
            continue;
        };
        if secret_name(name) {
            return Err(error(
                "placeholder_secret",
                "A placeholder name looks like a secret; secrets never enter a fragment",
                json!({"module":module,"name":name}),
            ));
        }
        let value = sources
            .iter()
            .find_map(|s| s.get(module, name))
            .ok_or_else(|| {
                error(
                    "placeholder_unresolved",
                    "A placeholder has no value in release.toml or the environment",
                    json!({"module":module,"name":name}),
                )
            })?;
        out.push_str(&value);
        rest = &after[end.expect("name implies end") + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Rules 1-7 for `enabled` on the export `channel`.
pub fn merge(
    root: &Path,
    channel: ReleaseChannel,
    enabled: &[String],
    placeholders: &[&dyn PlaceholderSource],
) -> Result<Merged, CliError> {
    let mut ids: Vec<&String> = enabled.iter().collect();
    ids.sort();
    if let Some(pair) = ids.windows(2).find(|p| p[0] == p[1]) {
        return Err(error(
            "module_conflict",
            "A module is enabled twice",
            json!({"module":pair[0]}),
        ));
    }
    let mut merged = Merged::default();
    let mut services: BTreeMap<String, String> = BTreeMap::new();
    let mut registers: BTreeMap<String, String> = BTreeMap::new();
    let mut coordinates: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut plugins: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut entries: BTreeMap<(String, String), (String, String)> = BTreeMap::new();
    let mut permissions = BTreeSet::new();
    let mut sources: BTreeMap<String, (String, Vec<u8>)> = BTreeMap::new();
    let mut data_types = BTreeSet::new();
    for id in ids {
        if !valid_id(id) {
            return Err(error(
                "module_invalid",
                "A module id is lowercase dotted segments of at most 64 characters",
                json!({"module":id}),
            ));
        }
        let dir = root.join(id);
        if !dir.is_dir() {
            return Err(error(
                "module_missing",
                "No such module under hosts/modules",
                json!({"module":id,"root":root}),
            ));
        }
        let mut reader = Reader {
            dir: &dir,
            id,
            files: BTreeMap::new(),
        };
        let common: ModuleToml = toml::from_str(&reader.text("module.toml")?).map_err(|e| {
            error(
                "module_invalid",
                format!("Invalid module.toml: {e}"),
                json!({"module":id}),
            )
        })?;
        if common.format != "engine.module@1" || common.id != *id {
            return Err(error(
                "module_invalid",
                "module.toml needs format engine.module@1 and an id equal to its directory",
                json!({"module":id}),
            ));
        }
        if !common.channels.iter().any(|c| c == channel.name()) {
            return Err(error(
                "module_channel",
                "The module is not allowed on this channel",
                json!({"module":id,"channel":channel.name(),"channels":common.channels}),
            ));
        }
        if !common.hosts.iter().any(|h| h == HOST) {
            return Err(error(
                "module_host",
                "The module has no android fragment",
                json!({"module":id,"hosts":common.hosts}),
            ));
        }
        let fragment: AndroidToml = toml::from_str(&reader.text("android/fragment.toml")?)
            .map_err(|e| {
                error(
                    "module_invalid",
                    format!("Invalid android/fragment.toml: {e}"),
                    json!({"module":id}),
                )
            })?;
        if !fragment.config_files.is_empty() {
            return Err(error(
                "module_key_unsupported",
                "config_files waits for the environment-path design (REL-9)",
                json!({"module":id,"key":"config_files"}),
            ));
        }
        for service in &common.services {
            if let Some(other) = services.insert(service.clone(), id.clone()) {
                return Err(error(
                    "module_service_conflict",
                    "Two modules serve one service on Android",
                    json!({"service":service,"modules":[other,id]}),
                ));
            }
        }
        if let Some(class) = &fragment.register {
            if !plain_name(class, b".") {
                return Err(error(
                    "module_invalid",
                    "register is a Kotlin class name",
                    json!({"module":id,"register":class}),
                ));
            }
            if let Some(other) = registers.insert(class.clone(), id.clone()) {
                return Err(error(
                    "module_register_conflict",
                    "Two modules register one class",
                    json!({"register":class,"modules":[other,id]}),
                ));
            }
        }
        let conflict = |what: &str, key: &str, other: &str| {
            error(
                "module_conflict",
                format!("Two modules disagree on one {what}"),
                json!({"key":key,"modules":[other,id]}),
            )
        };
        for coordinate in &fragment.gradle {
            let parts: Vec<&str> = coordinate.split(':').collect();
            let ok = parts.len() == 3
                && parts[..2].iter().all(|p| plain_name(p, b".-"))
                && exact_version(parts[2]);
            if !ok {
                return Err(error(
                    "module_invalid",
                    "gradle entries are group:artifact:exact-version",
                    json!({"module":id,"coordinate":coordinate}),
                ));
            }
            let key = format!("{}:{}", parts[0], parts[1]);
            match coordinates.get(&key) {
                Some((other, version)) if version != parts[2] => {
                    return Err(conflict("coordinate", &key, other));
                }
                Some(_) => {}
                None => {
                    coordinates.insert(key, (id.clone(), parts[2].to_string()));
                }
            }
        }
        for plugin in &fragment.gradle_plugins {
            if !plain_name(&plugin.id, b".-") || !exact_version(&plugin.version) {
                return Err(error(
                    "module_invalid",
                    "gradle_plugins need a plugin id and an exact version",
                    json!({"module":id,"plugin":plugin.id}),
                ));
            }
            match plugins.get(&plugin.id) {
                Some((other, version)) if *version != plugin.version => {
                    return Err(conflict("plugin", &plugin.id, other));
                }
                Some(_) => {}
                None => {
                    plugins.insert(plugin.id.clone(), (id.clone(), plugin.version.clone()));
                }
            }
        }
        for permission in &fragment.permissions {
            if !plain_name(permission, b".") {
                return Err(error(
                    "module_invalid",
                    "permissions are Android permission names",
                    json!({"module":id,"permission":permission}),
                ));
            }
            permissions.insert(permission.clone());
        }
        for raw in &fragment.manifest_application {
            let text = match raw.strip_prefix('@') {
                Some(path) => reader.text(&format!("android/{path}"))?,
                None => raw.clone(),
            };
            let entry = resolve(text.trim(), id, placeholders)?;
            let key = manifest_key(&entry, id)?;
            match entries.get(&key) {
                Some((other, existing)) if *existing != entry => {
                    return Err(conflict(
                        "manifest element",
                        &format!("{} {}", key.0, key.1),
                        other,
                    ));
                }
                Some(_) => {}
                None => {
                    entries.insert(key, (id.clone(), entry));
                }
            }
        }
        for source in &fragment.sources {
            let allowed = (source.ends_with(".kt") || source.ends_with(".java"))
                && !source.contains(['*', '?', '[', ']', '{', '}']);
            if !allowed {
                return Err(error(
                    "module_path",
                    "sources are listed explicitly and end in .kt or .java",
                    json!({"module":id,"path":source}),
                ));
            }
            let bytes = reader.read(&format!("android/{source}"))?;
            match sources.get(source) {
                Some((other, existing)) if *existing != bytes => {
                    return Err(conflict("source file", source, other));
                }
                Some(_) => {}
                None => {
                    sources.insert(source.clone(), (id.clone(), bytes));
                }
            }
        }
        if let Some(file) = &fragment.proguard {
            let text = reader.text(&format!("android/{file}"))?;
            merged
                .proguard
                .push_str(&format!("# module {id}\n{}\n", text.trim_end()));
        }
        for notice in &common.licenses.notices {
            let text = reader.text(notice)?;
            merged.licenses.push(LicenseFile {
                module: id.clone(),
                path: notice.clone(),
                text,
            });
        }
        data_types.extend(common.disclosures.data_types.iter().cloned());
        data_types.extend(fragment.disclosures.data_types.iter().cloned());
        let mut identity = format!("{id}\n{}\n", common.version);
        for (path, hash) in &reader.files {
            identity.push_str(&format!("{path} {hash}\n"));
        }
        merged.modules.push(MergedModule {
            id: id.clone(),
            version: common.version,
            services: {
                let mut list = common.services.clone();
                list.sort();
                list
            },
            register: fragment.register.clone(),
            sha256: digest(identity.as_bytes()),
            files: reader.files,
        });
    }
    merged.gradle = coordinates
        .iter()
        .map(|(key, (_, version))| format!("{key}:{version}"))
        .collect();
    merged.gradle_plugins = plugins
        .into_iter()
        .map(|(id, (_, version))| (id, version))
        .collect();
    merged.manifest_application = entries.into_values().map(|(_, entry)| entry).collect();
    merged.permissions = permissions.into_iter().collect();
    merged.sources = sources
        .into_iter()
        .map(|(path, (_, bytes))| (path, bytes))
        .collect();
    merged.disclosures = data_types.into_iter().collect();
    let canonical = json!({
        "modules": merged.modules.iter().map(|m| json!({"id":m.id,"sha256":m.sha256})).collect::<Vec<_>>(),
        "gradle": merged.gradle, "gradle_plugins": merged.gradle_plugins,
        "manifest_application": merged.manifest_application, "permissions": merged.permissions,
        "proguard": merged.proguard,
        "sources": merged.sources.iter().map(|(p, b)| (p.clone(), digest(b))).collect::<BTreeMap<_, _>>(),
        "register": merged.modules.iter().map(|m| (m.id.clone(), m.register.clone())).collect::<BTreeMap<_, _>>(),
        "disclosures": merged.disclosures.iter().map(|d| json!([d.kind, d.purpose, d.linked, d.tracking])).collect::<Vec<_>>(),
        "licenses": merged.licenses.iter().map(|l| json!([l.module, l.path, digest(l.text.as_bytes())])).collect::<Vec<_>>(),
    });
    merged.sha256 = crate::store::json_digest(&canonical)?;
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `tests/fixtures/modules/tree`: two synthetic modules with made-up coordinates.
    fn tree() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../engine_cli/tests/fixtures/modules/tree")
    }
    struct Map(BTreeMap<(&'static str, &'static str), &'static str>);
    impl PlaceholderSource for Map {
        fn get(&self, module: &str, name: &str) -> Option<String> {
            self.0
                .iter()
                .find(|((m, n), _)| *m == module && *n == name)
                .map(|(_, v)| v.to_string())
        }
    }
    fn values() -> Map {
        Map(BTreeMap::from([(
            ("crash.alpha", "ALPHA_APP_ID"),
            "app-1234",
        )]))
    }
    fn both() -> Vec<String> {
        vec!["crash.alpha".into(), "analytics.beta".into()]
    }
    fn run(enabled: &[String]) -> Result<Merged, CliError> {
        merge(&tree(), ReleaseChannel::Internal, enabled, &[&values()])
    }

    /// Writes one throwaway module and merges it with the fixture tree's `analytics.beta`.
    fn with_module(files: &[(&str, &str)]) -> (tempfile::TempDir, Result<Merged, CliError>) {
        let dir = tempfile::tempdir().unwrap();
        for id in ["analytics.beta", "other.gamma"] {
            let source = tree().join(id);
            if source.is_dir() {
                for entry in walk(&source) {
                    let target = dir
                        .path()
                        .join(id)
                        .join(entry.strip_prefix(&source).unwrap());
                    fs::create_dir_all(target.parent().unwrap()).unwrap();
                    fs::copy(&entry, target).unwrap();
                }
            }
        }
        for (path, text) in files {
            let target = dir.path().join("other.gamma").join(path);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(target, text).unwrap();
        }
        let result = merge(
            dir.path(),
            ReleaseChannel::Internal,
            &["analytics.beta".into(), "other.gamma".into()],
            &[&values()],
        );
        (dir, result)
    }
    fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
        let mut found = Vec::new();
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.extend(walk(&path));
            } else {
                found.push(path);
            }
        }
        found
    }
    const GAMMA: &str = "format = \"engine.module@1\"\nid = \"other.gamma\"\nversion = 1\nhosts = [\"android\"]\nchannels = [\"internal\"]\n";
    fn code(files: &[(&str, &str)]) -> String {
        let mut all = vec![("module.toml", GAMMA)];
        all.extend_from_slice(files);
        with_module(&all).1.unwrap_err().code
    }

    #[test]
    fn fixture_merge_is_sorted_collapsed_and_golden() {
        let merged = run(&both()).unwrap();
        let shown = json!({
            "modules": merged.modules.iter().map(|m| json!({"id":m.id,"version":m.version,"services":m.services,"register":m.register,"files":m.files.keys().collect::<Vec<_>>()})).collect::<Vec<_>>(),
            "gradle": merged.gradle, "gradle_plugins": merged.gradle_plugins,
            "manifest_application": merged.manifest_application, "permissions": merged.permissions,
            "proguard": merged.proguard, "sources": merged.sources.keys().collect::<Vec<_>>(),
            "disclosures": merged.disclosures.iter().map(|d| json!([d.kind, d.purpose, d.linked, d.tracking])).collect::<Vec<_>>(),
            "licenses": merged.licenses.iter().map(|l| json!([l.module, l.path])).collect::<Vec<_>>(),
        });
        let path = tree().join("../merged.golden.json");
        let actual = serde_json::to_string_pretty(&shown).unwrap() + "\n";
        if std::env::var_os("ENGINE_UPDATE_GOLDEN").is_some() {
            fs::write(&path, &actual).unwrap();
        }
        assert_eq!(actual, fs::read_to_string(&path).unwrap());
        // The permission and the identical meta-data entry that both modules ask for collapse.
        assert_eq!(merged.permissions.len(), 2);
        assert_eq!(
            merged
                .manifest_application
                .iter()
                .filter(|e| e.contains("shared.flag"))
                .count(),
            1
        );
    }

    #[test]
    fn the_same_inputs_give_the_same_bytes_in_any_order() {
        let first = run(&both()).unwrap();
        let again = run(&both()).unwrap();
        let shuffled = run(&["analytics.beta".into(), "crash.alpha".into()]).unwrap();
        assert_eq!(first, again);
        assert_eq!(first, shuffled);
        assert!(first.sha256.len() == 64 && first.modules[0].id == "analytics.beta");
    }

    #[test]
    fn placeholders_resolve_or_fail_and_paths_stay_inside() {
        let merged = run(&both()).unwrap();
        assert!(
            merged
                .manifest_application
                .iter()
                .any(|e| e.contains("app-1234"))
        );
        // Gradle's own `${applicationId}` is not a placeholder of this merger.
        assert!(
            merged
                .manifest_application
                .iter()
                .any(|e| e.contains("${applicationId}"))
        );
        let none = merge(&tree(), ReleaseChannel::Internal, &both(), &[]).unwrap_err();
        assert_eq!(none.code, "placeholder_unresolved");
        assert_eq!(none.details["name"], "ALPHA_APP_ID");
        let secret = |text| code(&[("android/fragment.toml", text)]);
        assert_eq!(
            secret(
                "manifest_application = ['<meta-data android:name=\"x\" android:value=\"${API_TOKEN}\"/>']"
            ),
            "placeholder_secret"
        );
        assert_eq!(
            secret("manifest_application = ['@../module.toml']"),
            "module_path"
        );
        assert_eq!(secret("sources = ['../x.kt']"), "module_path");
        assert_eq!(secret("sources = ['src/*.kt']"), "module_path");
        assert_eq!(secret("proguard = '/etc/passwd'"), "module_path");
    }

    /// An element with children (a receiver and its intent filter) is merged as opaque text.
    #[test]
    fn a_receiver_with_an_intent_filter_merges_unchanged() {
        const RECEIVER: &str = "<receiver android:name=\"com.example.gamma.Wake\" android:exported=\"false\">\n    <intent-filter>\n        <action android:name=\"android.intent.action.BOOT_COMPLETED\" />\n    </intent-filter>\n</receiver>";
        let fragment = format!("manifest_application = ['''{RECEIVER}''']");
        let (_, merged) =
            with_module(&[("module.toml", GAMMA), ("android/fragment.toml", &fragment)]);
        let merged = merged.unwrap();
        assert!(merged.manifest_application.iter().any(|e| e == RECEIVER));
        let other = format!(
            "manifest_application = ['''{}''']",
            RECEIVER.replace("BOOT_COMPLETED", "TIME_SET")
        );
        // The same receiver name with another body, against a second module.
        let (dir, _) = with_module(&[("module.toml", GAMMA), ("android/fragment.toml", &fragment)]);
        let delta = dir.path().join("other.delta");
        fs::create_dir_all(delta.join("android")).unwrap();
        fs::write(
            delta.join("module.toml"),
            GAMMA.replace("other.gamma", "other.delta"),
        )
        .unwrap();
        fs::write(delta.join("android/fragment.toml"), other).unwrap();
        let error = merge(
            dir.path(),
            ReleaseChannel::Internal,
            &["other.delta".into(), "other.gamma".into()],
            &[&values()],
        )
        .unwrap_err();
        assert_eq!(error.code, "module_conflict");
    }

    #[test]
    fn a_module_on_the_wrong_channel_is_refused_not_dropped() {
        let error = merge(&tree(), ReleaseChannel::Lab, &both(), &[&values()]).unwrap_err();
        assert_eq!(error.code, "module_channel");
        assert!(error.details["module"].as_str().is_some());
    }

    #[test]
    fn each_conflict_kind_names_both_modules() {
        let fragment = |text| code(&[("android/fragment.toml", text)]);
        // beta pins the coordinate at 2.0.0 and registers beta.Module.
        assert_eq!(
            fragment("gradle = ['org.example.fixture:analytics-core:3.0.0']"),
            "module_conflict"
        );
        assert_eq!(
            fragment("gradle_plugins = [{ id = 'org.example.plugin', version = '9.9.9' }]"),
            "module_conflict"
        );
        assert_eq!(
            fragment(
                "manifest_application = ['<meta-data android:name=\"shared.flag\" android:value=\"other\"/>']"
            ),
            "module_conflict"
        );
        assert_eq!(
            fragment("register = 'com.example.beta.Module'"),
            "module_register_conflict"
        );
        assert_eq!(
            code(&[
                (
                    "android/fragment.toml",
                    "sources = ['src/main/kotlin/com/example/beta/Module.kt']"
                ),
                (
                    "android/src/main/kotlin/com/example/beta/Module.kt",
                    "different"
                ),
            ]),
            "module_conflict"
        );
        assert_eq!(
            fragment("config_files = ['google-services.json']"),
            "module_key_unsupported"
        );
        assert_eq!(fragment("gradle = ['org.example:x:+']"), "module_invalid");
        let service = code(&[
            ("module.toml", &format!("{GAMMA}services = ['analytics']\n")),
            ("android/fragment.toml", ""),
        ]);
        assert_eq!(service, "module_service_conflict");
        let (_, same) = with_module(&[
            ("module.toml", GAMMA),
            (
                "android/fragment.toml",
                "gradle = ['org.example.fixture:analytics-core:2.0.0']\nregister = 'com.example.gamma.Module'\n",
            ),
        ]);
        assert!(same.is_ok(), "identical duplicates collapse");
    }
}
