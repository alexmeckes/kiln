//! Initial arm64 Android APK export. Content admission and factory selection use
//! the same public project export path as desktop; APK tooling runs after locks.
use super::*;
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

pub(super) fn package(
    project: &Project,
    relative: &str,
    web: &Path,
    output: &Path,
    mut config: engine_desktop::DesktopConfig,
    sdk: &Path,
) -> Result<Value, CliError> {
    if relative.ends_with(".world.json") {
        return Err(CliError::new(
            "android_content",
            "Initial Android export supports single scenes",
            json!({}),
        ));
    }
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
    let staging = parent.join(format!(".engine-android-{}", Uuid::new_v4()));
    fs::create_dir(&staging).map_err(|e| CliError::io(&staging, e))?;
    let result = (|| {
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
        let library = Path::new(
            build["library"]
                .as_str()
                .ok_or_else(|| CliError::new("android_build", "Missing library", json!({})))?,
        );
        if digest(&read_bounded(library, 128 * 1024 * 1024)?) != build["sha256"] {
            return Err(CliError::new(
                "android_build",
                "Android library changed after build",
                json!({}),
            ));
        }
        crate::toolchain::package_android_apk(sdk, project.root(), &staging, library)?;
        let apk = read_bounded(&staging.join("game.apk"), 384 * 1024 * 1024)?;
        let manifest = json!({"format_version":1,"package_kind":"android_player","runtime":"native","target":"android","abi":"arm64-v8a","min_sdk":26,"target_sdk":35,"signing":"development","app_id":config.app_id,"app_name":config.app_name,"apk":"game.apk","sha256":digest(&apk),"build":build,"content":exported["manifest"],"acceptance":"not_run"});
        atomic_write_new(
            &staging.join("export-manifest.json"),
            &serde_json::to_vec_pretty(&manifest).map_err(crate::serialization_error)?,
        )?;
        require_fresh_output(output)?;
        fs::rename(&staging, output).map_err(|e| CliError::io(output, e))?;
        Ok(json!({"output":output,"manifest":manifest}))
    })();
    if staging.exists() {
        fs::remove_dir_all(&staging).map_err(|e| CliError::io(&staging, e))?;
    }
    result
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
