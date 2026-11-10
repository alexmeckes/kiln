//! Initial arm64 Android APK export. Content admission and factory selection use
//! the same public project export path as desktop; APK tooling runs after locks.
use super::*;
use std::{path::PathBuf, process::Command};
mod gradle;
mod icon;
mod template;

pub(super) fn validate_id(id: &str) -> Result<(), CliError> {
    if id.split('.').count() < 2
        || id.split('.').any(|part| {
            !part.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        })
    {
        return Err(CliError::new(
            "invalid_export_options",
            "Android app_id requires lowercase Java-style package segments; hyphens are not allowed",
            json!({"app_id":id}),
        ));
    }
    Ok(())
}

/// Exports Android: `--package dev` builds the development APK, `--package aab`
/// renders the Gradle template of `hosts/native-android`.
pub(super) fn package(
    project: &Project,
    relative: &str,
    web: &Path,
    output: &Path,
    config: engine_desktop::DesktopConfig,
    sdk: &Path,
    options: &ExportOptions,
) -> Result<Value, CliError> {
    if options.package == PackageKind::Aab {
        return package_template(project, relative, web, output, config, sdk, options);
    }
    package_dev(project, relative, web, output, config, sdk, options)
}

/// The icon directory of `--icon`, read before any build so that a bad directory
/// is refused as cheaply as a bad flag.
fn read_icon(options: &ExportOptions) -> Result<Option<icon::Icon>, CliError> {
    options
        .icon
        .as_deref()
        .map(|dir| icon::read(dir, options.package))
        .transpose()
}

/// A fresh staging directory beside `output`, removed by `stage` unless renamed.
fn stage<T>(
    output: &Path,
    build: impl FnOnce(&Path) -> Result<T, CliError>,
) -> Result<T, CliError> {
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
    let staging = parent.join(format!(".engine-android-{}", Uuid::new_v4()));
    fs::create_dir(&staging).map_err(|e| CliError::io(&staging, e))?;
    let result = build(&staging);
    if staging.exists() {
        fs::remove_dir_all(&staging).map_err(|e| CliError::io(&staging, e))?;
    }
    result
}

/// Admitted content under `staging/resources` and the native library built from it.
struct Built {
    exported: Value,
    build: Value,
    library: PathBuf,
}

fn build_content(
    project: &Project,
    relative: &str,
    web: &Path,
    staging: &Path,
    config: &mut engine_desktop::DesktopConfig,
    sdk: &Path,
) -> Result<Built, CliError> {
    if relative.ends_with(".world.json") {
        return Err(CliError::new(
            "android_content",
            "Initial Android export supports single scenes",
            json!({}),
        ));
    }
    let resources = staging.join("resources");
    fs::create_dir(&resources).map_err(|e| CliError::io(&resources, e))?;
    let player = resources.join("player");
    let exported = project.export_web_payload(relative, web, &player)?;
    if exported["manifest"]["entry_kind"] != "scene" {
        return Err(CliError::new(
            "android_content",
            "Initial Android export supports single scenes",
            json!({}),
        ));
    }
    prepare_native_content(&player, &exported)?;
    config.payloads = payload_index(&player)?;
    config
        .validate()
        .map_err(|e| CliError::new("android_content", e, json!({})))?;
    atomic_write_new(
        &resources.join("desktop.json"),
        &serde_json::to_vec_pretty(&config).map_err(crate::serialization_error)?,
    )?;
    let build = crate::toolchain::build_android_player(project.root(), sdk)?;
    if let Some(expected) = exported["manifest"]["application_build"]["source_hash"].as_str()
        && build["application_source_hash"].as_str() != Some(expected)
    {
        return Err(CliError::new(
            "android_build_changed",
            "Android build no longer matches exported application content",
            json!({}),
        ));
    }
    let library = PathBuf::from(
        build["library"]
            .as_str()
            .ok_or_else(|| CliError::new("android_build", "Missing library", json!({})))?,
    );
    if digest(&read_bounded(&library, 128 * 1024 * 1024)?) != build["sha256"] {
        return Err(CliError::new(
            "android_build",
            "Android library changed after build",
            json!({}),
        ));
    }
    Ok(Built {
        exported,
        build,
        library,
    })
}

fn publish(staging: &Path, output: &Path, manifest: Value) -> Result<Value, CliError> {
    atomic_write_new(
        &staging.join("export-manifest.json"),
        &serde_json::to_vec_pretty(&manifest).map_err(crate::serialization_error)?,
    )?;
    require_fresh_output(output)?;
    fs::rename(staging, output).map_err(|e| CliError::io(output, e))?;
    Ok(json!({"output":output,"manifest":manifest}))
}

fn package_dev(
    project: &Project,
    relative: &str,
    web: &Path,
    output: &Path,
    mut config: engine_desktop::DesktopConfig,
    sdk: &Path,
    options: &ExportOptions,
) -> Result<Value, CliError> {
    let legacy = match read_icon(options)? {
        Some(icon::Icon::Legacy(path)) => Some(path),
        _ => None,
    };
    stage(output, |staging| {
        let built = build_content(project, relative, web, staging, &mut config, sdk)?;
        crate::toolchain::package_android_apk(
            sdk,
            project.root(),
            staging,
            &built.library,
            options.orientation.map(Orientation::name),
            legacy.as_deref(),
        )?;
        let apk = read_bounded(&staging.join("game.apk"), 384 * 1024 * 1024)?;
        let manifest = json!({"format_version":1,"package_kind":"android_player","runtime":"native","target":"android","abi":"arm64-v8a","min_sdk":26,"target_sdk":35,"signing":"development","app_id":config.app_id,"app_name":config.app_name,"apk":"game.apk","sha256":digest(&apk),"build":built.build,"content":built.exported["manifest"],"acceptance":"not_run"});
        publish(staging, output, manifest)
    })
}

/// SHA-256 of the first signer certificate, from `keytool -printcert -jarfile`.
fn certificate_sha256(bundle: &Path) -> Option<String> {
    let java = std::env::var_os("JAVA_HOME")?;
    let printed = Command::new(Path::new(&java).join("bin/keytool"))
        .args(["-printcert", "-jarfile"])
        .arg(bundle)
        .output()
        .ok()?;
    fingerprint(&String::from_utf8_lossy(&printed.stdout))
}

fn fingerprint(printed: &str) -> Option<String> {
    let line = printed
        .lines()
        .find_map(|l| l.trim().strip_prefix("SHA256:"))?;
    let hex: String = line.chars().filter(char::is_ascii_hexdigit).collect();
    (hex.len() == 64).then(|| hex.to_ascii_lowercase())
}

fn package_template(
    project: &Project,
    relative: &str,
    web: &Path,
    output: &Path,
    mut config: engine_desktop::DesktopConfig,
    sdk: &Path,
    options: &ExportOptions,
) -> Result<Value, CliError> {
    let icon = read_icon(options)?;
    let channel = options.channel;
    let params = template::Params {
        app_id: config.app_id.clone(),
        app_name: config.app_name.clone(),
        marketing_version: config.app_version.clone(),
        build: options.build_number.unwrap_or(1),
        channel,
        orientation: options.orientation.map(|o| o.name().into()),
        icon: icon.is_some(),
    };
    // Everything that can be refused cheaply is refused before the cross-build.
    let rendered = template::render(&sdk.join("hosts/native-android"), &params)?;
    let missing = template::missing_wrapper(&rendered);
    if !missing.is_empty() {
        return Err(CliError::new(
            "gradle_wrapper_missing",
            "The Gradle wrapper of hosts/native-android is not generated",
            json!({"missing":missing}),
        ));
    }
    gradle::require_signing(channel)?;
    let android_home = gradle::android_home()?;
    stage(output, |staging| {
        let built = build_content(project, relative, web, staging, &mut config, sdk)?;
        let tree = staging.join("project");
        template::write(&rendered, &tree)?;
        let main = tree.join("app/src/main");
        if let Some(icon) = &icon {
            icon.write_adaptive(&main.join("res"))?;
        }
        fs::rename(staging.join("resources"), main.join("assets"))
            .map_err(|e| CliError::io(&main, e))?;
        let jni = main.join("jniLibs/arm64-v8a");
        fs::create_dir_all(&jni).map_err(|e| CliError::io(&jni, e))?;
        fs::copy(&built.library, jni.join("libengine_android.so"))
            .map_err(|e| CliError::io(&jni, e))?;
        let staged = gradle::build_into(
            &tree,
            staging,
            channel,
            &project.root().join(".engine/android-debug.keystore"),
            &android_home,
        )?;
        let bundle = read_bounded(&staged.bundle, 384 * 1024 * 1024)?;
        let symbols = staging.join("symbols");
        fs::create_dir(&symbols).map_err(|e| CliError::io(&symbols, e))?;
        fs::copy(&built.library, symbols.join("libengine_android.so"))
            .map_err(|e| CliError::io(&symbols, e))?;
        // W5: the built library exports exactly the ABI v1 symbols plus JNI_OnLoad.
        crate::verify_package::android::library_abi_check(&built.library).map_err(|problem| {
            CliError::new(
                "abi_symbols",
                "The Android library does not export the Engine Embedding ABI",
                json!({"library":built.library,"problem":problem}),
            )
        })?;
        let versions = &rendered.versions;
        let mut manifest = json!({"format_version":1,"package_kind":"android_bundle","runtime":"native","target":"android","abi":"arm64-v8a","min_sdk":versions.min_sdk,"target_sdk":versions.target_sdk,"signing":"store-upload","certificate_sha256":certificate_sha256(&staged.bundle),"app_id":config.app_id,"app_name":config.app_name,"packaging":"gradle","channel":channel.name(),"bundle":"game.aab","bundle_sha256":digest(&bundle),"version":{"marketing":config.app_version,"build":params.build},"template":{"id":"native-android@0","sha256":rendered.template_sha256},"abi":{"version":1,"header_sha256":digest(crate::verify_package::android::ABI_HEADER)},"modules":[],"toolchain":{"agp":versions.agp,"gradle":versions.gradle,"ndk":versions.ndk,"build_tools":versions.build_tools,"jdk":versions.jdk},"symbols":["symbols/libengine_android.so"],"build":built.build,"content":built.exported["manifest"],"acceptance":"not_run"});
        if let Some(universal) = &staged.apk {
            let apk = read_bounded(universal, 384 * 1024 * 1024)?;
            // The check scripts of the development route read these keys unchanged.
            manifest["package_kind"] = json!("android_player");
            manifest["signing"] = json!("development");
            manifest["apk"] = json!("game.apk");
            manifest["sha256"] = json!(digest(&apk));
        }
        publish(staging, output, manifest)
    })
}

/// The one online Gradle build: renders the template, builds its lab bundle and
/// universal APK once with network access, and discards the result. It fills the
/// `~/.gradle` cache (AGP, its Maven artifacts and the task-time tools) that
/// `engine export --package aab` then reads with `--offline`.
pub(super) fn warm_gradle_cache(sdk: &Path) -> Result<Value, CliError> {
    let params = template::Params {
        app_id: "com.engine.cachewarmup".into(),
        app_name: "Cache Warmup".into(),
        marketing_version: "0.0.0".into(),
        build: 1,
        channel: ReleaseChannel::Lab,
        orientation: None,
        icon: false,
    };
    let rendered = template::render(&sdk.join("hosts/native-android"), &params)?;
    let missing = template::missing_wrapper(&rendered);
    if !missing.is_empty() {
        return Err(CliError::new(
            "gradle_wrapper_missing",
            "The Gradle wrapper of hosts/native-android is not generated",
            json!({"missing":missing}),
        ));
    }
    stage(
        &std::env::temp_dir().join("engine-gradle-warmup"),
        |staging| {
            let tree = staging.join("project");
            template::write(&rendered, &tree)?;
            gradle::run(
                &tree,
                ReleaseChannel::Lab,
                &staging.join("lab.keystore"),
                &staging.join("gradle.log"),
                false,
                &gradle::android_home()?,
            )?;
            let versions = &rendered.versions;
            Ok(
                json!({"warmed":true,"gradle":versions.gradle,"agp":versions.agp,"tasks":["bundleLab","packageLabUniversalApk"]}),
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn android_ids_reject_desktop_only_spellings() {
        assert!(validate_id("com.example.game").is_ok());
        for id in [
            "com.example.test-game",
            "com.2game",
            "com..game",
            "single",
            "com.Example",
        ] {
            assert!(validate_id(id).is_err(), "{id}");
        }
    }
}
