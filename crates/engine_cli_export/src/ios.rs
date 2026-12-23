//! Initial arm64 iOS app export. Content admission and factory selection use
//! the same public project export path as desktop; Apple packaging runs after source locks are released.
use super::*;
pub fn package(
    project: &dyn ExportHost,
    relative: &str,
    _web: &Path,
    output: &Path,
    mut config: engine_desktop::DesktopConfig,
    sdk: &Path,
    platform: IosPlatform,
) -> Result<Value, CliError> {
    if relative.ends_with(".world.json") {
        return Err(CliError::new(
            "ios_content",
            "Initial iOS export supports single scenes",
            json!({}),
        ));
    }
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
    let staging = parent.join(format!(".engine-ios-{}", Uuid::new_v4()));
    fs::create_dir(&staging).map_err(|e| CliError::io(&staging, e))?;
    let result = (|| {
        let resources = staging.join("resources");
        fs::create_dir(&resources).map_err(|e| CliError::io(&resources, e))?;
        let player = resources.join("player");
        let exported = project.export_bundled_native_content(relative, &player)?;
        if exported["manifest"]["entry_kind"] != "scene" {
            return Err(CliError::new(
                "ios_content",
                "Initial iOS export supports single scenes",
                json!({}),
            ));
        }
        prepare_native_content(&player, &exported)?;
        config.payloads = payload_index(&player)?;
        config
            .validate()
            .map_err(|e| CliError::new("ios_content", e, json!({})))?;
        atomic_write_new(
            &resources.join("desktop.json"),
            &serde_json::to_vec_pretty(&config).map_err(engine_cli_core::serialization_error)?,
        )?;
        let build = engine_cli_toolchain::build_ios_player(project.root(), sdk, platform)?;
        if let Some(expected) = exported["manifest"]["application_build"]["source_hash"].as_str()
            && build["application_source_hash"].as_str() != Some(expected)
        {
            return Err(CliError::new(
                "ios_build_changed",
                "iOS build no longer matches exported application content",
                json!({}),
            ));
        }
        let executable = Path::new(
            build["executable"]
                .as_str()
                .ok_or_else(|| CliError::new("ios_build", "Missing executable", json!({})))?,
        );
        if bounded_file_digest(executable, 128 * 1024 * 1024)?.0 != build["sha256"] {
            return Err(CliError::new(
                "ios_build",
                "iOS executable changed after build",
                json!({}),
            ));
        }
        engine_cli_toolchain::package_ios_app(sdk, &staging, executable, platform)?;
        let payloads = payload_index(&staging.join("Game.app"))?;
        let manifest = json!({"format_version":1,"package_kind":"ios_player","runtime":"native","target":"ios","platform":platform,"architecture":"arm64","minimum_os":"16.0","signing":if platform == IosPlatform::Simulator {"ad-hoc"}else{"unsigned"},"app_id":config.app_id,"app_name":config.app_name,"app":"Game.app","payloads":payloads,"build":build,"content":exported["manifest"],"acceptance":"not_run"});
        atomic_write_new(
            &staging.join("export-manifest.json"),
            &serde_json::to_vec_pretty(&manifest).map_err(engine_cli_core::serialization_error)?,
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
