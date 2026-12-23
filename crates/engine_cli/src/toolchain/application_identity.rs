//! Check the compiled factory before publishing. Legacy factories must migrate
//! explicitly; silently dropping authoring provenance would weaken edit guards.
mod probe;
use super::{CliError, identity::Identities, progress::PhaseProgress};
use serde_json::{Value, json};
use std::{path::Path, process::Command, time::Duration};

pub(super) fn inspect() -> Result<Value, CliError> {
    let identities = engine_runtime::application_identities().map_err(crate::runtime_error)?;
    serde_json::to_value(identities).map_err(crate::serialization_error)
}

/// Capabilities of this exact compiled native worker, reported without opening a device.
#[derive(Debug, Default, serde::Deserialize)]
pub(super) struct NativeCapabilities {
    #[serde(default)]
    pub native_capture: bool,
}

pub(super) fn verify(
    root: &Path,
    native: &Path,
    expected: &Identities,
) -> Result<NativeCapabilities, CliError> {
    let _phase = PhaseProgress::start("application_identity");
    let mut command = Command::new(native);
    command
        .args(["project-operation", "--project"])
        .arg(root)
        .args(["--operation", "build_identity"]);
    engine_cli_toolchain::dylib::apply_child_library_path(&mut command, root, native);
    verify_command(command, native, expected, Duration::from_secs(30))
}

fn verify_command(
    command: Command,
    native: &Path,
    expected: &Identities,
    timeout: Duration,
) -> Result<NativeCapabilities, CliError> {
    let probe::Report {
        status,
        stdout,
        stderr,
        rejection,
    } = probe::run(command, timeout).map_err(|error| CliError::io(native, error))?;
    let response = serde_json::from_str::<Value>(&stdout.text).ok();
    if rejection.is_some()
        || !status.success()
        || stdout.truncated
        || stdout.invalid_utf8
        || stdout.read_error.is_some()
        || stderr.read_error.is_some()
        || response.as_ref().is_none_or(|value| value["ok"] != true)
    {
        return Err(CliError::new(
            "application_identity_probe",
            "Could not verify the compiled application identity",
            json!({"stdout":stdout,"stderr":stderr,"exit_code":status.code(),"reason":rejection,"timeout_ms":timeout.as_millis()}),
        ));
    }
    let result = response.expect("checked response")["result"].take();
    validate(&result, expected)?;
    serde_json::from_value(result).map_err(crate::serialization_error)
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

    #[cfg(unix)]
    fn fixture_ids() -> Identities {
        Identities {
            simulation: "sim".into(),
            authoring: "author".into(),
            presentation: String::new(),
            editor: String::new(),
            native: String::new(),
            wasm: String::new(),
        }
    }

    #[cfg(unix)]
    fn shell_probe(script: &str, timeout: Duration) -> Result<(), CliError> {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        verify_command(command, Path::new("sh"), &fixture_ids(), timeout).map(|_| ())
    }

    #[cfg(unix)]
    #[test]
    fn identity_deadline_applies_while_silent_or_continuously_writing() {
        for script in [
            "exec 1>&- 2>&-; exec sleep 3",
            "while :; do printf 'still registering\n' >&2; done",
        ] {
            let error = shell_probe(script, Duration::from_millis(200)).unwrap_err();
            assert_eq!(error.code, "application_identity_probe");
            assert_eq!(error.details["reason"], "timeout");
            let stderr = &error.details["stderr"];
            assert!(stderr["retained_bytes"].as_u64().unwrap() <= 16 * 1024);
        }
    }

    #[cfg(unix)]
    #[test]
    fn verbose_diagnostics_do_not_hide_an_identity_or_make_truncated_stdout_valid() {
        let valid =
            r#"printf '%s' '{"ok":true,"result":{"simulation":"sim","authoring":"author"}}'"#;
        let noisy = "head -c 70000 /dev/zero";
        let duration = Duration::from_secs(3);
        shell_probe(&format!("{noisy} >&2; {valid}"), duration).unwrap();
        let error = shell_probe(&format!("{noisy}; {valid}"), duration).unwrap_err();
        assert_eq!(error.code, "application_identity_probe");
        assert_eq!(error.details["stdout"]["truncated"], true);
        assert_eq!(error.details["stdout"]["retained_bytes"], 16 * 1024);
        let error = shell_probe(&format!("{valid}; exit 7"), duration).unwrap_err();
        assert_eq!(error.details["exit_code"], 7);
    }

    #[cfg(unix)]
    #[test]
    fn exited_identity_worker_with_inherited_output_cannot_publish() {
        use std::{
            fs,
            os::unix::fs::PermissionsExt,
            time::{Duration, Instant},
        };
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("worker");
        fs::write(
            &executable,
            r#"#!/bin/sh
sleep 3 &
printf '%s' '{"ok":true,"result":{"simulation":"sim","authoring":"author"}}'
"#,
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        let started = Instant::now();
        let probe = verify(dir.path(), &executable, &fixture_ids());
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "identity probe waited {elapsed:?} for inherited pipes: {probe:?}"
        );
        let error = probe.unwrap_err();
        assert_eq!(error.code, "application_identity_probe");
        assert_eq!(error.details["reason"], "output_deadline");
    }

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
