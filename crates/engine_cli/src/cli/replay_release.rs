use crate::{CliError, toolchain};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) fn require_selected_release(root: &Path, build: &Value) -> Result<(), CliError> {
    let profile = build["profile"].as_str();
    let status = build["status"].as_str();
    let stale = build["stale"].as_bool().unwrap_or(true);
    let native_only = build["provenance"]["native_only"] == true;
    let source_matches =
        build["current_source_hash"] == build["source_hash"] && !build["source_hash"].is_null();
    let identities_match =
        build["current_identities"] == build["identities"] && !build["identities"].is_null();
    if profile == Some("release")
        && status == Some("ready")
        && !stale
        && !native_only
        && source_matches
        && identities_match
    {
        return Ok(());
    }
    let message = if native_only {
        "Selected release is native-only; select a paired native+Wasm release with `engine build --profile release --project PROJECT`"
    } else if !source_matches || !identities_match || stale {
        "Selected release is stale or source/identities changed; rebuild with `engine build --profile release --project PROJECT`"
    } else {
        "Select a current paired release with `engine build --profile release --project PROJECT`"
    };
    Err(CliError::new(
        "release_not_selected",
        message,
        json!({
            "profile": build["profile"],
            "status": build["status"],
            "stale": build["stale"],
            "native_only": native_only,
            "command": ["engine", "build", "--profile", "release", "--project", root],
        }),
    ))
}

fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

pub(crate) fn validate_replay_output_location(root: &Path, output: &Path) -> Result<(), CliError> {
    let abs_output = if output.is_absolute() {
        normalize_lexical(output)
    } else {
        let cwd = std::env::current_dir().map_err(|error| CliError::io(output, error))?;
        normalize_lexical(&cwd.join(output))
    };
    let abs_root = normalize_lexical(root);
    let Ok(rel) = abs_output.strip_prefix(&abs_root) else {
        return Ok(());
    };
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let allowed = (parts.len() >= 3 && parts[0] == ".engine" && parts[1] == "evidence")
        || (parts.len() >= 2 && parts[0] == "test-results");
    if !allowed {
        return Err(CliError::new(
            "invalid_replay_output",
            "Write replay evidence outside the project or under .engine/evidence/ or test-results/",
            json!({"path": output}),
        ));
    }
    Ok(())
}

/// Resolve a project-relative output path for MCP/HTTP `replay-release`,
/// restricting writes strictly to fresh subdirectories of `.engine/evidence/` or `test-results/`.
pub(crate) fn resolve_replay_evidence_path(
    root: &Path,
    relative: &str,
) -> Result<PathBuf, CliError> {
    use std::path::Component;
    let path = Path::new(relative);
    if relative.is_empty()
        || relative.contains('\\')
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(CliError::new(
            "invalid_replay_output",
            "Use a project-relative path under .engine/evidence/ or test-results/",
            json!({"path": relative}),
        ));
    }
    let parts: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let (prefix_len, allowed) =
        if parts.len() >= 3 && parts[0] == ".engine" && parts[1] == "evidence" {
            (2, true)
        } else if parts.len() >= 2 && parts[0] == "test-results" {
            (1, true)
        } else {
            (0, false)
        };
    if !allowed || parts[prefix_len..].iter().any(|part| part.starts_with('.')) {
        return Err(CliError::new(
            "invalid_replay_output",
            "Use a project-relative path under .engine/evidence/ or test-results/",
            json!({"path": relative}),
        ));
    }
    let mut full = root.to_path_buf();
    for part in &parts {
        full.push(part);
        if let Ok(meta) = fs::symlink_metadata(&full)
            && meta.file_type().is_symlink()
        {
            return Err(CliError::new(
                "invalid_replay_output",
                "Symlink paths are not permitted for replay evidence",
                json!({"path": relative}),
            ));
        }
    }
    Ok(full)
}

/// Replay the currently selected paired release build across native and Wasm
/// via `scripts/verify-simulation.mjs --current-release` without rebuilding.
pub fn run_replay_release(
    project: &Path,
    output: Option<&Path>,
    gzip_snapshots: bool,
    node: &str,
) -> Result<Value, CliError> {
    let (root, manifest) = toolchain::manifest(project)?;
    let build = toolchain::status(&root)?;
    require_selected_release(&root, &build)?;
    let script = manifest.engine_path.join("scripts/verify-simulation.mjs");
    if !script.is_file() {
        return Err(CliError::new(
            "replay_unavailable",
            "Project SDK is missing scripts/verify-simulation.mjs",
            json!({"path": script}),
        ));
    }
    let output_dir = match output {
        Some(path) => {
            if fs::symlink_metadata(path).is_ok() {
                return Err(CliError::new(
                    "replay_output_exists",
                    "Replay requires a fresh output directory; choose another --output or move the old one aside",
                    json!({"path": path}),
                ));
            }
            validate_replay_output_location(&root, path)?;
            path.to_path_buf()
        }
        None => {
            let evidence_root = root.join(".engine/evidence");
            fs::create_dir_all(&evidence_root).map_err(|e| CliError::io(&evidence_root, e))?;
            evidence_root.join(format!("replay-release-{}", uuid::Uuid::new_v4().simple()))
        }
    };
    let mut command = std::process::Command::new(node);
    command
        .arg(&script)
        .arg("--current-release")
        .arg("--project")
        .arg(&root)
        .arg("--output")
        .arg(&output_dir);
    if gzip_snapshots {
        command.arg("--gzip-snapshots");
    }
    let child = command.output().map_err(|error| {
        CliError::new(
            "replay_launch_failed",
            format!("Could not start {node} for release replay: {error}"),
            json!({"node": node, "script": script}),
        )
    })?;
    let stdout = String::from_utf8_lossy(&child.stdout);
    let stderr = String::from_utf8_lossy(&child.stderr);
    let parsed: Option<Value> = serde_json::from_str(stdout.trim()).ok();
    if child.status.success()
        && let Some(summary) = &parsed
        && summary["passed"] == true
    {
        return Ok(json!({
            "passed": true,
            "build_id": build["build_id"],
            "source_hash": build["source_hash"],
            "output": output_dir,
            "report": summary["report"],
            "gzip_snapshots": gzip_snapshots,
        }));
    }
    let stderr_tail: String = stderr
        .chars()
        .rev()
        .take(4096)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let error_msg = parsed
        .as_ref()
        .and_then(|v| v["error"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Release replay failed (exit {:?})", child.status.code()));
    Err(CliError::new(
        "replay_release_failed",
        error_msg,
        json!({
            "build_id": build["build_id"],
            "output": output_dir,
            "exit_code": child.status.code(),
            "report": parsed.as_ref().and_then(|v| v.get("report")).cloned(),
            "diagnostic": parsed.as_ref().and_then(|v| v.get("diagnostic")).cloned(),
            "stderr_tail": stderr_tail,
        }),
    ))
}

#[cfg(test)]
mod replay_release_tests {
    use super::*;
    use crate::{Cli, Command, mcp};
    use clap::Parser;

    #[test]
    fn replay_release_cli_parsing_guards_and_output_confinement() {
        let parsed = Cli::try_parse_from([
            "engine",
            "replay-release",
            "--project",
            ".",
            "--output",
            ".engine/evidence/r1",
            "--gzip-snapshots",
        ])
        .unwrap();
        match parsed.command {
            Command::ReplayRelease(args) => {
                assert_eq!(args.output, Some(PathBuf::from(".engine/evidence/r1")));
                assert!(args.gzip_snapshots);
                assert_eq!(args.node, "node");
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let hash = "a".repeat(64);
        let identities = json!({"simulation": hash, "authoring": hash});
        let good = json!({
            "profile": "release",
            "status": "ready",
            "stale": false,
            "source_hash": hash,
            "current_source_hash": hash,
            "identities": identities,
            "current_identities": identities,
            "provenance": {"native_only": false}
        });
        require_selected_release(root, &good).unwrap();

        let mut dev = good.clone();
        dev["profile"] = json!("dev");
        assert_eq!(
            require_selected_release(root, &dev).unwrap_err().code,
            "release_not_selected"
        );
        let mut stale = good.clone();
        stale["stale"] = json!(true);
        assert_eq!(
            require_selected_release(root, &stale).unwrap_err().code,
            "release_not_selected"
        );
        let mut native_only = good.clone();
        native_only["provenance"]["native_only"] = json!(true);
        let err = require_selected_release(root, &native_only).unwrap_err();
        assert_eq!(err.code, "release_not_selected");
        assert!(err.message.contains("native-only"));
        let mut changed_source = good.clone();
        changed_source["current_source_hash"] = json!("b".repeat(64));
        assert_eq!(
            require_selected_release(root, &changed_source)
                .unwrap_err()
                .code,
            "release_not_selected"
        );

        // Output location confinement checks
        assert!(validate_replay_output_location(root, &root.join(".engine/evidence/run1")).is_ok());
        assert!(validate_replay_output_location(root, &root.join("test-results/run1")).is_ok());
        assert!(
            validate_replay_output_location(
                root,
                &root.parent().unwrap().join("outside-replay-out")
            )
            .is_ok()
        );
        assert_eq!(
            validate_replay_output_location(root, &root.join("scenes/run1"))
                .unwrap_err()
                .code,
            "invalid_replay_output"
        );
        assert_eq!(
            validate_replay_output_location(root, &root.join(".engine/builds/run1"))
                .unwrap_err()
                .code,
            "invalid_replay_output"
        );

        // MCP/HTTP relative evidence path confinement
        assert_eq!(
            resolve_replay_evidence_path(root, ".engine/evidence/run1").unwrap(),
            root.join(".engine/evidence/run1")
        );
        assert_eq!(
            resolve_replay_evidence_path(root, "test-results/run1").unwrap(),
            root.join("test-results/run1")
        );
        for bad in [
            "",
            "scenes/run1",
            "../outside",
            ".engine/evidence/.hidden",
            ".engine/builds/run1",
        ] {
            assert_eq!(
                resolve_replay_evidence_path(root, bad).unwrap_err().code,
                "invalid_replay_output",
                "expected rejection for {bad}"
            );
        }

        // MCP exposes kiln_replay_release in both full and compact definitions
        assert!(
            mcp::tool_definitions()
                .iter()
                .any(|t| t["name"] == "kiln_replay_release")
        );
        assert!(
            mcp::compact_tool_definitions()
                .iter()
                .any(|t| t["name"] == "kiln_replay_release")
        );
    }
}
