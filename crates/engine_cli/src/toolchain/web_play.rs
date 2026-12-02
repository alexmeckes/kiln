//! Launch a dev player without selecting a different build in Studio.
use super::{
    BuildProfile, build_profile, call_application, executable_name, guard_build_selection,
    manifest, require_unchanged_inputs, saved_profile_status, verified_build,
};
use crate::{
    CliError,
    export::WebShell,
    play::{self, Payloads},
    project::{Project, package::Destination},
};
use serde_json::{Value, json};
use std::{fs, path::Path};

/// Stage a standalone player from the game's dev publication without changing
/// the selected preview. Scene admission must run inside that game's factory.
pub(crate) fn prepare(root: &Path, scene: &str) -> Result<Payloads, CliError> {
    let build = build_profile(root, BuildProfile::Dev, false)?;
    let native = Path::new(build["native"].as_str().ok_or_else(|| {
        CliError::new(
            "build_missing",
            "Dev player requires a native application worker",
            json!({}),
        )
    })?);
    let pin = &build["build_id"];
    let request = json!({"path":scene,"build_id":pin});
    let reply = match call_application(native, root, "dev_web_play_package", &request) {
        Ok(reply) => reply,
        // Projects can point at an older SDK. Only an unsupported operation
        // selects the old transfer; an admission or integrity error is final.
        Err(error)
            if error.code == "unknown_operation"
                && error.details["operation"] == "dev_web_play_package" =>
        {
            return play::from_temporary_export(|output| {
                call_application(
                    native,
                    root,
                    "dev_web_play",
                    &json!({"path":scene,"build_id":pin,"output":output}),
                )
            });
        }
        Err(error) => return Err(error),
    };
    let package = serde_json::from_value(reply).map_err(crate::serialization_error)?;
    let web = Path::new(
        build["web"]
            .as_str()
            .expect("verified publication web path"),
    );
    let wasm = build["provenance"]["payloads"]["wasm"]
        .as_str()
        .expect("verified Wasm digest");
    play::package::load(&Project::open(root)?, web, package, wasm)
}

pub(super) fn stage_pinned(
    project: &Project,
    scene: &str,
    output: Destination<'_>,
    expected_id: &str,
) -> Result<Value, CliError> {
    // A concurrent build can publish between dispatch and worker startup.
    // Pin the verified publication before taking the staging body's authored guard.
    let (root, manifest) = manifest(project.root())?;
    let _guard = guard_build_selection(&root)?;
    let build = saved_profile_status(&root, BuildProfile::Dev);
    if build["status"] != "ready" || build["build_id"] != expected_id || build["profile"] != "dev" {
        return Err(CliError::new(
            "build_inputs_changed",
            "Dev publication changed before play; retry",
            json!({"expected":expected_id}),
        ));
    }
    let bundle = verified_build(&root, &build)?;
    let native = bundle.join(executable_name("engine_project"));
    if std::env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(|e| CliError::io(&native, e))?
        != native
    {
        return Err(CliError::new(
            "build_inputs_changed",
            "Dev play worker differs from the pinned publication",
            json!({"build_id":expected_id}),
        ));
    }
    require_unchanged_inputs(
        &root,
        &manifest,
        BuildProfile::Dev,
        build["source_hash"].as_str().unwrap_or_default(),
    )?;
    project.stage_web_build(
        scene,
        &bundle.join("web"),
        output,
        WebShell::Dev,
        Some(&build),
    )
}
