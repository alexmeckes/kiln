//! `release/release.toml` (`engine.release@1`) and `release/history.json`
//! (`engine.release-history@1`): the game-owned release identity, the enabled host
//! modules and the freeze rules, all checked before any process starts.
use super::{ExportOptions, Orientation, ReleaseChannel, RestoreOption};
use crate::{CliError, store::read_bounded};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

pub(crate) const RELEASE_PATH: &str = "release/release.toml";
pub(crate) const HISTORY_PATH: &str = "release/history.json";
const FORMAT: &str = "engine.release@1";
const HISTORY_FORMAT: &str = "engine.release-history@1";
const CHANNELS: [&str; 4] = ["lab", "panel", "internal", "store"];

fn invalid(message: impl Into<String>, details: Value) -> CliError {
    CliError::new("release_invalid", message, details)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct App {
    pub id: String,
    pub name: String,
    pub marketing_version: Option<String>,
    pub orientation: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)] // Parsed and validated only; REL-6 and REL-7 read the rest.
pub(crate) struct Android {
    pub min_sdk: Option<u32>,
    pub target_sdk: Option<u32>,
    pub category: Option<String>,
    pub abis: Option<Vec<String>>,
    pub backup: Option<Backup>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Backup {
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AndroidAdaptive {
    pub foreground: String,
    pub background: String,
    pub monochrome: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Splash {
    pub background: String,
    pub image: Option<String>,
}

/// `[art]`: `icon` is a path; the adaptive icon and splash are tables.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)] // `icon` is validated only; the Play listing icon is the developer's upload.
pub(crate) struct Art {
    pub icon: Option<String>,
    pub android_adaptive: Option<AndroidAdaptive>,
    pub splash: Option<Splash>,
}

impl Art {
    /// Every value that names a project file (colours are not paths), keyed for error details.
    fn paths(&self) -> Vec<(&'static str, &str)> {
        let mut out = Vec::new();
        if let Some(icon) = &self.icon {
            out.push(("icon", icon.as_str()));
        }
        if let Some(a) = &self.android_adaptive {
            out.push(("android_adaptive.foreground", a.foreground.as_str()));
            if let Some(m) = &a.monochrome {
                out.push(("android_adaptive.monochrome", m.as_str()));
            }
        }
        if let Some(image) = self.splash.as_ref().and_then(|s| s.image.as_ref()) {
            out.push(("splash.image", image.as_str()));
        }
        out
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)] // Parsed and validated only; REL-5, REL-6 and REL-7 read the rest.
pub(crate) struct Ios {
    pub device_family: Option<Vec<String>>,
    pub minimum_os: Option<String>,
    pub required_device_capabilities: Option<Vec<String>>,
    pub encryption_exempt: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Channel {
    pub signing: Option<String>,
    pub lab: Option<bool>,
}

/// The file as written. `[modules]` is `enabled` plus one table per module, which serde cannot
/// express beside `deny_unknown_fields`, so it is read by hand in `Release::parse`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: Option<String>,
    app: App,
    ios: Option<Ios>,
    android: Option<Android>,
    #[serde(default)]
    art: Art,
    #[serde(default)]
    modules: toml::Table,
    /// One table per channel plus the string `restore`, read by hand in `Release::parse`.
    #[serde(default)]
    channels: toml::Table,
}

#[derive(Debug)]
pub(crate) struct Release {
    pub app: App,
    pub ios: Option<Ios>,
    pub android: Option<Android>,
    art: Art,
    channels: BTreeMap<String, Channel>,
    /// `[channels] restore`: `exact_then_progress` (default) or `progress_only`.
    pub restore: Option<String>,
    /// `[modules] enabled`, one list for every channel.
    pub enabled: Vec<String>,
    /// `[modules."<id>"]` placeholder values.
    pub module_tables: BTreeMap<String, BTreeMap<String, String>>,
}

/// A name with a `key`, `token`, `password`, `p8` or `keystore` segment must not appear in a
/// committed file or resolve from a binding (spikes.md section 5, rule 3).
pub(crate) fn secret_name(name: &str) -> bool {
    name.to_ascii_lowercase()
        .split(['_', '-', '.'])
        .any(|part| matches!(part, "key" | "token" | "password" | "p8" | "keystore"))
}

fn secret_keys(value: &toml::Value, path: &mut Vec<String>, found: &mut Vec<String>) {
    if let toml::Value::Table(table) = value {
        for (key, inner) in table {
            path.push(key.clone());
            if secret_name(key) {
                found.push(path.join("."));
            }
            secret_keys(inner, path, found);
            path.pop();
        }
    }
}

fn numeric_parts(version: &str) -> bool {
    let parts: Vec<_> = version.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit()))
}

impl Release {
    pub(crate) fn parse(text: &str) -> Result<Self, CliError> {
        let value: toml::Value = toml::from_str(text)
            .map_err(|e| invalid(format!("Invalid release.toml: {e}"), json!({})))?;
        let mut found = Vec::new();
        secret_keys(&value, &mut Vec::new(), &mut found);
        if !found.is_empty() {
            return Err(invalid(
                "release.toml names a secret-looking key; secrets come from the environment",
                json!({"keys":found}),
            ));
        }
        let file: File = value
            .try_into()
            .map_err(|e| invalid(format!("Invalid release.toml: {e}"), json!({})))?;
        if file.format.as_deref().is_some_and(|f| f != FORMAT) {
            return Err(invalid(
                "release.toml format must be engine.release@1",
                json!({"format":file.format}),
            ));
        }
        let mut channels = BTreeMap::new();
        let mut restore = None;
        for (key, value) in file.channels {
            if key == "restore" {
                match value.as_str() {
                    Some(r @ ("exact_then_progress" | "progress_only")) => {
                        restore = Some(r.to_string());
                    }
                    _ => {
                        return Err(invalid(
                            "channels.restore is exact_then_progress or progress_only",
                            json!({"restore":value.to_string()}),
                        ));
                    }
                }
                continue;
            }
            let channel: Channel = value.try_into().map_err(|e| {
                invalid(
                    format!("Invalid release.toml: channels.{key}: {e}"),
                    json!({"channel":key}),
                )
            })?;
            channels.insert(key, channel);
        }
        let mut enabled = Vec::new();
        let mut module_tables = BTreeMap::new();
        for (key, value) in file.modules {
            let bad = |what: &str| invalid(format!("[modules] {what}"), json!({"key":key}));
            match (key.as_str(), value) {
                ("enabled", toml::Value::Array(items)) => {
                    for item in items {
                        enabled.push(
                            item.as_str()
                                .ok_or_else(|| bad("enabled lists module ids"))?
                                .to_string(),
                        );
                    }
                }
                (_, toml::Value::Table(table)) if key != "enabled" => {
                    let mut values = BTreeMap::new();
                    for (name, value) in table {
                        let text = value
                            .as_str()
                            .ok_or_else(|| bad("module tables hold string values"))?;
                        values.insert(name, text.to_string());
                    }
                    module_tables.insert(key, values);
                }
                _ => return Err(bad("holds `enabled` and one table per module")),
            }
        }
        Ok(Self {
            app: file.app,
            ios: file.ios,
            android: file.android,
            art: file.art,
            channels,
            restore,
            enabled,
            module_tables,
        })
    }

    /// The Android pins `versions.toml` fixes; `min_sdk` may rise, the rest may not differ.
    pub(crate) fn validate(
        &self,
        channel: ReleaseChannel,
        min_sdk_pin: u32,
        target_sdk_pin: u32,
        project: &Path,
    ) -> Result<(), CliError> {
        if !numeric_parts(self.app.marketing_version.as_deref().unwrap_or("0.1.0")) {
            return Err(invalid(
                "app.marketing_version needs three numeric parts",
                json!({"marketing_version":self.app.marketing_version}),
            ));
        }
        if !matches!(
            self.app.orientation.as_deref(),
            None | Some("portrait" | "landscape" | "any")
        ) {
            return Err(invalid(
                "app.orientation is portrait, landscape or any",
                json!({"orientation":self.app.orientation}),
            ));
        }
        if let Some(android) = &self.android {
            let unsupported = |key: &str, pin: Value| {
                CliError::new(
                    "release_unsupported",
                    format!("android.{key} is not supported by this engine build"),
                    json!({"key":format!("android.{key}"),"pin":pin}),
                )
            };
            if android.min_sdk.is_some_and(|v| v < min_sdk_pin) {
                return Err(unsupported("min_sdk", json!(min_sdk_pin)));
            }
            if android.target_sdk.is_some_and(|v| v != target_sdk_pin) {
                return Err(unsupported("target_sdk", json!(target_sdk_pin)));
            }
            if android.category.as_deref().is_some_and(|c| c != "game") {
                return Err(unsupported("category", json!("game")));
            }
            if android.abis.as_ref().is_some_and(|a| a != &["arm64-v8a"]) {
                return Err(unsupported("abis", json!(["arm64-v8a"])));
            }
            if let Some(backup) = &android.backup {
                for (key, list) in [("include", &backup.include), ("exclude", &backup.exclude)] {
                    if let Some(entry) = list.iter().find(|entry| {
                        entry.is_empty()
                            || !entry
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                    }) {
                        return Err(invalid(
                            "android.backup entries are one directory name under files/",
                            json!({"key":format!("android.backup.{key}"),"entry":entry}),
                        ));
                    }
                }
            }
        }
        if let Some(ios) = &self.ios {
            let family_ok = ios.device_family.as_ref().is_none_or(|family| {
                family
                    .iter()
                    .all(|f| matches!(f.as_str(), "iphone" | "ipad"))
            });
            let os_ok = ios.minimum_os.as_ref().is_none_or(|os| {
                !os.is_empty() && os.split('.').all(|p| p.bytes().all(|b| b.is_ascii_digit()))
            });
            if !family_ok || !os_ok {
                return Err(invalid(
                    "ios.device_family is iphone/ipad and ios.minimum_os is numeric",
                    json!({}),
                ));
            }
        }
        let root = fs::canonicalize(project).map_err(|e| CliError::io(project, e))?;
        for (name, path) in self.art.paths() {
            let inside = !Path::new(path).is_absolute()
                && fs::canonicalize(root.join(path)).is_ok_and(|p| p.starts_with(&root));
            if !inside {
                return Err(invalid(
                    "art paths must exist inside the project",
                    json!({"art":name,"path":path}),
                ));
            }
        }
        for (name, entry) in &self.channels {
            let is_lab = name == "lab";
            if entry.lab.is_some_and(|lab| lab != is_lab) {
                return Err(CliError::new(
                    "lab_channel_mismatch",
                    "channels.<name>.lab must be true on the lab channel and false elsewhere",
                    json!({"channel":name,"lab":entry.lab}),
                ));
            }
            if let Some(signing) = &entry.signing {
                let ok = if is_lab {
                    signing == "development"
                } else {
                    matches!(signing.as_str(), "upload" | "store")
                };
                if !ok {
                    return Err(invalid(
                        "channels.<name>.signing is development on lab and upload or store elsewhere",
                        json!({"key":format!("channels.{name}.signing"),"signing":signing}),
                    ));
                }
            }
        }
        if let Some(name) = self
            .channels
            .keys()
            .find(|k| !CHANNELS.contains(&k.as_str()))
        {
            return Err(invalid("Unknown release channel", json!({"channel":name})));
        }
        if !self.channels.contains_key(channel.name()) {
            return Err(invalid(
                "release.toml has no [channels] entry for the export channel",
                json!({"channel":channel.name()}),
            ));
        }
        Ok(())
    }

    /// `[art]`, read by the icon and splash writers after `validate`.
    pub(crate) fn art(&self) -> &Art {
        &self.art
    }

    /// `[android].backup`.
    pub(crate) fn backup(&self) -> Option<&Backup> {
        self.android.as_ref().and_then(|a| a.backup.as_ref())
    }

    /// The effective `minSdk`: the pin, or the higher value `release.toml` asks for.
    pub(crate) fn min_sdk(&self) -> Option<u32> {
        self.android.as_ref().and_then(|a| a.min_sdk)
    }

    /// Identity comes from the file; a flag that disagrees with it is refused (R: no new flags).
    pub(crate) fn apply_identity(&self, options: &mut ExportOptions) -> Result<(), CliError> {
        let conflict = |what: &str, flag: &dyn std::fmt::Debug, file: &dyn std::fmt::Debug| {
            CliError::new(
                "release_identity_conflict",
                format!("--{what} disagrees with release/release.toml"),
                json!({"field":what,"flag":format!("{flag:?}"),"release":format!("{file:?}")}),
            )
        };
        let set = |what: &str, flag: &mut Option<String>, file: &Option<String>| match (
            flag.as_ref(),
            file,
        ) {
            (Some(f), Some(r)) if f != r => Err(conflict(what, f, r)),
            (None, Some(r)) => {
                *flag = Some(r.clone());
                Ok(())
            }
            _ => Ok(()),
        };
        set("app-id", &mut options.app_id, &Some(self.app.id.clone()))?;
        set(
            "app-name",
            &mut options.app_name,
            &Some(self.app.name.clone()),
        )?;
        set(
            "app-version",
            &mut options.app_version,
            &self.app.marketing_version,
        )?;
        let file = match self.app.orientation.as_deref() {
            Some("portrait") => Some(Some(Orientation::Portrait)),
            Some("landscape") => Some(Some(Orientation::Landscape)),
            Some("any") => Some(None),
            _ => None,
        };
        match (options.orientation, file) {
            (Some(flag), Some(file)) if Some(flag) != file => {
                return Err(conflict("orientation", &flag, &file));
            }
            (None, Some(file)) => options.orientation = file,
            _ => {}
        }
        if options.icon.is_some() && self.art.android_adaptive.is_some() {
            return Err(conflict("icon", &options.icon, &"art.android_adaptive"));
        }
        let restore = self.restore.as_deref().map(|r| match r {
            "progress_only" => RestoreOption::ProgressOnly,
            _ => RestoreOption::Exact,
        });
        match (options.restore, restore) {
            (Some(flag), Some(file)) if flag != file => {
                return Err(conflict("restore", &flag, &file));
            }
            (None, Some(file)) => options.restore = Some(file),
            _ => {}
        }
        Ok(())
    }
}

/// `release/release.toml` of `project`, when the game has one.
pub(crate) fn load(project: &Path) -> Result<Option<(Release, Vec<u8>)>, CliError> {
    let path = project.join(RELEASE_PATH);
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = read_bounded(&path, 256 * 1024)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| invalid("release.toml is not UTF-8", json!({"path":path})))?;
    Ok(Some((Release::parse(text)?, bytes)))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)] // Parsed and validated only; REL-5, REL-6 and REL-7 read the rest.
pub(crate) struct Build {
    pub store: String,
    pub channel: String,
    pub app_id: String,
    pub version: String,
    pub submitted: String,
    pub device_family: Option<Vec<String>>,
    pub required_device_capabilities: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct History {
    pub format: String,
    pub builds: Vec<Build>,
}

pub(crate) fn load_history(project: &Path) -> Result<Option<History>, CliError> {
    let path = project.join(HISTORY_PATH);
    if !path.is_file() {
        return Ok(None);
    }
    let history: History = serde_json::from_slice(&read_bounded(&path, 4 * 1024 * 1024)?)
        .map_err(|e| invalid(format!("Invalid history.json: {e}"), json!({"path":path})))?;
    if history.format != HISTORY_FORMAT
        || history
            .builds
            .iter()
            .any(|b| !matches!(b.store.as_str(), "play" | "app_store"))
    {
        return Err(invalid(
            "history.json needs format engine.release-history@1 and store play or app_store",
            json!({"path":path}),
        ));
    }
    Ok(Some(history))
}

/// Any entry freezes `app.id`; an `app_store` entry also freezes the device capabilities and
/// forbids removing a device family.
pub(crate) fn check_frozen(release: &Release, history: &History) -> Result<(), CliError> {
    let frozen = |field: &str, was: Value, now: Value| {
        CliError::new(
            "release_frozen_field",
            format!("{field} is frozen by a submitted build"),
            json!({"field":field,"submitted":was,"release":now}),
        )
    };
    for build in &history.builds {
        if build.app_id != release.app.id {
            return Err(frozen("app.id", json!(build.app_id), json!(release.app.id)));
        }
        if build.store != "app_store" {
            continue;
        }
        let ios = release.ios.as_ref();
        if let Some(was) = &build.required_device_capabilities {
            let now = ios.and_then(|i| i.required_device_capabilities.as_deref());
            fn sorted(list: &[String]) -> BTreeSet<&String> {
                list.iter().collect()
            }
            if now.map(sorted) != Some(sorted(was)) {
                return Err(frozen(
                    "ios.required_device_capabilities",
                    json!(was),
                    json!(now),
                ));
            }
        }
        if let Some(was) = &build.device_family {
            let now = ios.and_then(|i| i.device_family.as_deref()).unwrap_or(&[]);
            if was.iter().any(|f| !now.contains(f)) {
                return Err(frozen("ios.device_family", json!(was), json!(now)));
            }
        }
    }
    Ok(())
}

/// The JSON Schemas `engine schema` publishes for the three release-side formats.
pub(crate) fn schemas() -> Value {
    static SCHEMAS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    SCHEMAS
        .get_or_init(|| {
            let strings = json!({"type":"array","items":{"type":"string"}});
            let data_type = json!({"type":"object","additionalProperties":false,
                "required":["type","purpose","linked","tracking"],
                "properties":{"type":{"type":"string"},"purpose":strings,"linked":{"type":"boolean"},"tracking":{"type":"string"}}});
            json!({
                "engine.release@1":{"type":"object","additionalProperties":false,"required":["app"],"properties":{
                    "format":{"const":FORMAT},
                    "app":{"type":"object","additionalProperties":false,"required":["id","name"],"properties":{
                        "id":{"type":"string"},"name":{"type":"string"},
                        "marketing_version":{"type":"string","pattern":"^[0-9]+\\.[0-9]+\\.[0-9]+$"},
                        "orientation":{"enum":["portrait","landscape","any"]}}},
                    "android":{"type":"object","additionalProperties":false,"properties":{
                        "min_sdk":{"type":"integer"},"target_sdk":{"type":"integer"},"category":{"const":"game"},
                        "abis":{"const":["arm64-v8a"]},
                        "backup":{"type":"object","additionalProperties":false,"properties":{"include":strings,"exclude":strings}}}},
                    "ios":{"type":"object","additionalProperties":false,"properties":{
                        "device_family":strings,"minimum_os":{"type":"string"},
                        "required_device_capabilities":strings,"encryption_exempt":{"type":"boolean"}}},
                    "art":{"type":"object","additionalProperties":false,"properties":{
                        "icon":{"type":"string"},
                        "android_adaptive":{"type":"object","additionalProperties":false,"required":["foreground","background"],"properties":{
                            "foreground":{"type":"string"},"background":{"type":"string"},"monochrome":{"type":"string"}}},
                        "splash":{"type":"object","additionalProperties":false,"required":["background"],"properties":{
                            "background":{"type":"string"},"image":{"type":"string"}}}}},
                    "modules":{"type":"object","properties":{"enabled":strings},"additionalProperties":{"type":"object","additionalProperties":{"type":"string"}}},
                    "channels":{"type":"object","properties":{"restore":{"enum":["exact_then_progress","progress_only"]}},
                        "propertyNames":{"enum":["lab","panel","internal","store","restore"]},
                        "additionalProperties":{"type":"object","additionalProperties":false,
                        "properties":{"signing":{"type":"string"},"lab":{"type":"boolean"}}}}}},
                "engine.module@1":{"type":"object","additionalProperties":false,"required":["format","id","version","hosts","channels"],"properties":{
                    "format":{"const":"engine.module@1"},"id":{"type":"string","pattern":"^[a-z][a-z0-9_]*(\\.[a-z][a-z0-9_]*)*$","maxLength":64},
                    "version":{"type":"integer"},"hosts":strings,"channels":strings,"services":strings,
                    "disclosures":{"type":"object","properties":{"data_types":{"type":"array","items":data_type}}},
                    "licenses":{"type":"object","properties":{"notices":strings}}}},
                "engine.declared-disclosures@1":{"type":"object","additionalProperties":false,
                    "required":["format","date","data_types","ads","account_deletion"],"properties":{
                    "format":{"const":"engine.declared-disclosures@1"},"date":{"type":"string"},
                    "data_types":{"type":"array","items":data_type},
                    "ads":{"type":"boolean"},"account_deletion":{"type":"boolean"},"notes":{"type":"string"}}},
            })
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    pub(crate) const FIXTURE: &str = "[app]\nid = \"com.engine.mobilefixture\"\nname = \"Mobile Fixture\"\norientation = \"portrait\"\n[channels]\nlab = {}\ninternal = { signing = \"upload\" }\n[modules]\nenabled = [\"lab.overlay_proxy\"]\n[modules.\"lab.overlay_proxy\"]\nSHOWS = \"3\"\n";

    fn fixture_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    /// The example block of docs/architecture/release-pipeline.md 'Release manifest' is the contract: it
    /// parses (its art paths need not exist for `parse`; unknown modules fail later, in merge).
    #[test]
    fn the_documented_example_parses() {
        let doc = include_str!("../../../../docs/architecture/release-pipeline.md");
        let section = doc.split("## Release manifest").nth(1).unwrap();
        let block = section
            .split("```toml\n")
            .nth(1)
            .unwrap()
            .split("```")
            .next()
            .unwrap();
        let release = Release::parse(block).unwrap();
        let backup = release.android.as_ref().unwrap().backup.as_ref().unwrap();
        assert_eq!(
            (backup.include.as_slice(), backup.exclude.as_slice()),
            (&["saves".to_string()][..], &["content".to_string()][..])
        );
        assert_eq!(release.art.paths().len(), 4);
        assert_eq!(release.enabled.len(), 6);
        let with_restore = format!("{block}restore = \"progress_only\"\n");
        assert_eq!(
            Release::parse(&with_restore).unwrap().restore.as_deref(),
            Some("progress_only")
        );
        assert!(Release::parse(&format!("{block}restore = true\n")).is_err());
    }

    #[test]
    fn a_valid_file_parses_and_validates() {
        let release = Release::parse(FIXTURE).unwrap();
        assert_eq!(release.enabled, ["lab.overlay_proxy"]);
        assert_eq!(release.module_tables["lab.overlay_proxy"]["SHOWS"], "3");
        let dir = fixture_dir();
        release
            .validate(ReleaseChannel::Lab, 26, 36, dir.path())
            .unwrap();
        // internal is listed too; store is not.
        release
            .validate(ReleaseChannel::Internal, 26, 36, dir.path())
            .unwrap();
        let missing = release
            .validate(ReleaseChannel::Store, 26, 36, dir.path())
            .unwrap_err();
        assert_eq!(missing.code, "release_invalid");
    }

    /// The proof fixtures of the release manifest parse, validate and carry the pinned identity.
    #[test]
    fn the_proof_fixtures_are_valid() {
        let dir = fixture_dir();
        let lab = Release::parse(include_str!(
            "../../tests/fixtures/modules/release-lab-overlay.toml"
        ))
        .unwrap();
        lab.validate(ReleaseChannel::Lab, 26, 36, dir.path())
            .unwrap();
        lab.validate(ReleaseChannel::Internal, 26, 36, dir.path())
            .unwrap();
        assert_eq!(lab.enabled, ["lab.overlay_proxy"]);
        let internal = Release::parse(include_str!(
            "../../tests/fixtures/modules/release-internal.toml"
        ))
        .unwrap();
        internal
            .validate(ReleaseChannel::Internal, 26, 36, dir.path())
            .unwrap();
        assert!(internal.enabled.is_empty());
        for release in [&lab, &internal] {
            assert_eq!(
                (release.app.id.as_str(), release.app.name.as_str()),
                ("com.engine.mobilefixture", "Mobile Fixture")
            );
            assert_eq!(release.app.orientation.as_deref(), Some("portrait"));
        }
        let declared = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/modules/declared-empty.json");
        super::super::disclosures::parse(&fs::read(declared).unwrap()).unwrap();
    }

    fn android_v1() -> (PathBuf, &'static str) {
        (
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/android_v1"),
            include_str!("../../tests/fixtures/android_v1/release.toml"),
        )
    }

    /// The channel entries, backup directories and the identity mappings are refused
    /// before any process starts.
    #[test]
    fn release_toml_channels_backup_and_identity_are_checked() {
        let (root, text) = android_v1();
        let release = Release::parse(text).unwrap();
        for channel in [
            ReleaseChannel::Lab,
            ReleaseChannel::Panel,
            ReleaseChannel::Store,
        ] {
            release.validate(channel, 26, 36, &root).unwrap();
        }
        assert_eq!(release.backup().unwrap().include, ["saves"]);
        let code = |text: &str| {
            Release::parse(text)
                .unwrap()
                .validate(ReleaseChannel::Store, 26, 36, &root)
                .unwrap_err()
                .code
        };
        let bad_lab = include_str!("../../tests/fixtures/android_v1/release-badlab.toml");
        assert_eq!(code(bad_lab), "lab_channel_mismatch");
        let development = text.replace(
            "store = { signing = \"store\"",
            "store = { signing = \"development\"",
        );
        assert_eq!(code(&development), "release_invalid");
        let upload_on_lab = text.replace("signing = \"development\"", "signing = \"upload\"");
        assert_eq!(code(&upload_on_lab), "release_invalid");
        let escaping = text.replace("include = [\"saves\"]", "include = [\"../x\"]");
        assert_eq!(code(&escaping), "release_invalid");

        // --icon beside [art].android_adaptive, and a --restore that disagrees with the file.
        let conflict = |options: &mut ExportOptions, release: &Release| {
            release.apply_identity(options).unwrap_err()
        };
        let mut options = ExportOptions {
            icon: Some("icons".into()),
            ..ExportOptions::default()
        };
        let refused = conflict(&mut options, &release);
        assert_eq!(refused.code, "release_identity_conflict");
        assert_eq!(refused.details["field"], "icon");
        let progress = Release::parse(&format!("{text}restore = \"progress_only\"\n")).unwrap();
        let mut options = ExportOptions {
            restore: Some(RestoreOption::Exact),
            ..ExportOptions::default()
        };
        let refused = conflict(&mut options, &progress);
        assert_eq!(refused.details["field"], "restore");
        // The file fills an unset flag, and an agreeing flag passes.
        let mut options = ExportOptions::default();
        progress.apply_identity(&mut options).unwrap();
        assert_eq!(options.restore, Some(RestoreOption::ProgressOnly));
        assert_eq!(options.icon, None);
        progress.apply_identity(&mut options).unwrap();
    }

    #[test]
    fn unknown_secret_and_malformed_values_are_refused() {
        let with = |extra: &str| Release::parse(&format!("{FIXTURE}{extra}"));
        assert!(with("[android]\nunknown = 1\n").is_err());
        let secret = with("[android]\nmin_sdk = 26\n[modules.\"x.y\"]\nAPI_KEY = \"a\"\n");
        assert!(secret.unwrap_err().message.contains("secret"));
        assert!(Release::parse(&FIXTURE.replace("[app]", "[app]\nkeystore = \"x\"")).is_err());
        let dir = fixture_dir();
        let bad_version = Release::parse(
            &FIXTURE.replace("orientation", "marketing_version = \"1.0\"\norientation"),
        )
        .unwrap();
        assert!(
            bad_version
                .validate(ReleaseChannel::Lab, 26, 36, dir.path())
                .is_err()
        );
        let bad_orientation =
            Release::parse(&FIXTURE.replace("\"portrait\"", "\"sideways\"")).unwrap();
        assert!(
            bad_orientation
                .validate(ReleaseChannel::Lab, 26, 36, dir.path())
                .is_err()
        );
    }

    #[test]
    fn android_keys_must_match_the_pins() {
        let dir = fixture_dir();
        let check = |extra: &str| {
            Release::parse(&format!("{FIXTURE}[android]\n{extra}\n"))
                .unwrap()
                .validate(ReleaseChannel::Lab, 26, 36, dir.path())
        };
        assert!(
            check("min_sdk = 28\ntarget_sdk = 36\ncategory = \"game\"\nabis = [\"arm64-v8a\"]")
                .is_ok()
        );
        for bad in [
            "min_sdk = 24",
            "target_sdk = 35",
            "category = \"tools\"",
            "abis = [\"x86_64\"]",
        ] {
            let error = check(bad).unwrap_err();
            assert_eq!(error.code, "release_unsupported", "{bad}");
            assert!(
                error.details["key"]
                    .as_str()
                    .unwrap()
                    .starts_with("android.")
            );
        }
    }

    #[test]
    fn identity_comes_from_the_file_and_a_flag_may_not_disagree() {
        let release = Release::parse(FIXTURE).unwrap();
        let mut options = ExportOptions::default();
        release.apply_identity(&mut options).unwrap();
        assert_eq!(options.app_id.as_deref(), Some("com.engine.mobilefixture"));
        assert_eq!(options.app_name.as_deref(), Some("Mobile Fixture"));
        assert_eq!(options.orientation, Some(Orientation::Portrait));
        options.app_id = Some("com.other.game".into());
        assert_eq!(
            release.apply_identity(&mut options).unwrap_err().code,
            "release_identity_conflict"
        );
        let mut flag = ExportOptions {
            orientation: Some(Orientation::Landscape),
            ..Default::default()
        };
        assert_eq!(
            release.apply_identity(&mut flag).unwrap_err().code,
            "release_identity_conflict"
        );
    }

    fn history(extra: &str) -> History {
        let text = format!(
            r#"{{"format":"engine.release-history@1","builds":[{{"store":"app_store","channel":"store","app_id":"com.engine.mobilefixture","version":"1.0.0","submitted":"2026-12-01"{extra}}}]}}"#
        );
        serde_json::from_str(&text).unwrap()
    }

    #[test]
    fn frozen_fields_fail_before_any_process() {
        let release = Release::parse(&format!(
            "{FIXTURE}[ios]\ndevice_family = [\"iphone\"]\nrequired_device_capabilities = [\"arm64\"]\n"
        ))
        .unwrap();
        assert!(check_frozen(&release, &history("")).is_ok());
        let matching =
            history(r#","device_family":["iphone"],"required_device_capabilities":["arm64"]"#);
        assert!(check_frozen(&release, &matching).is_ok());
        for (extra, field) in [
            (r#","device_family":["iphone","ipad"]"#, "ios.device_family"),
            (
                r#","required_device_capabilities":["metal"]"#,
                "ios.required_device_capabilities",
            ),
        ] {
            let error = check_frozen(&release, &history(extra)).unwrap_err();
            assert_eq!(
                (error.code.as_str(), error.details["field"].as_str()),
                ("release_frozen_field", Some(field))
            );
        }
        let renamed =
            Release::parse(&FIXTURE.replace("com.engine.mobilefixture", "com.engine.renamed"))
                .unwrap();
        let error = check_frozen(&renamed, &history("")).unwrap_err();
        assert_eq!(error.details["field"], "app.id");
        // A Play entry freezes the id alone.
        let play = serde_json::from_str::<History>(
            r#"{"format":"engine.release-history@1","builds":[{"store":"play","channel":"internal","app_id":"com.engine.mobilefixture","version":"1.0.0","submitted":"2026-12-01","device_family":["ipad"]}]}"#,
        )
        .unwrap();
        assert!(check_frozen(&release, &play).is_ok());
    }
}
