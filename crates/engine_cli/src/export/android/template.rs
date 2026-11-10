//! Renders `hosts/native-android` into a Gradle project.
//!
//! Template files ending in `.tmpl` have `{{name}}` placeholders replaced and
//! `{{#if name}}` .. `{{/if}}` blocks kept only when the named value is non-empty
//! (each marker alone on its line); every other file is copied byte for byte.
//! Rendering is a pure function of the template and the parameters.
use super::super::{ReleaseChannel, digest};
use crate::CliError;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// Files that document the template and do not belong in a rendered project.
const NOT_RENDERED: [&str; 2] = ["README.md", "versions.toml"];

fn error(message: impl Into<String>, details: serde_json::Value) -> CliError {
    CliError::new("android_template", message, details)
}

/// Pins of `hosts/native-android/versions.toml`.
#[derive(Clone, Debug, serde::Deserialize)]
pub(super) struct Versions {
    pub gradle: String,
    pub agp: String,
    pub compile_sdk: u32,
    pub target_sdk: u32,
    pub min_sdk: u32,
    pub build_tools: String,
    pub ndk: String,
    pub jdk: String,
}

/// The template parameters of one export.
#[derive(Clone, Debug)]
pub(super) struct Params {
    pub app_id: String,
    pub app_name: String,
    pub marketing_version: String,
    /// Android `versionCode`.
    pub build: u64,
    pub channel: ReleaseChannel,
    /// `portrait` or `landscape` locks the activity (the engine keeps no default,
    /// EI-012); unset renders neither the attribute nor the large-screen property.
    pub orientation: Option<String>,
    /// The export adds an `ic_launcher` adaptive icon to `res`.
    pub icon: bool,
}

pub(super) struct RenderedFile {
    pub bytes: Vec<u8>,
    pub executable: bool,
}

pub(super) struct Rendered {
    pub versions: Versions,
    /// Relative path to content, sorted.
    pub files: BTreeMap<PathBuf, RenderedFile>,
    /// Digest of the unrendered template, recorded as `template.sha256`.
    pub template_sha256: String,
}

/// A value placed in a Gradle script or manifest must not be able to leave its literal.
fn plain(key: &str, value: &str) -> Result<(), CliError> {
    if value.is_empty()
        || value.chars().any(|c| {
            c.is_control() || matches!(c, '\'' | '"' | '<' | '>' | '&' | '\\' | '{' | '}' | '$')
        })
    {
        return Err(error(
            "Template parameter contains a character that is not allowed in a build script",
            json!({"parameter":key}),
        ));
    }
    Ok(())
}

fn variables(
    params: &Params,
    versions: &Versions,
) -> Result<BTreeMap<&'static str, String>, CliError> {
    let lab = params.channel == ReleaseChannel::Lab;
    if !lab && params.channel != ReleaseChannel::Internal {
        return Err(error(
            "Template packages serve the lab and internal channels",
            json!({"channel":params.channel}),
        ));
    }
    let mut vars = BTreeMap::new();
    for (key, value) in [
        ("app_id", params.app_id.clone()),
        ("app_name", params.app_name.clone()),
        ("version_name", params.marketing_version.clone()),
        ("version_code", params.build.to_string()),
        ("agp", versions.agp.clone()),
        ("gradle", versions.gradle.clone()),
        ("compile_sdk", versions.compile_sdk.to_string()),
        ("target_sdk", versions.target_sdk.to_string()),
        ("min_sdk", versions.min_sdk.to_string()),
        ("build_tools", versions.build_tools.clone()),
        ("ndk", versions.ndk.clone()),
    ] {
        plain(key, &value)?;
        vars.insert(key, value);
    }
    vars.insert("lab", if lab { "1" } else { "" }.into());
    vars.insert("internal", if lab { "" } else { "1" }.into());
    let orientation = params.orientation.as_deref().unwrap_or_default();
    if !["", "portrait", "landscape"].contains(&orientation) {
        return Err(error(
            "Unsupported orientation",
            json!({"orientation":orientation}),
        ));
    }
    vars.insert("orientation", orientation.into());
    vars.insert("icon", if params.icon { "1" } else { "" }.into());
    // Host modules arrive with the fragment merger; v0 starts none.
    vars.insert("modules", String::new());
    Ok(vars)
}

fn render_text(
    name: &str,
    text: &str,
    vars: &BTreeMap<&'static str, String>,
) -> Result<String, CliError> {
    let lookup = |key: &str| {
        vars.get(key.trim()).ok_or_else(|| {
            error(
                "Template names an unknown parameter",
                json!({"file":name,"parameter":key}),
            )
        })
    };
    let mut out = String::with_capacity(text.len());
    let mut open: Option<bool> = None;
    for line in text.split_inclusive('\n') {
        let marker = line.trim();
        if let Some(key) = marker
            .strip_prefix("{{#if ")
            .and_then(|rest| rest.strip_suffix("}}"))
        {
            if open.is_some() {
                return Err(error("Nested template conditions", json!({"file":name})));
            }
            open = Some(!lookup(key)?.is_empty());
            continue;
        }
        if marker == "{{/if}}" {
            open.take()
                .ok_or_else(|| error("Unmatched template condition end", json!({"file":name})))?;
            continue;
        }
        if open == Some(false) {
            continue;
        }
        let mut rest = line;
        while let Some(start) = rest.find("{{") {
            let end = rest[start..]
                .find("}}")
                .ok_or_else(|| error("Unterminated template placeholder", json!({"file":name})))?;
            out.push_str(&rest[..start]);
            out.push_str(lookup(&rest[start + 2..start + end])?);
            rest = &rest[start + end + 2..];
        }
        out.push_str(rest);
    }
    if open.is_some() {
        return Err(error(
            "Unterminated template condition",
            json!({"file":name}),
        ));
    }
    Ok(out)
}

/// Local state that Gradle, an IDE or the OS leaves in a checkout (`.gradle/`,
/// `build/`, `local.properties`, `.DS_Store`, `.idea/`). It is neither copied into a
/// rendered project nor part of the template identity, so a checkout that ran the
/// one-time setup records the same `template.sha256` as a clean one. The template's
/// own files (the wrapper included) are never dotfiles.
fn is_local_state(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    name.starts_with('.') || name == "build" || name == "local.properties"
}

fn collect(root: &Path, directory: &Path, found: &mut Vec<PathBuf>) -> Result<(), CliError> {
    for entry in fs::read_dir(directory).map_err(|e| CliError::io(directory, e))? {
        let entry = entry.map_err(|e| CliError::io(directory, e))?;
        if is_local_state(&entry.file_name()) {
            continue;
        }
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| CliError::io(&path, e))?;
        if kind.is_dir() {
            collect(root, &path, found)?;
        } else if kind.is_file() {
            found.push(
                path.strip_prefix(root)
                    .expect("walk stays under root")
                    .into(),
            );
        } else {
            return Err(error(
                "Template contains a symbolic link or special file",
                json!({"path":path}),
            ));
        }
    }
    Ok(())
}

pub(super) fn versions(template: &Path) -> Result<Versions, CliError> {
    let path = template.join("versions.toml");
    let bytes = crate::store::read_bounded(&path, 64 * 1024)?;
    toml::from_str(&String::from_utf8_lossy(&bytes))
        .map_err(|e| error(format!("Invalid versions.toml: {e}"), json!({"path":path})))
}

/// What the Gradle route still needs from the wrapper that `gradle wrapper` generates.
pub(super) fn missing_wrapper(rendered: &Rendered) -> Vec<&'static str> {
    let has = |path: &str| rendered.files.contains_key(Path::new(path));
    let mut missing = Vec::new();
    if !has("gradlew") {
        missing.push("gradlew");
    }
    if !has("gradle/wrapper/gradle-wrapper.jar") {
        missing.push("gradle/wrapper/gradle-wrapper.jar");
    }
    let pinned = rendered
        .files
        .get(Path::new("gradle/wrapper/gradle-wrapper.properties"))
        .is_some_and(|file| {
            String::from_utf8_lossy(&file.bytes)
                .lines()
                .any(|line| line.starts_with("distributionSha256Sum="))
        });
    if !pinned {
        missing.push("distributionSha256Sum");
    }
    missing
}

pub(super) fn render(template: &Path, params: &Params) -> Result<Rendered, CliError> {
    let versions = versions(template)?;
    let vars = variables(params, &versions)?;
    let mut paths = Vec::new();
    collect(template, template, &mut paths)?;
    paths.sort();
    let mut files = BTreeMap::new();
    let mut identity = Vec::new();
    for relative in paths {
        let source = template.join(&relative);
        let bytes = crate::store::read_bounded(&source, 16 * 1024 * 1024)?;
        let text = relative.to_string_lossy();
        identity.extend_from_slice(text.as_bytes());
        identity.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        identity.extend_from_slice(&bytes);
        if NOT_RENDERED.iter().any(|name| *name == text) {
            continue;
        }
        let executable = is_executable(&source)?;
        let (target, bytes) = match text.strip_suffix(".tmpl") {
            Some(stripped) => {
                let rendered = render_text(
                    &text,
                    std::str::from_utf8(&bytes)
                        .map_err(|_| error("Template is not UTF-8", json!({"file":text})))?,
                    &vars,
                )?;
                (PathBuf::from(stripped), rendered.into_bytes())
            }
            None => (relative.clone(), bytes),
        };
        files.insert(target, RenderedFile { bytes, executable });
    }
    Ok(Rendered {
        versions,
        files,
        template_sha256: digest(&identity),
    })
}

#[cfg(unix)]
fn is_executable(path: &Path) -> Result<bool, CliError> {
    use std::os::unix::fs::PermissionsExt;
    Ok(fs::metadata(path)
        .map_err(|e| CliError::io(path, e))?
        .permissions()
        .mode()
        & 0o111
        != 0)
}
#[cfg(not(unix))]
fn is_executable(_: &Path) -> Result<bool, CliError> {
    Ok(false)
}

/// Writes the rendered files under a new `directory`.
pub(super) fn write(rendered: &Rendered, directory: &Path) -> Result<(), CliError> {
    for (relative, file) in &rendered.files {
        let path = directory.join(relative);
        let parent = path.parent().expect("rendered files have a parent");
        fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
        fs::write(&path, &file.bytes).map_err(|e| CliError::io(&path, e))?;
        #[cfg(unix)]
        if file.executable {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
                .map_err(|e| CliError::io(&path, e))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn template_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hosts/native-android")
    }
    pub(super) fn params(channel: ReleaseChannel) -> Params {
        Params {
            app_id: "com.engine.mobilefixture".into(),
            app_name: "Mobile Fixture".into(),
            marketing_version: "0.1.0".into(),
            build: 1,
            channel,
            orientation: None,
            icon: false,
        }
    }
    fn golden(name: &str, actual: &[u8]) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/export/android/golden")
            .join(name);
        if std::env::var_os("ENGINE_UPDATE_GOLDEN").is_some() {
            fs::write(&path, actual).unwrap();
        }
        let expected = fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            String::from_utf8_lossy(actual),
            String::from_utf8_lossy(&expected),
            "{name} differs from its golden (ENGINE_UPDATE_GOLDEN=1 rewrites it)"
        );
    }
    fn file<'a>(rendered: &'a Rendered, path: &str) -> &'a [u8] {
        &rendered.files[Path::new(path)].bytes
    }

    #[test]
    fn fixture_render_matches_goldens_and_is_deterministic() {
        let lab = render(&template_dir(), &params(ReleaseChannel::Lab)).unwrap();
        let internal = render(&template_dir(), &params(ReleaseChannel::Internal)).unwrap();
        let manifest = "app/src/main/AndroidManifest.xml";
        golden("AndroidManifest.xml", file(&lab, manifest));
        assert_eq!(file(&lab, manifest), file(&internal, manifest));
        golden("app-build.lab.gradle", file(&lab, "app/build.gradle"));
        golden(
            "app-build.internal.gradle",
            file(&internal, "app/build.gradle"),
        );
        golden(
            "EngineModules.java",
            file(&lab, "app/src/main/java/engine/host/EngineModules.java"),
        );
        let again = render(&template_dir(), &params(ReleaseChannel::Lab)).unwrap();
        assert_eq!(lab.template_sha256, again.template_sha256);
        assert!(lab.files.keys().eq(again.files.keys()));
        assert!(
            lab.files
                .iter()
                .all(|(k, v)| v.bytes == again.files[k].bytes)
        );
        assert!(!lab.files.contains_key(Path::new("versions.toml")));
    }

    #[test]
    fn local_gradle_state_is_not_copied_or_hashed() {
        let clean = render(&template_dir(), &params(ReleaseChannel::Lab)).unwrap();
        // A checkout that ran the one-time setup: copy the template, then add the
        // state Gradle, an IDE and the OS leave behind.
        let copy = tempfile::tempdir().unwrap();
        let mut found = Vec::new();
        collect(&template_dir(), &template_dir(), &mut found).unwrap();
        for relative in found {
            let target = copy.path().join(&relative);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::copy(template_dir().join(&relative), target).unwrap();
        }
        for state in [
            ".gradle/8.13/checksums/checksums.lock",
            "app/build/outputs/bundle/lab/app-lab.aab",
            "build/tmp/x",
            "local.properties",
            ".DS_Store",
            "app/.DS_Store",
        ] {
            let path = copy.path().join(state);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"local state").unwrap();
        }
        let polluted = render(copy.path(), &params(ReleaseChannel::Lab)).unwrap();
        assert_eq!(clean.template_sha256, polluted.template_sha256);
        assert!(clean.files.keys().eq(polluted.files.keys()));
    }

    #[test]
    fn orientation_renders_attribute_and_property_only_when_set() {
        let manifest = "app/src/main/AndroidManifest.xml";
        let unset = render(&template_dir(), &params(ReleaseChannel::Lab)).unwrap();
        let text = String::from_utf8_lossy(file(&unset, manifest)).into_owned();
        assert!(!text.contains("screenOrientation"));
        assert!(!text.contains("PROPERTY_COMPAT_ALLOW_RESTRICTED_RESIZABILITY"));
        let mut locked = params(ReleaseChannel::Lab);
        locked.orientation = Some("portrait".into());
        let locked = render(&template_dir(), &locked).unwrap();
        let text = String::from_utf8_lossy(file(&locked, manifest)).into_owned();
        assert!(text.contains(r#"android:screenOrientation="portrait""#));
        assert!(text.contains("PROPERTY_COMPAT_ALLOW_RESTRICTED_RESIZABILITY"));
    }

    #[test]
    fn icon_attribute_renders_only_when_set() {
        let manifest = "app/src/main/AndroidManifest.xml";
        let text = |icon| {
            let mut params = params(ReleaseChannel::Lab);
            params.icon = icon;
            let rendered = render(&template_dir(), &params).unwrap();
            String::from_utf8_lossy(file(&rendered, manifest)).into_owned()
        };
        assert!(!text(false).contains("android:icon"));
        assert!(text(true).contains(r#"android:icon="@mipmap/ic_launcher""#));
    }

    #[test]
    fn config_changes_match_on_both_routes() {
        const NAMES: &str = "orientation|keyboardHidden|screenSize|smallestScreenSize|screenLayout|density|uiMode|keyboard|navigation|touchscreen|fontScale|locale|layoutDirection|colorMode|mcc|mnc|fontWeightAdjustment|grammaticalGender";
        let value = |text: &str| -> String {
            let (_, rest) = text.split_once("configChanges=\"").expect("configChanges");
            rest.split_once('"').expect("closing quote").0.to_owned()
        };
        let rendered = render(&template_dir(), &params(ReleaseChannel::Lab)).unwrap();
        let manifest = String::from_utf8_lossy(file(&rendered, "app/src/main/AndroidManifest.xml"))
            .into_owned();
        let script = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/package-android.py"),
        )
        .unwrap();
        // The script holds the list as two adjacent string literals in a constant.
        let (_, constant) = script.split_once("CONFIG_CHANGES = (").unwrap();
        let joined: String = constant
            .split_once(')')
            .unwrap()
            .0
            .split('\'')
            .skip(1)
            .step_by(2)
            .collect();
        assert_eq!(value(&manifest), NAMES);
        assert_eq!(joined, NAMES);
        assert_eq!(NAMES.split('|').count(), 18);
    }

    #[test]
    fn manifest_pins_the_play_requirements() {
        let rendered = render(&template_dir(), &params(ReleaseChannel::Lab)).unwrap();
        let text = String::from_utf8_lossy(file(&rendered, "app/src/main/AndroidManifest.xml"))
            .into_owned();
        for needle in [
            r#"android:hasCode="true""#,
            r#"android:appCategory="game""#,
            r#"android:name="engine.host.EngineApplication""#,
            r#"android:name="android.app.NativeActivity""#,
            r#"android:value="engine_android""#,
        ] {
            assert!(text.contains(needle), "{needle}");
        }
        assert!(!text.contains("extractNativeLibs") && !text.contains("OptOutEdgeToEdge"));
        let build = String::from_utf8_lossy(file(&rendered, "app/build.gradle")).into_owned();
        assert!(build.contains("targetSdk 36") && build.contains("minSdk 26"));
        assert!(build.contains("useLegacyPackaging = false"));
        // lintVital must not run in bundleInternal: its lint-gradle artifact is never warmed.
        assert!(build.contains("checkReleaseBuilds false"));
        let internal = render(&template_dir(), &params(ReleaseChannel::Internal)).unwrap();
        let build = String::from_utf8_lossy(file(&internal, "app/build.gradle")).into_owned();
        assert!(build.contains("checkReleaseBuilds false"));
    }

    #[test]
    fn wrapper_properties_match_the_pinned_gradle() {
        let rendered = render(&template_dir(), &params(ReleaseChannel::Lab)).unwrap();
        let properties =
            String::from_utf8_lossy(file(&rendered, "gradle/wrapper/gradle-wrapper.properties"))
                .into_owned();
        assert!(properties.contains(&format!("gradle-{}-bin.zip", rendered.versions.gradle)));
    }

    #[test]
    fn unsafe_parameters_and_unknown_placeholders_are_refused() {
        let mut bad = params(ReleaseChannel::Lab);
        bad.app_name = "Game'); evil(".into();
        assert_eq!(
            render(&template_dir(), &bad).err().unwrap().code,
            "android_template"
        );
        let vars = variables(
            &params(ReleaseChannel::Lab),
            &versions(&template_dir()).unwrap(),
        )
        .unwrap();
        assert!(render_text("t", "{{nope}}", &vars).is_err());
        assert!(render_text("t", "{{#if lab}}\nx\n", &vars).is_err());
        assert_eq!(
            render_text(
                "t",
                "a\n{{#if internal}}\nb\n{{/if}}\nc {{app_id}}\n",
                &vars
            )
            .unwrap(),
            "a\nc com.engine.mobilefixture\n"
        );
    }

    #[test]
    fn missing_wrapper_parts_are_named() {
        let mut rendered = render(&template_dir(), &params(ReleaseChannel::Lab)).unwrap();
        rendered.files.clear();
        assert_eq!(
            missing_wrapper(&rendered),
            [
                "gradlew",
                "gradle/wrapper/gradle-wrapper.jar",
                "distributionSha256Sum"
            ]
        );
        let file = |bytes: &[u8]| RenderedFile {
            bytes: bytes.to_vec(),
            executable: false,
        };
        for (path, bytes) in [
            ("gradlew", &b"#!/bin/sh"[..]),
            ("gradle/wrapper/gradle-wrapper.jar", b"jar"),
            (
                "gradle/wrapper/gradle-wrapper.properties",
                b"distributionSha256Sum=00\n",
            ),
        ] {
            rendered.files.insert(path.into(), file(bytes));
        }
        assert!(missing_wrapper(&rendered).is_empty());
    }

    #[test]
    fn committed_wrapper_is_complete_and_executable() {
        let rendered = render(&template_dir(), &params(ReleaseChannel::Lab)).unwrap();
        assert!(missing_wrapper(&rendered).is_empty());
        let properties = rendered
            .files
            .get(Path::new("gradle/wrapper/gradle-wrapper.properties"))
            .unwrap();
        let sum = String::from_utf8_lossy(&properties.bytes)
            .lines()
            .find_map(|line| {
                line.strip_prefix("distributionSha256Sum=")
                    .map(str::to_owned)
            })
            .unwrap();
        assert!(sum.len() == 64 && sum.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().unwrap();
            write(&rendered, dir.path()).unwrap();
            let mode = fs::metadata(dir.path().join("gradlew"))
                .unwrap()
                .permissions()
                .mode();
            assert!(mode & 0o111 != 0);
        }
    }
}
