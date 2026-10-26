//! Check the compiled factory before publishing. Legacy factories must migrate
//! explicitly; silently dropping authoring provenance would weaken edit guards.
use super::{CliError, identity::Identities, output, progress::PhaseProgress};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Command, Stdio},
};

pub(super) fn inspect() -> Result<Value, CliError> {
    let runtime = engine_runtime::application_catalog().map_err(crate::runtime_error)?;
    let authoring =
        engine_runtime::application_authoring_catalog().map_err(crate::runtime_error)?;
    Ok(
        json!({"simulation":runtime["application_identity"], "authoring":authoring["authoring_identity"]}),
    )
}

pub(super) fn verify(root: &Path, native: &Path, expected: &Identities) -> Result<(), CliError> {
    let _phase = PhaseProgress::start("application_identity");
    let mut child = Command::new(native)
        .args(["project-operation", "--project"])
        .arg(root)
        .args(["--operation", "build_identity"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| CliError::io(native, error))?;
    let stderr = child.stderr.take().expect("piped stderr");
    let reader = match std::thread::Builder::new()
        .name("identity-stderr".into())
        .spawn(move || output::capture_stream(stderr, 16 * 1024))
    {
        Ok(reader) => reader,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(CliError::io(native, error));
        }
    };
    let stdout = output::capture_stream(child.stdout.take().expect("piped stdout"), 16 * 1024);
    if stdout.read_error.is_some() {
        let _ = child.kill();
    }
    let status = child.wait();
    if status.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let stderr = reader.join().map_err(|_| {
        CliError::new(
            "application_identity_probe",
            "Identity stderr reader failed",
            json!({}),
        )
    })?;
    let status = status.map_err(|error| CliError::io(native, error))?;
    let response = serde_json::from_str::<Value>(&stdout.text).ok();
    if !status.success()
        || stdout.truncated
        || stdout.invalid_utf8
        || stdout.read_error.is_some()
        || stderr.read_error.is_some()
        || response.as_ref().is_none_or(|value| value["ok"] != true)
    {
        return Err(CliError::new(
            "application_identity_probe",
            "Could not verify the compiled application identity",
            json!({"stdout":stdout,"stderr":stderr,"exit_code":status.code()}),
        ));
    }
    validate(&response.expect("checked response")["result"], expected)
}

pub(super) fn validate(actual: &Value, expected: &Identities) -> Result<(), CliError> {
    if actual["simulation"] != expected.simulation || actual["authoring"] != expected.authoring {
        return Err(CliError::new(
            "application_identity_mismatch",
            "Bind both compiled identities in game::application before returning its builder",
            json!({"expected":{"simulation":expected.simulation,"authoring":expected.authoring},"actual":actual,
                "repair":"builder.set_application_identity(env!(\"ENGINE_PROJECT_BUILD_ID\"))?; builder.set_authoring_identity(env!(\"ENGINE_PROJECT_AUTHORING_ID\"))?;"}),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_stale_and_crossed_factory_identities_cannot_publish() {
        let expected = Identities {
            simulation: "a".repeat(64),
            authoring: "b".repeat(64),
            presentation: String::new(),
            editor: String::new(),
            native: String::new(),
            wasm: String::new(),
        };
        assert!(
            validate(
                &json!({"simulation":expected.simulation,"authoring":expected.authoring}),
                &expected
            )
            .is_ok()
        );
        for actual in [
            json!({"simulation":expected.simulation}),
            json!({"simulation":expected.simulation,"authoring":"c".repeat(64)}),
            json!({"simulation":expected.authoring,"authoring":expected.simulation}),
        ] {
            let error = validate(&actual, &expected).unwrap_err();
            assert_eq!(error.code, "application_identity_mismatch");
            assert_eq!(error.details["actual"], actual);
            assert!(
                error.details["repair"]
                    .as_str()
                    .unwrap()
                    .contains("set_authoring_identity")
            );
        }
    }
}
