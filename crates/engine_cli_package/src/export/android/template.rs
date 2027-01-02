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
pub struct Versions {
    pub gradle: String,
    pub agp: String,
    pub compile_sdk: u32,
    pub target_sdk: u32,
    pub min_sdk: u32,
    pub build_tools: String,
    pub ndk: String,
    pub jdk: String,
    /// Kotlin shell pins.
    pub kotlin: String,
    pub activity: String,
    pub core: String,
    pub core_splashscreen: String,
    pub junit: String,
    pub test_runner: String,
    pub test_ext_junit: String,
}

/// The template parameters of one export.
#[derive(Clone, Debug)]
pub struct Params {
    pub app_id: String,
    pub app_name: String,
    pub marketing_version: String,
    /// Android `versionCode`.
    pub build: u64,
    pub channel: ReleaseChannel,
    /// `portrait` or `landscape` locks the activity (the engine keeps no default);
    /// unset renders neither the attribute nor the large-screen property.
    pub orientation: Option<String>,
    /// The export adds an `ic_launcher` adaptive icon to `res`.
    pub icon: bool,
    /// A `minSdk` above the `versions.toml` pin (`release.toml` `[android] min_sdk`).
    pub min_sdk: Option<u32>,
    /// A `--package project` render: both variants, the diagnostics flag chosen per build type by
    /// the `engineDevDiagnostics` manifest placeholder.
    pub project: bool,
    /// `--no-debuggable`: the lab build type renders `debuggable false`.
    pub no_debuggable: bool,
    /// `[android].backup` is declared: `android:allowBackup="true"`.
    pub backup: bool,
    /// `[art].splash.background` is set: the starting theme uses the `engine_splash_background`
    /// colour resource.
    pub splash_background: bool,
    /// `[art].splash.image` is set: the starting theme names the `engine_splash` drawable.
    pub splash_image: bool,
}

/// What the module merger adds to the template. Every part renders inside a
/// `{{#if ...}}` block, so an empty fragment renders the template byte for byte.
#[derive(Clone, Debug, Default)]
pub struct Fragment {
    /// `group:artifact:version`.
    pub gradle: Vec<String>,
    /// `(id, version)`.
    pub plugins: Vec<(String, String)>,
    /// `<application>` children.
    pub manifest_application: Vec<String>,
    pub permissions: Vec<String>,
    /// Added to `app/proguard-modules.pro` and to both `proguardFiles` lists.
    pub proguard: String,
    /// Path relative to `app/` to content.
    pub sources: BTreeMap<String, Vec<u8>>,
}

/// One enabled host module as the merger hands it over (R1, R2): its `module.toml` identity and
/// the Kotlin class its `register` key names (a class with a constructor taking an
/// `EngineModuleContext`).
#[derive(Clone, Debug)]
pub struct Module {
    pub id: String,
    pub version: u32,
    pub services: Vec<String>,
    pub register: String,
}

pub struct RenderedFile {
    pub bytes: Vec<u8>,
    #[cfg_attr(not(unix), allow(dead_code))]
    pub executable: bool,
}

pub struct Rendered {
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

/// A module identifier, service name or Kotlin class name placed in generated source.
fn identifier(what: &str, value: &str, extra: &[char]) -> Result<(), CliError> {
    let ok = !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || extra.contains(&c))
        && !value.starts_with(|c: char| c.is_ascii_digit());
    if ok {
        Ok(())
    } else {
        Err(error(
            "A module field is not a plain identifier",
            json!({"field":what,"value":value}),
        ))
    }
}

/// R2: `GeneratedModules.factories` and `.ids` from the modules in sorted id order.
fn module_lists(modules: &[Module]) -> Result<(String, String), CliError> {
    let mut sorted: Vec<&Module> = modules.iter().collect();
    sorted.sort_by(|a, b| a.id.cmp(&b.id));
    let mut served: BTreeMap<&str, &str> = BTreeMap::new();
    for (index, module) in sorted.iter().enumerate() {
        identifier("id", &module.id, &['.', '-'])?;
        identifier("register", &module.register, &['.'])?;
        if index > 0 && sorted[index - 1].id == module.id {
            return Err(error("Two modules share an id", json!({"id":module.id})));
        }
        for service in &module.services {
            identifier("services", service, &[])?;
            if let Some(other) = served.insert(service, &module.id) {
                return Err(CliError::new(
                    "module_service_conflict",
                    "Two modules serve one service on Android",
                    json!({"service":service,"modules":[other,module.id]}),
                ));
            }
        }
    }
    if sorted.is_empty() {
        return Ok(("emptyList()".into(), "emptyList()".into()));
    }
    let factories: String = sorted
        .iter()
        .map(|m| format!("        {{ context -> {}(context) }},\n", m.register))
        .collect();
    let ids: String = sorted
        .iter()
        .map(|m| {
            let services = if m.services.is_empty() {
                "emptyList()".to_string()
            } else {
                format!(
                    "listOf({})",
                    m.services
                        .iter()
                        .map(|s| format!("\"{s}\""))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            format!("        Triple(\"{}\", {}, {services}),\n", m.id, m.version)
        })
        .collect();
    Ok((
        format!("listOf(\n{factories}    )"),
        format!("listOf(\n{ids}    )"),
    ))
}

fn indented(indent: &str, lines: impl Iterator<Item = String>) -> String {
    lines
        .map(|line| format!("{indent}{line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The fragment's variables. All are empty without a fragment, which hides their blocks.
fn fragment_variables(fragment: &Fragment, vars: &mut BTreeMap<&'static str, String>) {
    let uses_tools = fragment
        .manifest_application
        .iter()
        .any(|entry| entry.contains("tools:"));
    vars.insert(
        "manifest_namespaces",
        if uses_tools {
            " xmlns:tools=\"http://schemas.android.com/tools\""
        } else {
            ""
        }
        .into(),
    );
    vars.insert(
        "permissions",
        indented(
            "    ",
            fragment
                .permissions
                .iter()
                .map(|p| format!("<uses-permission android:name=\"{p}\" />")),
        ),
    );
    vars.insert(
        "manifest_application",
        indented(
            "        ",
            fragment
                .manifest_application
                .iter()
                .flat_map(|entry| entry.lines().map(String::from)),
        ),
    );
    vars.insert(
        "plugins_root",
        indented(
            "    ",
            fragment
                .plugins
                .iter()
                .map(|(id, version)| format!("id '{id}' version '{version}' apply false")),
        ),
    );
    vars.insert(
        "plugins_app",
        indented(
            "    ",
            fragment.plugins.iter().map(|(id, _)| format!("id '{id}'")),
        ),
    );
    vars.insert(
        "dependencies",
        indented(
            "    ",
            fragment
                .gradle
                .iter()
                .map(|coordinate| format!("implementation '{coordinate}'")),
        ),
    );
    vars.insert(
        "proguard_extra",
        if fragment.proguard.is_empty() {
            ""
        } else {
            ", 'proguard-modules.pro'"
        }
        .into(),
    );
}

fn variables(
    params: &Params,
    versions: &Versions,
    modules: &[Module],
    fragment: &Fragment,
) -> Result<BTreeMap<&'static str, String>, CliError> {
    let lab = params.channel == ReleaseChannel::Lab;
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
        (
            "min_sdk",
            params.min_sdk.unwrap_or(versions.min_sdk).to_string(),
        ),
        ("build_tools", versions.build_tools.clone()),
        ("ndk", versions.ndk.clone()),
        ("kotlin", versions.kotlin.clone()),
        ("activity", versions.activity.clone()),
        ("core", versions.core.clone()),
        ("core_splashscreen", versions.core_splashscreen.clone()),
        ("junit", versions.junit.clone()),
        ("test_runner", versions.test_runner.clone()),
        ("test_ext_junit", versions.test_ext_junit.clone()),
    ] {
        plain(key, &value)?;
        vars.insert(key, value);
    }
    vars.insert("lab", if lab || params.project { "1" } else { "" }.into());
    vars.insert(
        "internal",
        if !lab || params.project { "1" } else { "" }.into(),
    );
    // The release build type and its signing config are named after the channel; a project
    // export keeps `internal` beside `lab`.
    vars.insert(
        "release_variant",
        match params.channel {
            ReleaseChannel::Lab if !params.project => "",
            ReleaseChannel::Lab | ReleaseChannel::Internal => "internal",
            ReleaseChannel::Panel => "panel",
            ReleaseChannel::Store => "store",
        }
        .into(),
    );
    // `store` collides with `NamedDomainObjectContainer.getStore()` in the Groovy DSL, so every
    // channel but `internal` (whose render is unchanged) creates and reads its configs by name.
    let variant = vars["release_variant"].clone();
    vars.insert(
        "release_block",
        if variant == "internal" || variant.is_empty() {
            variant.clone()
        } else {
            format!("create('{variant}')")
        },
    );
    vars.insert(
        "release_signing",
        if variant == "internal" || variant.is_empty() {
            format!("signingConfigs.{variant}")
        } else {
            format!("signingConfigs.getByName('{variant}')")
        },
    );
    vars.insert(
        "lab_debuggable",
        if params.no_debuggable {
            "false"
        } else {
            "true"
        }
        .into(),
    );
    vars.insert(
        "allow_backup",
        if params.backup { "true" } else { "false" }.into(),
    );
    vars.insert(
        "splash_background",
        if params.splash_background {
            "@color/engine_splash_background"
        } else {
            "@android:color/black"
        }
        .into(),
    );
    vars.insert(
        "splash_image",
        if params.splash_image { "1" } else { "" }.into(),
    );
    let orientation = params.orientation.as_deref().unwrap_or_default();
    if !["", "portrait", "landscape"].contains(&orientation) {
        return Err(error(
            "Unsupported orientation",
            json!({"orientation":orientation}),
        ));
    }
    vars.insert("orientation", orientation.into());
    vars.insert("icon", if params.icon { "1" } else { "" }.into());
    // D1, EI-011: development diagnostics only on the lab channel.
    let diagnostics = match (params.project, lab) {
        (true, _) => "${engineDevDiagnostics}",
        (false, true) => "true",
        (false, false) => "false",
    };
    vars.insert("dev_diagnostics", diagnostics.into());
    let (factories, ids) = module_lists(modules)?;
    vars.insert("module_factories", factories);
    vars.insert("module_ids", ids);
    fragment_variables(fragment, &mut vars);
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

pub fn versions(template: &Path) -> Result<Versions, CliError> {
    let path = template.join("versions.toml");
    let bytes = crate::store::read_bounded(&path, 64 * 1024)?;
    toml::from_str(&String::from_utf8_lossy(&bytes))
        .map_err(|e| error(format!("Invalid versions.toml: {e}"), json!({"path":path})))
}

/// What the Gradle route still needs from the wrapper that `gradle wrapper` generates.
pub fn missing_wrapper(rendered: &Rendered) -> Vec<&'static str> {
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

pub fn render(template: &Path, params: &Params) -> Result<Rendered, CliError> {
    render_with_modules(template, params, &[], &Fragment::default())
}

/// Renders the template with the enabled host modules in `GeneratedModules.kt` (R2) and the
/// merged `fragment` in the manifest, the Gradle scripts and the module sources. The module
/// merger is the caller; with no modules and an empty fragment the output is the plain template.
pub fn render_with_modules(
    template: &Path,
    params: &Params,
    modules: &[Module],
    fragment: &Fragment,
) -> Result<Rendered, CliError> {
    let versions = versions(template)?;
    let vars = variables(params, &versions, modules, fragment)?;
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
    let mut added: Vec<(PathBuf, Vec<u8>)> = fragment
        .sources
        .iter()
        .map(|(path, bytes)| (Path::new("app").join(path), bytes.clone()))
        .collect();
    if !fragment.proguard.is_empty() {
        added.push((
            PathBuf::from("app/proguard-modules.pro"),
            fragment.proguard.clone().into_bytes(),
        ));
    }
    for (path, bytes) in added {
        let file = RenderedFile {
            bytes,
            executable: false,
        };
        if files.insert(path.clone(), file).is_some() {
            return Err(CliError::new(
                "module_conflict",
                "A module source collides with a template file",
                json!({"path":path}),
            ));
        }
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
pub fn write(rendered: &Rendered, directory: &Path) -> Result<(), CliError> {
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

    pub fn template_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hosts/native-android")
    }
    pub fn params(channel: ReleaseChannel) -> Params {
        Params {
            app_id: "com.engine.mobilefixture".into(),
            app_name: "Mobile Fixture".into(),
            marketing_version: "0.1.0".into(),
            build: 1,
            channel,
            orientation: None,
            icon: false,
            min_sdk: None,
            project: false,
            no_debuggable: false,
            backup: false,
            splash_background: false,
            splash_image: false,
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
            String::from_utf8_lossy(actual).replace("\r\n", "\n"),
            String::from_utf8_lossy(&expected).replace("\r\n", "\n"),
            "{name} differs from its golden (ENGINE_UPDATE_GOLDEN=1 rewrites it)"
        );
    }
    fn file<'a>(rendered: &'a Rendered, path: &str) -> &'a [u8] {
        &rendered.files[Path::new(path)].bytes
    }
    fn stub(id: &str, version: u32, services: &[&str]) -> Module {
        Module {
            id: id.into(),
            version,
            services: services.iter().map(|s| s.to_string()).collect(),
            register: format!("com.example.{}.Module", id),
        }
    }

    /// R2, the registration seam: a module changes `GeneratedModules.kt` and nothing else, so a
    /// provider never edits the shared shell, manifest or Gradle files.
    #[test]
    fn stub_module_changes_no_shared_file() {
        let template = template_dir();
        for channel in [ReleaseChannel::Lab, ReleaseChannel::Internal] {
            let without = render(&template, &params(channel)).unwrap();
            let with = render_with_modules(
                &template,
                &params(channel),
                &[stub("echo", 1, &["echo"])],
                &Fragment::default(),
            )
            .unwrap();
            assert!(without.files.keys().eq(with.files.keys()));
            let changed: Vec<_> = without
                .files
                .iter()
                .filter(|(path, file)| file.bytes != with.files[*path].bytes)
                .map(|(path, _)| path.as_path())
                .collect();
            assert_eq!(
                changed,
                [Path::new(
                    "app/src/main/kotlin/engine/host/GeneratedModules.kt"
                )]
            );
            let text = String::from_utf8_lossy(file(
                &with,
                "app/src/main/kotlin/engine/host/GeneratedModules.kt",
            ))
            .into_owned();
            assert!(text.contains("{ context -> com.example.echo.Module(context) }"));
            assert!(text.contains(r#"Triple("echo", 1, listOf("echo"))"#));
            // The template identity is that of the unrendered template: modules do not change it.
            assert_eq!(without.template_sha256, with.template_sha256);
        }
    }

    #[test]
    fn modules_with_unsafe_names_or_shared_services_are_refused() {
        let template = template_dir();
        let render = |modules: &[Module]| {
            render_with_modules(
                &template,
                &params(ReleaseChannel::Lab),
                modules,
                &Fragment::default(),
            )
        };
        let mut bad = stub("echo", 1, &["echo"]);
        bad.register = "com.example.Module(context); evil".into();
        assert_eq!(render(&[bad]).err().unwrap().code, "android_template");
        assert!(render(&[stub("a", 1, &["ads"]), stub("b", 1, &["ads"])]).is_err());
        assert!(render(&[stub("a", 1, &[]), stub("a", 2, &[])]).is_err());
        assert!(render(&[stub("a", 1, &["ads\""])]).is_err());
    }

    #[test]
    fn fixture_render_matches_goldens_and_is_deterministic() {
        let lab = render(&template_dir(), &params(ReleaseChannel::Lab)).unwrap();
        let internal = render(&template_dir(), &params(ReleaseChannel::Internal)).unwrap();
        let manifest = "app/src/main/AndroidManifest.xml";
        golden("AndroidManifest.xml", file(&lab, manifest));
        // Only the diagnostics meta-data differs between the channels (EI-011).
        golden("AndroidManifest.internal.xml", file(&internal, manifest));
        golden("app-build.lab.gradle", file(&lab, "app/build.gradle"));
        golden(
            "app-build.internal.gradle",
            file(&internal, "app/build.gradle"),
        );
        let generated = "app/src/main/kotlin/engine/host/GeneratedModules.kt";
        golden("GeneratedModules.kt", file(&lab, generated));
        assert_eq!(file(&lab, generated), file(&internal, generated));
        golden(
            "engine-services-build.gradle",
            file(&lab, "engine-services/build.gradle"),
        );
        golden("build.gradle", file(&lab, "build.gradle"));
        // R2: two synthetic modules, given out of order, render sorted by id.
        let two = render_with_modules(
            &template_dir(),
            &params(ReleaseChannel::Lab),
            &[
                stub("zeta", 2, &["review"]),
                stub("alpha", 1, &["ads", "consent"]),
            ],
            &Fragment::default(),
        )
        .unwrap();
        golden("GeneratedModules.two.kt", file(&two, generated));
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

    /// `res/values/styles.xml` as main rendered it before `[art]`.
    const PLAIN_STYLES: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<resources>\n    <!-- The window theme after the splash. -->\n    <style name=\"Theme.Engine\" parent=\"android:Theme.Material.NoActionBar\">\n        <item name=\"android:windowActionModeOverlay\">true</item>\n    </style>\n    <!-- The starting theme: the splash is held until the engine presents its first frame (C3). -->\n    <style name=\"Theme.Engine.Starting\" parent=\"Theme.SplashScreen\">\n        <item name=\"windowSplashScreenBackground\">@android:color/black</item>\n        <item name=\"postSplashScreenTheme\">@style/Theme.Engine</item>\n    </style>\n</resources>\n";

    /// Panel and store are copies of internal under their own names; `--no-debuggable`
    /// flips one line of lab; the splash and backup parameters change only their own files.
    #[test]
    fn release_channels_debuggable_splash_and_backup_render() {
        let text = |rendered: &Rendered, path: &str| {
            String::from_utf8_lossy(file(rendered, path)).into_owned()
        };
        let build = "app/build.gradle";
        let lab = render(&template_dir(), &params(ReleaseChannel::Lab)).unwrap();
        let internal = render(&template_dir(), &params(ReleaseChannel::Internal)).unwrap();
        let store = render(&template_dir(), &params(ReleaseChannel::Store)).unwrap();
        let panel = render(&template_dir(), &params(ReleaseChannel::Panel)).unwrap();
        golden("app-build.store.gradle", file(&store, build));
        for (rendered, name) in [(&store, "store"), (&panel, "panel")] {
            assert_eq!(
                text(&internal, build)
                    .replace(
                        "        internal {",
                        &format!("        create('{name}') {{")
                    )
                    .replace(
                        "signingConfigs.internal",
                        &format!("signingConfigs.getByName('{name}')")
                    ),
                text(rendered, build),
                "{name}"
            );
            assert_eq!(
                file(rendered, "app/src/main/AndroidManifest.xml"),
                file(&internal, "app/src/main/AndroidManifest.xml")
            );
        }
        let nodebug = render(
            &template_dir(),
            &Params {
                no_debuggable: true,
                ..params(ReleaseChannel::Lab)
            },
        )
        .unwrap();
        golden("app-build.lab-nodebug.gradle", file(&nodebug, build));
        assert_eq!(
            text(&lab, build).replace("debuggable true", "debuggable false"),
            text(&nodebug, build)
        );
        assert_eq!(
            file(&lab, "app/src/main/AndroidManifest.xml"),
            file(&nodebug, "app/src/main/AndroidManifest.xml")
        );

        let styles = "app/src/main/res/values/styles.xml";
        assert_eq!(text(&lab, styles), PLAIN_STYLES);
        assert_eq!(text(&internal, styles), PLAIN_STYLES);
        let splash = |background, image| {
            let rendered = render(
                &template_dir(),
                &Params {
                    splash_background: background,
                    splash_image: image,
                    ..params(ReleaseChannel::Lab)
                },
            )
            .unwrap();
            text(&rendered, styles)
        };
        let with_image = splash(true, true);
        golden("styles.splash.xml", with_image.as_bytes());
        assert!(with_image.contains("@color/engine_splash_background"));
        assert!(with_image.contains("windowSplashScreenAnimatedIcon\">@drawable/engine_splash"));
        let colour_only = splash(true, false);
        assert!(!colour_only.contains("AnimatedIcon"));
        assert_eq!(
            colour_only,
            PLAIN_STYLES.replace("@android:color/black", "@color/engine_splash_background")
        );

        // The cover repeats the splash's colour and picture.
        let cover = |background, image| {
            let rendered = render(
                &template_dir(),
                &Params {
                    splash_background: background,
                    splash_image: image,
                    ..params(ReleaseChannel::Lab)
                },
            )
            .unwrap();
            text(&rendered, "app/src/main/res/drawable/engine_cover.xml")
        };
        let with_image = cover(true, true);
        golden("engine_cover.xml", with_image.as_bytes());
        let colour_only = cover(true, false);
        assert!(
            colour_only.contains("<item android:drawable=\"@color/engine_splash_background\" />")
        );
        assert!(!colour_only.contains("engine_splash\"") && !colour_only.contains("oval"));
        assert_eq!(
            cover(false, false),
            colour_only.replace("@color/engine_splash_background", "@android:color/black")
        );

        let backup = render(
            &template_dir(),
            &Params {
                backup: true,
                ..params(ReleaseChannel::Lab)
            },
        )
        .unwrap();
        let manifest = "app/src/main/AndroidManifest.xml";
        assert_eq!(
            text(&lab, manifest).replace("allowBackup=\"false\"", "allowBackup=\"true\""),
            text(&backup, manifest)
        );
        let rules = "app/src/main/res/xml/engine_backup_rules.xml";
        assert_eq!(file(&lab, rules), file(&backup, rules));
    }

    /// The merged fragment lands only inside its `{{#if}}` blocks, and an empty one changes nothing.
    #[test]
    fn fragment_renders_into_the_manifest_gradle_scripts_and_sources() {
        let template = template_dir();
        let lab = params(ReleaseChannel::Lab);
        let empty = render_with_modules(&template, &lab, &[], &Fragment::default()).unwrap();
        let plain = render(&template, &lab).unwrap();
        assert!(
            empty
                .files
                .iter()
                .all(|(k, v)| v.bytes == plain.files[k].bytes)
        );
        let fragment = Fragment {
            gradle: vec!["org.example.fixture:crash-core:1.0.0".into()],
            plugins: vec![("org.example.plugin".into(), "1.2.3".into())],
            manifest_application: vec![
                r#"<meta-data android:name="a" android:value="1" tools:node="replace"/>"#.into(),
            ],
            permissions: vec!["android.permission.INTERNET".into()],
            proguard: "# module m\n-keep class m.** { *; }\n".into(),
            sources: BTreeMap::from([("src/main/kotlin/m/M.kt".to_string(), b"class M".to_vec())]),
        };
        let with = render_with_modules(&template, &lab, &[], &fragment).unwrap();
        let text = |path: &str| String::from_utf8_lossy(file(&with, path)).into_owned();
        let manifest = text("app/src/main/AndroidManifest.xml");
        assert!(manifest.contains(r#"xmlns:tools="http://schemas.android.com/tools">"#));
        assert!(manifest.contains(
            "    <uses-permission android:name=\"android.permission.INTERNET\" />\n    <application"
        ));
        assert!(manifest.contains("        </activity>\n        <meta-data android:name=\"a\""));
        assert!(
            text("build.gradle")
                .contains("    id 'org.example.plugin' version '1.2.3' apply false\n}")
        );
        let app = text("app/build.gradle");
        assert!(app.contains("    id 'org.example.plugin'\n}"));
        assert!(app.contains("    implementation 'org.example.fixture:crash-core:1.0.0'\n"));
        assert_eq!(
            app.matches("proguardFiles 'proguard-rules.pro', 'proguard-modules.pro'")
                .count(),
            1
        );
        assert!(text("app/proguard-modules.pro").contains("-keep class m."));
        assert_eq!(file(&with, "app/src/main/kotlin/m/M.kt"), b"class M");
        // A module source may not replace a template file.
        let mut clash = Fragment::default();
        clash.sources.insert("build.gradle".into(), b"x".to_vec());
        assert_eq!(
            render_with_modules(&template, &lab, &[], &clash)
                .err()
                .unwrap()
                .code,
            "module_conflict"
        );
        let mut raised = params(ReleaseChannel::Lab);
        raised.min_sdk = Some(28);
        let raised = render(&template, &raised).unwrap();
        assert!(String::from_utf8_lossy(file(&raised, "app/build.gradle")).contains("minSdk 28"));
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
            r#"android:name="engine.host.EngineActivity""#,
            r#"android:exported="true""#,
            r#"android:theme="@style/Theme.Engine.Starting""#,
            r#"android:name="engine.dev_diagnostics""#,
        ] {
            assert!(text.contains(needle), "{needle}");
        }
        // The template route runs EngineActivity over the ABI: no NativeActivity, no application class.
        assert!(
            !text.contains("NativeActivity") && !text.contains("engine.host.EngineApplication")
        );
        assert!(!text.contains("android.app.lib_name"));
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
    fn a_project_render_carries_both_variants_and_a_per_build_type_diagnostics_flag() {
        let template = template_dir();
        let project = Params {
            project: true,
            ..params(ReleaseChannel::Lab)
        };
        let rendered = render(&template, &project).unwrap();
        let text = |name: &str| String::from_utf8_lossy(file(&rendered, name)).into_owned();
        let build = text("app/build.gradle");
        for needle in [
            "signingConfigs.lab",
            "signingConfigs.internal",
            "engineDevDiagnostics: 'true'",
            "engineDevDiagnostics: 'false'",
        ] {
            assert!(build.contains(needle), "{needle}");
        }
        let manifest = text("app/src/main/AndroidManifest.xml");
        assert!(manifest.contains(r#"android:value="${engineDevDiagnostics}""#));
        assert!(manifest.contains(r#"android:enableOnBackInvokedCallback="true""#));
    }

    #[test]
    fn diagnostics_meta_data_follows_the_channel() {
        let manifest = "app/src/main/AndroidManifest.xml";
        let lab = render(&template_dir(), &params(ReleaseChannel::Lab)).unwrap();
        let internal = render(&template_dir(), &params(ReleaseChannel::Internal)).unwrap();
        let value = |rendered: &Rendered| {
            let text = String::from_utf8_lossy(file(rendered, manifest)).into_owned();
            let (_, rest) = text
                .split_once("engine.dev_diagnostics\" android:value=\"")
                .unwrap();
            rest.split_once('"').unwrap().0.to_owned()
        };
        assert_eq!(value(&lab), "true");
        assert_eq!(value(&internal), "false");
    }

    #[test]
    fn kotlin_shell_wires_the_seam_module_and_the_test_build() {
        let lab = render(&template_dir(), &params(ReleaseChannel::Lab)).unwrap();
        let internal = render(&template_dir(), &params(ReleaseChannel::Internal)).unwrap();
        let text = |rendered: &Rendered, path: &str| {
            String::from_utf8_lossy(file(rendered, path)).into_owned()
        };
        let settings = text(&lab, "settings.gradle");
        assert!(settings.contains("include ':engine-services'"));
        let root = text(&lab, "build.gradle");
        assert!(root.contains("org.jetbrains.kotlin.android' version '2.1.21'"));
        let lab_app = text(&lab, "app/build.gradle");
        assert!(lab_app.contains("implementation project(':engine-services')"));
        assert!(lab_app.contains("testBuildType 'lab'"));
        assert!(lab_app.contains("androidx.core:core-splashscreen:1.0.1"));
        assert!(!text(&internal, "app/build.gradle").contains("testBuildType"));
        let properties = text(&lab, "gradle.properties");
        assert!(properties.contains("android.useAndroidX=true"));
        // J1: R8 keeps the natives' class.
        assert!(text(&lab, "app/proguard-rules.pro").contains("-keep class engine.host.**"));
        for path in [
            "engine/host/EngineActivity.kt",
            "engine/host/EngineNative.kt",
            "engine/host/EngineCallbacks.kt",
            "engine/host/EngineConfig.kt",
            "engine/host/EngineHost.kt",
            "engine/host/HostClock.kt",
            "engine/host/FaultView.kt",
        ] {
            assert!(
                lab.files
                    .contains_key(&Path::new("app/src/main/kotlin").join(path)),
                "{path}"
            );
        }
        assert!(
            lab.files
                .contains_key(Path::new("app/src/main/res/drawable/engine_cover.xml"))
        );
        assert!(
            !lab.files
                .keys()
                .any(|p| p.extension().is_some_and(|e| e == "java"))
        );
        // MH-07: Export save's FileProvider and the backup rules, which include only saves/.
        let manifest = text(&lab, "app/src/main/AndroidManifest.xml");
        assert!(manifest.contains("android:authorities=\"${applicationId}.engine.files\""));
        assert!(manifest.contains("android:allowBackup=\"false\""));
        assert!(
            text(&lab, "app/src/main/res/xml/engine_file_paths.xml")
                .contains("<cache-path name=\"engine_export\" path=\"engine-export/\" />")
        );
        for rules in ["engine_backup_rules", "engine_data_extraction_rules"] {
            assert!(manifest.contains(&format!("@xml/{rules}\"")), "{rules}");
            let rules = text(&lab, &format!("app/src/main/res/xml/{rules}.xml"));
            let includes: Vec<_> = rules.lines().filter(|l| l.contains("domain=")).collect();
            assert!(!includes.is_empty());
            assert!(
                includes
                    .iter()
                    .all(|l| l.trim() == "<include domain=\"file\" path=\"saves/\" />"),
                "{rules}"
            );
        }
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
            &[],
            &Fragment::default(),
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
