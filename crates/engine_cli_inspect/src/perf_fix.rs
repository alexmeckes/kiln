//! Guarded, zero-compile `Cargo.toml` performance profile auto-fixer
//! backing `kiln perf-fix [--dry-run]` and MCP `engine_perf_fix`.
//!
//! Surgically patches `[profile.release]` and `[profile.wasm-release]` inside a project's
//! `Cargo.toml` without disturbing comments, dependencies, or formatting, validating the
//! patched TOML before writing atomically with LF-only line endings. Never mutates
//! `engine.toml` physics flags blindly — any `physics_solver_stripping` advisory is
//! surfaced clearly under `remaining_advisories`.

use crate::{
    CliError,
    doctor::performance,
    project::confined_path,
    store::{atomic_write, read_bounded},
};
use serde_json::{Value, json};
use std::{fs, path::Path};

const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

/// Inspect and optionally patch `Cargo.toml` release/wasm-release profiles in `project_root`.
pub fn apply_perf_fix(project_root: &Path, dry_run: bool) -> Result<Value, CliError> {
    let root = fs::canonicalize(project_root).map_err(|err| CliError::io(project_root, err))?;
    if !root.is_dir() {
        return Err(CliError::new(
            "invalid_project_root",
            format!(
                "Project root is not a directory: {}",
                project_root.display()
            ),
            json!({ "project": project_root }),
        ));
    }

    let candidate = confined_path(&root, "Cargo.toml", true)?;
    match fs::metadata(&candidate) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            return Err(CliError::new(
                "perf_fix_missing_cargo_toml",
                "Cargo.toml is not a regular file in project root",
                json!({ "file": "Cargo.toml" }),
            ));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(CliError::new(
                "perf_fix_missing_cargo_toml",
                "No Cargo.toml found in project root",
                json!({ "file": "Cargo.toml" }),
            ));
        }
        Err(err) => return Err(CliError::io(&candidate, err)),
    }

    let cargo_path = confined_path(&root, "Cargo.toml", false)?;
    let raw_bytes = read_bounded(&cargo_path, MAX_MANIFEST_BYTES)?;
    let original = String::from_utf8(raw_bytes).map_err(|err| {
        CliError::new(
            "invalid_cargo_toml",
            format!("Cargo.toml is not valid UTF-8: {err}"),
            json!({ "file": "Cargo.toml" }),
        )
    })?;

    let before = performance::audit(&root);
    let (patched, changes) = patch_cargo_toml(&original)?;
    let changed = !changes.is_empty();

    // Fail closed if the patched text would not parse as valid TOML.
    if changed {
        toml::from_str::<toml::Value>(&patched).map_err(|err| {
            CliError::new(
                "perf_fix_invalid_result",
                format!("Patched Cargo.toml failed TOML validation (disk untouched): {err}"),
                json!({ "file": "Cargo.toml" }),
            )
        })?;
    }

    let after = if !changed {
        before.clone()
    } else if dry_run {
        performance::audit_with_cargo_text(&root, Some(&patched))
    } else {
        atomic_write(&cargo_path, patched.as_bytes())?;
        performance::audit(&root)
    };

    let remaining_advisories: Vec<Value> = after
        .checks
        .iter()
        .filter(|check| check.status == "advisory")
        .map(|check| {
            json!({
                "id": check.id,
                "file": check.file,
                "summary": check.summary,
                "recommendation": check.recommendation,
            })
        })
        .collect();

    Ok(json!({
        "dry_run": dry_run,
        "changed": changed,
        "file": "Cargo.toml",
        "changes": changes,
        "remaining_advisories": remaining_advisories,
        "before": before,
        "after": after,
    }))
}

fn patch_cargo_toml(original: &str) -> Result<(String, Vec<String>), CliError> {
    let normalized = original.replace("\r\n", "\n");
    let doc: toml::Value = toml::from_str(&normalized).map_err(|err| {
        CliError::new(
            "invalid_cargo_toml",
            format!("Could not parse Cargo.toml: {err}"),
            json!({ "file": "Cargo.toml" }),
        )
    })?;

    let mut lines: Vec<String> = normalized.split('\n').map(ToOwned::to_owned).collect();
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }

    let mut changes: Vec<String> = Vec::new();

    // 1. Inspect and surgically patch [profile.release].
    let release_table = doc
        .get("profile")
        .and_then(|p| p.get("release"))
        .and_then(toml::Value::as_table);

    match release_table {
        Some(table) => {
            let mut desired: Vec<(&'static str, &'static str)> = Vec::new();
            if !opt_level_is_3(table.get("opt-level")) {
                desired.push(("opt-level", "3"));
            }
            if !lto_is_enabled(table.get("lto")) {
                desired.push(("lto", "\"thin\""));
            }
            if table.get("codegen-units").is_none() {
                desired.push(("codegen-units", "16"));
            }
            if !strip_is_enabled(table.get("strip")) {
                desired.push(("strip", "\"debuginfo\""));
            }

            if !desired.is_empty() {
                if let Some((sec_start, sec_end)) = find_section(&lines, "profile.release") {
                    patch_existing_section(&mut lines, sec_start, sec_end, &desired, &mut changes);
                } else {
                    append_profile_release(&mut lines, &desired, &mut changes);
                }
            }
        }
        None => {
            let desired = [
                ("opt-level", "3"),
                ("lto", "\"thin\""),
                ("codegen-units", "16"),
                ("strip", "\"debuginfo\""),
            ];
            append_profile_release(&mut lines, &desired, &mut changes);
        }
    }

    // 2. Append [profile.wasm-release] if missing.
    let has_wasm_release = doc
        .get("profile")
        .and_then(|p| p.get("wasm-release"))
        .and_then(toml::Value::as_table)
        .is_some();
    if !has_wasm_release {
        if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push("[profile.wasm-release]".into());
        lines.push("inherits = \"release\"".into());
        lines.push("opt-level = \"s\"".into());
        lines.push("lto = true".into());
        lines.push("codegen-units = 1".into());
        lines.push("strip = \"symbols\"".into());
        changes.push(
            "Added [profile.wasm-release] (inherits = \"release\", opt-level = \"s\", lto = true, codegen-units = 1, strip = \"symbols\")"
                .into(),
        );
    }

    if changes.is_empty() {
        return Ok((normalized, changes));
    }

    let mut out = lines.join("\n");
    out.push('\n');
    Ok((out, changes))
}

fn append_profile_release(
    lines: &mut Vec<String>,
    desired: &[(&'static str, &'static str)],
    changes: &mut Vec<String>,
) {
    if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.push(String::new());
    }
    lines.push("[profile.release]".into());
    for (key, value) in desired {
        lines.push(format!("{key} = {value}"));
    }
    changes.push(format!(
        "Added [profile.release] ({})",
        desired
            .iter()
            .map(|(k, v)| format!("{k} = {v}"))
            .collect::<Vec<_>>()
            .join(", ")
    ));
}

fn patch_existing_section(
    lines: &mut Vec<String>,
    sec_start: usize,
    sec_end: usize,
    desired: &[(&'static str, &'static str)],
    changes: &mut Vec<String>,
) {
    let mut to_insert: Vec<(&'static str, &'static str)> = Vec::new();
    for &(key, value) in desired {
        let mut updated = false;
        for line in &mut lines[(sec_start + 1)..sec_end] {
            if let Some((lhs, comment)) = parse_assignment_key(line)
                && lhs == key
            {
                let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
                *line = match comment {
                    Some(c) => format!("{indent}{key} = {value} {c}"),
                    None => format!("{indent}{key} = {value}"),
                };
                changes.push(format!("Updated [profile.release] {key} = {value}"));
                updated = true;
                break;
            }
        }
        if !updated {
            to_insert.push((key, value));
        }
    }

    if !to_insert.is_empty() {
        let mut insert_at = sec_start + 1;
        for (idx, line) in lines.iter().enumerate().take(sec_end).skip(sec_start + 1) {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('#') {
                insert_at = idx + 1;
            }
        }
        for (offset, (key, value)) in to_insert.into_iter().enumerate() {
            lines.insert(insert_at + offset, format!("{key} = {value}"));
            changes.push(format!("Added [profile.release] {key} = {value}"));
        }
    }
}

fn find_section(lines: &[String], target: &str) -> Option<(usize, usize)> {
    let mut start = None;
    for (idx, line) in lines.iter().enumerate() {
        let Some(header) = parse_section_header(line) else {
            continue;
        };
        if let Some(s) = start {
            return Some((s, idx));
        }
        if header == target {
            start = Some(idx);
        }
    }
    start.map(|s| (s, lines.len()))
}

fn parse_section_header(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if !trimmed.starts_with('[') || trimmed.starts_with("[[") {
        return None;
    }
    let without_comment = strip_inline_comment(trimmed).trim();
    let inner = without_comment.strip_prefix('[')?.strip_suffix(']')?;
    let normalized = inner
        .split('.')
        .map(str::trim)
        .collect::<Vec<_>>()
        .join(".");
    Some(normalized)
}

fn parse_assignment_key(line: &str) -> Option<(&str, Option<&str>)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
        return None;
    }
    let eq_idx = trimmed.find('=')?;
    let key = trimmed[..eq_idx].trim();
    let rhs = &trimmed[(eq_idx + 1)..];
    let comment = find_inline_comment(rhs);
    Some((key, comment))
}

fn strip_inline_comment(text: &str) -> &str {
    match find_inline_comment(text) {
        Some(comment) => &text[..(text.len() - comment.len())],
        None => text,
    }
}

fn find_inline_comment(text: &str) -> Option<&str> {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '#' => return Some(&text[idx..]),
            _ => {}
        }
    }
    None
}

fn opt_level_is_3(val: Option<&toml::Value>) -> bool {
    match val {
        Some(toml::Value::Integer(3)) => true,
        Some(toml::Value::String(s)) => s == "3",
        _ => false,
    }
}

fn lto_is_enabled(val: Option<&toml::Value>) -> bool {
    match val {
        Some(toml::Value::Boolean(true)) => true,
        Some(toml::Value::String(s)) => matches!(s.as_str(), "thin" | "fat"),
        _ => false,
    }
}

fn strip_is_enabled(val: Option<&toml::Value>) -> bool {
    match val {
        Some(toml::Value::Boolean(true)) => true,
        Some(toml::Value::String(s)) => matches!(s.as_str(), "debuginfo" | "symbols"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perf_fix_dry_run_apply_preserves_comments_is_idempotent_and_rejects_missing() {
        // 1. Missing Cargo.toml returns clean CliError.
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            apply_perf_fix(empty.path(), true).unwrap_err().code,
            "perf_fix_missing_cargo_toml"
        );

        // 2. Suboptimal Cargo.toml with comments and custom settings.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let original = "# Top-level comment\n[workspace]\nmembers = [\"game\"]\n\n# Keep my release comment\n[profile.release]\nopt-level = \"s\" # was size-tuned\nlto = \"thin\"\npanic = \"abort\"\n";
        fs::write(root.join("Cargo.toml"), original).unwrap();
        fs::write(
            root.join("engine.toml"),
            "format_version = 1\nname = \"FixDemo\"\nentry_scene = \"scenes/main.scene.json\"\n",
        )
        .unwrap();

        // Dry run previews changes and after-audit WITHOUT modifying Cargo.toml on disk.
        let dry = apply_perf_fix(root, true).unwrap();
        assert_eq!(dry["dry_run"], true);
        assert_eq!(dry["changed"], true);
        assert_eq!(dry["file"], "Cargo.toml");
        assert_eq!(dry["before"]["advisory_count"], 3);
        assert_eq!(dry["after"]["advisory_count"], 1);
        assert_eq!(
            dry["remaining_advisories"][0]["id"],
            "physics_solver_stripping"
        );
        assert_eq!(
            fs::read_to_string(root.join("Cargo.toml")).unwrap(),
            original
        );

        // Real apply writes Cargo.toml atomically, LF-only, preserving comments & panic = "abort".
        let applied = apply_perf_fix(root, false).unwrap();
        assert_eq!(applied["dry_run"], false);
        assert_eq!(applied["changed"], true);
        assert_eq!(applied["after"]["advisory_count"], 1);

        let disk_bytes = fs::read(root.join("Cargo.toml")).unwrap();
        assert!(
            !disk_bytes.contains(&b'\r'),
            "Cargo.toml must remain LF-only"
        );
        let disk_text = String::from_utf8(disk_bytes).unwrap();
        assert!(disk_text.contains("# Top-level comment"));
        assert!(disk_text.contains("# Keep my release comment"));
        assert!(disk_text.contains("opt-level = 3 # was size-tuned"));
        assert!(disk_text.contains("panic = \"abort\""));
        assert!(disk_text.contains("codegen-units = 16"));
        assert!(disk_text.contains("codegen-units = 1\n"));
        assert!(disk_text.contains("strip = \"debuginfo\""));
        assert!(disk_text.contains("[profile.wasm-release]"));
        assert!(disk_text.contains("opt-level = \"s\""));
        assert!(toml::from_str::<toml::Value>(&disk_text).is_ok());

        // Second run is strictly idempotent (changed: false).
        let second = apply_perf_fix(root, false).unwrap();
        assert_eq!(second["changed"], false);
        assert_eq!(second["changes"], json!([]));
        assert_eq!(second["after"]["advisory_count"], 1);
    }

    #[test]
    fn perf_fix_appends_both_profiles_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        fs::write(
            root.join("engine.toml"),
            "format_version = 1\nname = \"CleanFix\"\nentry_scene = \"scenes/main.scene.json\"\n\n[build]\nphysics2d = false\nphysics3d = true\n",
        )
        .unwrap();

        let applied = apply_perf_fix(root, false).unwrap();
        assert_eq!(applied["changed"], true);
        assert_eq!(applied["before"]["advisory_count"], 2);
        assert_eq!(applied["after"]["status"], "ok");
        assert_eq!(applied["after"]["advisory_count"], 0);
        assert_eq!(applied["remaining_advisories"], json!([]));
    }
}
