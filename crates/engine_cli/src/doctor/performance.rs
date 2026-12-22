//! Zero-compile static performance readiness audit for `kiln doctor`.
//!
//! Inspects `Cargo.toml` (`[profile.release]`, `[profile.wasm-release]`) and
//! `engine.toml` (`[build]` `physics2d` / `physics3d`) to emit non-blocking
//! `"ok"` / `"advisory"` hints under `observations.performance_readiness`
//! without ever failing or altering `doctor`'s pass/fail contracts.

use super::report::Report;
use crate::{context::discover_project_scenes, project::confined_path, store::read_bounded};
use serde::Serialize;
use serde_json::{Value, json};
use std::{fs, path::Path};

const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
const MAX_SCENE_BYTES: u64 = 16 * 1024 * 1024;
const SCRIPT_COMPONENT: &str = "engine.script@1";
const DEFAULT_SCRIPT_FUEL_LIMIT: u64 = 2_048;
pub const MAX_SCENE_SCRIPT_FUEL_BUDGET: u64 = 250_000;
pub const MAX_SCENE_ACTIVE_SCRIPTS: usize = 32;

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
    let is_scripted = matches!(
        &engine_toml,
        ManifestRead::Parsed(doc)
            if doc.get("runtime").and_then(toml::Value::as_str) == Some("scripted")
    );

    let mut checks = if is_scripted {
        vec![
            PerformanceCheck {
                id: "desktop_release_profile",
                status: "ok",
                file: "engine.toml",
                summary: "Scripted zero-compile runtime uses the prebuilt Kiln host; no Rust Cargo.toml release profile is required.".into(),
                recommendation: None,
                details: json!({
                    "runtime": "scripted",
                    "zero_compile": true,
                }),
            },
            PerformanceCheck {
                id: "wasm_release_profile",
                status: "ok",
                file: "engine.toml",
                summary: "Scripted zero-compile runtime uses the prebuilt Kiln web player; no Wasm Rust profile is required.".into(),
                recommendation: None,
                details: json!({
                    "runtime": "scripted",
                    "zero_compile": true,
                }),
            },
            check_physics_solver_stripping(&engine_toml),
        ]
    } else {
        vec![
            check_desktop_release_profile(&cargo_toml),
            check_wasm_release_profile(&cargo_toml),
            check_physics_solver_stripping(&engine_toml),
        ]
    };
    if let Some(script_check) = check_scene_script_budget(root, &engine_toml) {
        checks.push(script_check);
    }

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
                "Add a workspace Cargo.toml with [profile.release] opt-level = 3, lto = \"thin\", codegen-units = 16, strip = \"debuginfo\".".into(),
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
                    summary: "Cargo.toml omits [profile.release]; native desktop builds miss thin LTO, codegen-units=16, and debuginfo stripping.".into(),
                    recommendation: Some(
                        "Add [profile.release] with opt-level = 3, lto = \"thin\", codegen-units = 16, and strip = \"debuginfo\".".into(),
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

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

fn check_scene_script_budget(root: &Path, engine_toml: &ManifestRead) -> Option<PerformanceCheck> {
    let Ok(canon_root) = fs::canonicalize(root) else {
        return None;
    };
    let entry_scene = match engine_toml {
        ManifestRead::Parsed(doc) => doc.get("entry_scene").and_then(toml::Value::as_str),
        ManifestRead::Missing | ManifestRead::Unreadable(_) => None,
    };
    let (scenes, _) = discover_project_scenes(&canon_root, entry_scene);
    if scenes.is_empty() {
        return None;
    }

    let needle = SCRIPT_COMPONENT.as_bytes();
    let mut scenes_with_scripts: usize = 0;
    let mut total_active_scripts: usize = 0;
    let mut max_scene_scripts: usize = 0;
    let mut max_scene_fuel: u64 = 0;
    let mut heavy_scenes: Vec<Value> = Vec::new();

    for rel in &scenes {
        let Ok(path) = confined_path(&canon_root, rel, false) else {
            continue;
        };
        let Ok(bytes) = read_bounded(&path, MAX_SCENE_BYTES) else {
            continue;
        };
        // Fast byte-slice prefilter avoids allocating a serde_json DOM for scenes with no scripts.
        if !contains_bytes(&bytes, needle) {
            continue;
        }
        let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let Some(entities) = doc.get("entities").and_then(Value::as_object) else {
            continue;
        };

        let mut scene_any_scripts = false;
        let mut scene_active_scripts: usize = 0;
        let mut scene_fuel: u64 = 0;
        for entity in entities.values() {
            let Some(script) = entity
                .get("components")
                .and_then(Value::as_object)
                .and_then(|c| c.get(SCRIPT_COMPONENT))
            else {
                continue;
            };
            scene_any_scripts = true;
            let enabled = script
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if !enabled {
                continue;
            }
            scene_active_scripts += 1;
            let fuel = script
                .get("fuel_limit")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_SCRIPT_FUEL_LIMIT);
            scene_fuel = scene_fuel.saturating_add(fuel);
        }

        if !scene_any_scripts {
            continue;
        }
        scenes_with_scripts += 1;
        total_active_scripts += scene_active_scripts;
        max_scene_scripts = max_scene_scripts.max(scene_active_scripts);
        max_scene_fuel = max_scene_fuel.max(scene_fuel);

        if scene_active_scripts > MAX_SCENE_ACTIVE_SCRIPTS
            || scene_fuel > MAX_SCENE_SCRIPT_FUEL_BUDGET
        {
            heavy_scenes.push(json!({
                "scene": rel,
                "active_scripts": scene_active_scripts,
                "total_fuel_budget": scene_fuel,
            }));
        }
    }

    if scenes_with_scripts == 0 {
        return None;
    }

    if heavy_scenes.is_empty() {
        Some(PerformanceCheck {
            id: "scene_script_budget",
            status: "ok",
            file: "scenes",
            summary: format!(
                "Script VM budgets are lean across {scenes_with_scripts} scripted scene(s) (peak {max_scene_scripts}/{MAX_SCENE_ACTIVE_SCRIPTS} active scripts, {max_scene_fuel}/{MAX_SCENE_SCRIPT_FUEL_BUDGET} fuel/tick)."
            ),
            recommendation: None,
            details: json!({
                "scenes_with_scripts": scenes_with_scripts,
                "total_active_scripts": total_active_scripts,
                "max_scene_active_scripts": max_scene_scripts,
                "max_scene_fuel_budget": max_scene_fuel,
                "active_scripts_limit": MAX_SCENE_ACTIVE_SCRIPTS,
                "fuel_budget_limit": MAX_SCENE_SCRIPT_FUEL_BUDGET,
                "heavy_scenes": [],
            }),
        })
    } else {
        Some(PerformanceCheck {
            id: "scene_script_budget",
            status: "advisory",
            file: "scenes",
            summary: format!(
                "{} scene(s) exceed recommended per-tick Script VM budgets (peak {max_scene_scripts}/{MAX_SCENE_ACTIVE_SCRIPTS} active scripts, {max_scene_fuel}/{MAX_SCENE_SCRIPT_FUEL_BUDGET} fuel/tick).",
                heavy_scenes.len()
            ),
            recommendation: Some(
                "Lower per-entity engine.script@1 fuel_limit values, consolidate duplicate entity scripts into a scene director or Rust system, or disable dormant scripts to keep fixed-tick latency predictable.".into(),
            ),
            details: json!({
                "scenes_with_scripts": scenes_with_scripts,
                "total_active_scripts": total_active_scripts,
                "max_scene_active_scripts": max_scene_scripts,
                "max_scene_fuel_budget": max_scene_fuel,
                "active_scripts_limit": MAX_SCENE_ACTIVE_SCRIPTS,
                "fuel_budget_limit": MAX_SCENE_SCRIPT_FUEL_BUDGET,
                "heavy_scenes": heavy_scenes,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_optimal_manifests(root: &Path) {
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = []\n\n[profile.release]\nopt-level = 3\nlto = \"thin\"\ncodegen-units = 1\nstrip = \"debuginfo\"\n\n[profile.wasm-release]\ninherits = \"release\"\nopt-level = \"s\"\nlto = true\ncodegen-units = 1\nstrip = \"symbols\"\n",
        )
        .unwrap();
        fs::write(
            root.join("engine.toml"),
            "format_version = 1\nname = \"Test\"\nentry_scene = \"scenes/main.scene.json\"\n\n[build]\nphysics2d = false\nphysics3d = true\n",
        )
        .unwrap();
    }

    fn write_script_scene(root: &Path, rel: &str, count: usize, fuel_limit: u64, enabled: bool) {
        let mut entities = serde_json::Map::new();
        for i in 0..count {
            entities.insert(
                format!("42000000-0000-4000-8000-{i:012x}"),
                json!({
                    "label": format!("Scripted {i}"),
                    "parent": Value::Null,
                    "components": {
                        "engine.script@1": {
                            "enabled": enabled,
                            "fuel_limit": fuel_limit,
                            "source": "let x = tick();"
                        }
                    }
                }),
            );
        }
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            serde_json::to_vec(&json!({
                "schema_version": 1,
                "id": "42000000-0000-4000-8000-00000000ffff",
                "label": "Script Budget Fixture",
                "entities": entities,
            }))
            .unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn scene_script_budget_passes_clean_and_flags_heavy_fuel_or_count() {
        // 1. Clean scripted scene: status == "ok", advisory_count == 0.
        let clean = tempfile::tempdir().unwrap();
        write_optimal_manifests(clean.path());
        write_script_scene(clean.path(), "scenes/main.scene.json", 4, 2_048, true);
        let res = audit(clean.path());
        assert_eq!(res.status, "ok");
        assert_eq!(res.advisory_count, 0);
        let check = res
            .checks
            .iter()
            .find(|c| c.id == "scene_script_budget")
            .expect("scene_script_budget check present for scripted scene");
        assert_eq!(check.status, "ok");
        assert_eq!(check.details["max_scene_active_scripts"], 4);
        assert_eq!(check.details["max_scene_fuel_budget"], 8_192);

        // 2. Heavy total fuel budget (> 250_000 fuel/tick): advisory emitted.
        let heavy_fuel = tempfile::tempdir().unwrap();
        write_optimal_manifests(heavy_fuel.path());
        write_script_scene(
            heavy_fuel.path(),
            "scenes/main.scene.json",
            20,
            16_000,
            true,
        );
        let res_fuel = audit(heavy_fuel.path());
        assert_eq!(res_fuel.status, "advisory");
        assert_eq!(res_fuel.advisory_count, 1);
        let check_fuel = res_fuel
            .checks
            .iter()
            .find(|c| c.id == "scene_script_budget")
            .unwrap();
        assert_eq!(check_fuel.status, "advisory");
        assert_eq!(check_fuel.details["max_scene_fuel_budget"], 320_000);
        assert_eq!(
            check_fuel.details["heavy_scenes"].as_array().unwrap().len(),
            1
        );

        // 3. Heavy active script count (> 32 active scripts): advisory emitted.
        let heavy_count = tempfile::tempdir().unwrap();
        write_optimal_manifests(heavy_count.path());
        write_script_scene(
            heavy_count.path(),
            "scenes/main.scene.json",
            35,
            1_024,
            true,
        );
        let res_count = audit(heavy_count.path());
        assert_eq!(res_count.status, "advisory");
        assert_eq!(res_count.advisory_count, 1);
        let check_count = res_count
            .checks
            .iter()
            .find(|c| c.id == "scene_script_budget")
            .unwrap();
        assert_eq!(check_count.status, "advisory");
        assert_eq!(check_count.details["max_scene_active_scripts"], 35);

        // 4. Disabled scripts do not trip active count or fuel advisories.
        let disabled = tempfile::tempdir().unwrap();
        write_optimal_manifests(disabled.path());
        write_script_scene(disabled.path(), "scenes/main.scene.json", 40, 16_000, false);
        let res_disabled = audit(disabled.path());
        assert_eq!(res_disabled.status, "ok");
        assert_eq!(res_disabled.advisory_count, 0);
    }

    #[test]
    fn all_five_workspace_examples_stay_at_zero_perf_advisories() {
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        for example in [
            "neon-swarm",
            "sky-citadel",
            "action-game",
            "tactics-game",
            "workshop-game",
        ] {
            let dir = workspace_root.join("examples").join(example);
            assert!(dir.is_dir(), "expected example dir {}", dir.display());
            let readiness = audit(&dir);
            assert_eq!(
                readiness.advisory_count, 0,
                "example {example} reported unexpected perf advisories: {:?}",
                readiness.checks
            );
            assert_eq!(readiness.status, "ok");
        }
    }
}
