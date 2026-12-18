//! Zero-compile static performance readiness audit for `kiln doctor`.
//!
//! Inspects `Cargo.toml` (`[profile.release]`, `[profile.wasm-release]`) and
//! `engine.toml` (`[build]` `physics2d` / `physics3d`) to emit non-blocking
//! `"ok"` / `"advisory"` hints under `observations.performance_readiness`
//! without ever failing or altering `doctor`'s pass/fail contracts.

use super::report::Report;
use serde::Serialize;
use serde_json::{Value, json};
use std::{fs, path::Path};

const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct PerformanceCheck {
    pub id: &'static str,
    pub status: &'static str,
    pub file: &'static str,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommendation: Option<String>,
    pub details: Value,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct PerformanceReadiness {
    pub status: &'static str,
    pub advisory_count: usize,
    pub checks: Vec<PerformanceCheck>,
}

/// Evaluate static performance readiness for `root` without compiling or mutating files.
pub fn audit(root: &Path) -> PerformanceReadiness {
    audit_with_cargo_text(root, None)
}

/// Evaluate static performance readiness for `root`, optionally substituting an in-memory
/// `Cargo.toml` text (used by `kiln perf-fix --dry-run` to preview the exact post-fix audit).
pub(crate) fn audit_with_cargo_text(
    root: &Path,
    cargo_toml_override: Option<&str>,
) -> PerformanceReadiness {
    let cargo_toml = match cargo_toml_override {
        Some(text) => match toml::from_str::<toml::Value>(text) {
            Ok(value) => ManifestRead::Parsed(value),
            Err(err) => ManifestRead::Unreadable(err.to_string()),
        },
        None => read_toml_bounded(&root.join("Cargo.toml")),
    };
    let engine_toml = read_toml_bounded(&root.join("engine.toml"));

    let checks = vec![
        check_desktop_release_profile(&cargo_toml),
        check_wasm_release_profile(&cargo_toml),
        check_physics_solver_stripping(&engine_toml),
    ];

    let advisory_count = checks.iter().filter(|c| c.status == "advisory").count();
    let status = if advisory_count == 0 {
        "ok"
    } else {
        "advisory"
    };

    PerformanceReadiness {
        status,
        advisory_count,
        checks,
    }
}

pub(super) fn check(root: &Path, report: &mut Report) {
    let readiness = audit(root);
    report
        .coverage
        .insert("performance_readiness".into(), "passed");
    if let Ok(value) = serde_json::to_value(&readiness) {
        report
            .observations
            .insert("performance_readiness".into(), value);
    }
}

enum ManifestRead {
    Missing,
    Unreadable(String),
    Parsed(toml::Value),
}

fn read_toml_bounded(path: &Path) -> ManifestRead {
    let Ok(meta) = fs::metadata(path) else {
        return ManifestRead::Missing;
    };
    if !meta.is_file() {
        return ManifestRead::Missing;
    }
    if meta.len() > MAX_MANIFEST_BYTES {
        return ManifestRead::Unreadable(format!(
            "exceeds {MAX_MANIFEST_BYTES}-byte static inspection cap"
        ));
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => return ManifestRead::Unreadable(err.to_string()),
    };
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => return ManifestRead::Unreadable(err.to_string()),
    };
    match toml::from_str::<toml::Value>(&text) {
        Ok(value) => ManifestRead::Parsed(value),
        Err(err) => ManifestRead::Unreadable(err.to_string()),
    }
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

fn toml_scalar_json(val: Option<&toml::Value>) -> Value {
    match val {
        Some(toml::Value::Integer(n)) => json!(n),
        Some(toml::Value::Boolean(b)) => json!(b),
        Some(toml::Value::String(s)) => json!(s),
        _ => Value::Null,
    }
}

fn check_desktop_release_profile(cargo: &ManifestRead) -> PerformanceCheck {
    match cargo {
        ManifestRead::Missing => PerformanceCheck {
            id: "desktop_release_profile",
            status: "advisory",
            file: "Cargo.toml",
            summary: "No workspace Cargo.toml found; standalone native exports will inject default opt-level=3 release settings.".into(),
            recommendation: Some(
                "Add a workspace Cargo.toml with [profile.release] opt-level = 3, lto = \"thin\", codegen-units = 1, strip = \"debuginfo\".".into(),
            ),
            details: json!({
                "has_cargo_toml": false,
                "has_profile_release": false,
                "opt_level": Value::Null,
                "lto": Value::Null,
                "strip": Value::Null,
            }),
        },
        ManifestRead::Unreadable(reason) => PerformanceCheck {
            id: "desktop_release_profile",
            status: "advisory",
            file: "Cargo.toml",
            summary: format!("Could not parse Cargo.toml for release profile inspection: {reason}."),
            recommendation: Some(
                "Ensure Cargo.toml is valid TOML with [profile.release] opt-level = 3, lto = \"thin\", strip = \"debuginfo\".".into(),
            ),
            details: json!({
                "has_cargo_toml": true,
                "parse_error": reason,
            }),
        },
        ManifestRead::Parsed(doc) => {
            let release = doc
                .get("profile")
                .and_then(|p| p.get("release"))
                .and_then(toml::Value::as_table);
            let Some(table) = release else {
                return PerformanceCheck {
                    id: "desktop_release_profile",
                    status: "advisory",
                    file: "Cargo.toml",
                    summary: "Cargo.toml omits [profile.release]; native desktop builds miss thin LTO, codegen-units=1, and debuginfo stripping.".into(),
                    recommendation: Some(
                        "Add [profile.release] with opt-level = 3, lto = \"thin\", codegen-units = 1, and strip = \"debuginfo\".".into(),
                    ),
                    details: json!({
                        "has_cargo_toml": true,
                        "has_profile_release": false,
                        "opt_level": Value::Null,
                        "lto": Value::Null,
                        "strip": Value::Null,
                    }),
                };
            };

            let opt_val = table.get("opt-level");
            let lto_val = table.get("lto");
            let strip_val = table.get("strip");
            let opt_ok = opt_level_is_3(opt_val);
            let lto_ok = lto_is_enabled(lto_val);
            let strip_ok = strip_is_enabled(strip_val);

            let mut missing = Vec::new();
            if !opt_ok {
                missing.push("opt-level = 3");
            }
            if !lto_ok {
                missing.push("lto = \"thin\" (or true)");
            }
            if !strip_ok {
                missing.push("strip = \"debuginfo\" (or \"symbols\")");
            }

            if missing.is_empty() {
                PerformanceCheck {
                    id: "desktop_release_profile",
                    status: "ok",
                    file: "Cargo.toml",
                    summary: "[profile.release] enables opt-level=3, LTO, and symbol/debuginfo stripping for peak native desktop speed.".into(),
                    recommendation: None,
                    details: json!({
                        "has_cargo_toml": true,
                        "has_profile_release": true,
                        "opt_level": toml_scalar_json(opt_val),
                        "lto": toml_scalar_json(lto_val),
                        "strip": toml_scalar_json(strip_val),
                    }),
                }
            } else {
                PerformanceCheck {
                    id: "desktop_release_profile",
                    status: "advisory",
                    file: "Cargo.toml",
                    summary: format!(
                        "[profile.release] is missing recommended desktop performance settings: {}.",
                        missing.join(", ")
                    ),
                    recommendation: Some(format!(
                        "Set {} under [profile.release] in Cargo.toml (keep size-tuned opt-level = \"s\" in [profile.wasm-release]).",
                        missing.join(", ")
                    )),
                    details: json!({
                        "has_cargo_toml": true,
                        "has_profile_release": true,
                        "opt_level": toml_scalar_json(opt_val),
                        "lto": toml_scalar_json(lto_val),
                        "strip": toml_scalar_json(strip_val),
                        "missing": missing,
                    }),
                }
            }
        }
    }
}

fn check_wasm_release_profile(cargo: &ManifestRead) -> PerformanceCheck {
    match cargo {
        ManifestRead::Parsed(doc) => {
            let wasm_profile = doc
                .get("profile")
                .and_then(|p| p.get("wasm-release"))
                .and_then(toml::Value::as_table);
            if let Some(table) = wasm_profile {
                PerformanceCheck {
                    id: "wasm_release_profile",
                    status: "ok",
                    file: "Cargo.toml",
                    summary: "[profile.wasm-release] is configured to keep web Wasm exports compact independently of desktop opt-level=3.".into(),
                    recommendation: None,
                    details: json!({
                        "has_profile_wasm_release": true,
                        "opt_level": toml_scalar_json(table.get("opt-level")),
                        "lto": toml_scalar_json(table.get("lto")),
                        "strip": toml_scalar_json(table.get("strip")),
                    }),
                }
            } else {
                PerformanceCheck {
                    id: "wasm_release_profile",
                    status: "advisory",
                    file: "Cargo.toml",
                    summary: "Cargo.toml does not define [profile.wasm-release] for size-optimized web exports.".into(),
                    recommendation: Some(
                        "Add [profile.wasm-release] with inherits = \"release\", opt-level = \"s\", lto = true, codegen-units = 1, strip = \"symbols\".".into(),
                    ),
                    details: json!({
                        "has_profile_wasm_release": false,
                    }),
                }
            }
        }
        ManifestRead::Missing | ManifestRead::Unreadable(_) => PerformanceCheck {
            id: "wasm_release_profile",
            status: "advisory",
            file: "Cargo.toml",
            summary: "Cargo.toml unavailable; [profile.wasm-release] could not be verified.".into(),
            recommendation: Some(
                "Define [profile.wasm-release] (inherits = \"release\", opt-level = \"s\", lto = true, strip = \"symbols\") in workspace Cargo.toml.".into(),
            ),
            details: json!({
                "has_profile_wasm_release": false,
            }),
        },
    }
}

fn check_physics_solver_stripping(engine: &ManifestRead) -> PerformanceCheck {
    match engine {
        ManifestRead::Parsed(doc) => {
            let build = doc.get("build").and_then(toml::Value::as_table);
            let physics2d = build
                .and_then(|b| b.get("physics2d"))
                .and_then(toml::Value::as_bool)
                .unwrap_or(true);
            let physics3d = build
                .and_then(|b| b.get("physics3d"))
                .and_then(toml::Value::as_bool)
                .unwrap_or(true);
            let explicit_build = build.is_some();

            if !physics2d || !physics3d {
                PerformanceCheck {
                    id: "physics_solver_stripping",
                    status: "ok",
                    file: "engine.toml",
                    summary: format!(
                        "engine.toml [build] strips unused physics solver (physics2d={physics2d}, physics3d={physics3d})."
                    ),
                    recommendation: None,
                    details: json!({
                        "has_engine_toml": true,
                        "explicit_build_section": explicit_build,
                        "physics2d": physics2d,
                        "physics3d": physics3d,
                    }),
                }
            } else {
                PerformanceCheck {
                    id: "physics_solver_stripping",
                    status: "advisory",
                    file: "engine.toml",
                    summary: "Both physics2d and physics3d solvers are enabled (default).".into(),
                    recommendation: Some(
                        "If this project is strictly 2D or strictly 3D, set physics3d = false (or physics2d = false) under [build] in engine.toml to strip the unused Rapier solver from Wasm and native builds.".into(),
                    ),
                    details: json!({
                        "has_engine_toml": true,
                        "explicit_build_section": explicit_build,
                        "physics2d": physics2d,
                        "physics3d": physics3d,
                    }),
                }
            }
        }
        ManifestRead::Missing | ManifestRead::Unreadable(_) => PerformanceCheck {
            id: "physics_solver_stripping",
            status: "advisory",
            file: "engine.toml",
            summary: "No engine.toml manifest found; both physics2d and physics3d solvers default to enabled.".into(),
            recommendation: Some(
                "For dedicated 2D or 3D Kiln projects, configure [build] physics2d / physics3d in engine.toml to strip unused Rapier solvers.".into(),
            ),
            details: json!({
                "has_engine_toml": false,
                "explicit_build_section": false,
                "physics2d": true,
                "physics3d": true,
            }),
        },
    }
}
