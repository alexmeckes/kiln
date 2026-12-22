//! One-shot, zero-compile project onboarding context snapshot (`kiln context` / MCP `kiln_project_context`).
//!
//! Designed for AI coding agents and rapid human orientation: reads `engine.toml`,
//! summarizes the bounded entry scene entity/script inventory, runs the instant
//! static `performance::audit`, and emits ready-to-run next-step CLI commands
//! without compiling or booting any gameplay runtime.

use crate::{
    CliError,
    doctor::performance,
    project::{confined_path, is_scene_path},
    store::read_bounded,
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::Path};

pub const DEFAULT_MAX_ENTITIES: usize = 64;
pub const MAX_ENTITIES_LIMIT: usize = 256;
pub const MAX_DISCOVERED_SCENES: usize = 32;

const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
const MAX_SCENE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SCENE_SCAN_DEPTH: usize = 4;
const MAX_SCENE_SCAN_ENTRIES: usize = 512;
const SCRIPT_COMPONENT: &str = "engine.script@1";

/// Build a bounded zero-compile onboarding snapshot with the default 64-entity cap.
pub fn build_project_context(project_root: &Path) -> Result<Value, CliError> {
    build_project_context_with_limit(project_root, DEFAULT_MAX_ENTITIES)
}

/// Build a bounded zero-compile onboarding snapshot for `project_root`.
pub fn build_project_context_with_limit(
    project_root: &Path,
    max_entities: usize,
) -> Result<Value, CliError> {
    build_project_context_with_options(project_root, None, max_entities)
}

/// Build a bounded zero-compile onboarding snapshot for `project_root`, optionally overriding
/// which project-relative scene file is summarized instead of `engine.toml`'s `entry_scene`.
pub fn build_project_context_with_options(
    project_root: &Path,
    scene_override: Option<&str>,
    max_entities: usize,
) -> Result<Value, CliError> {
    if max_entities == 0 || max_entities > MAX_ENTITIES_LIMIT {
        return Err(CliError::new(
            "invalid_context_options",
            format!("max_entities must be between 1 and {MAX_ENTITIES_LIMIT} (got {max_entities})"),
            json!({
                "max_entities": max_entities,
                "min": 1,
                "max": MAX_ENTITIES_LIMIT,
            }),
        ));
    }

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

    let manifest = read_project_manifest(&root);
    let (scenes, scenes_truncated) =
        discover_project_scenes(&root, manifest.entry_scene.as_deref());
    let (selected_scene_path, entry_scene) = match scene_override {
        Some(override_path) => {
            let trimmed = override_path.trim();
            if trimmed.is_empty() {
                return Err(CliError::new(
                    "invalid_context_options",
                    "scene must be a non-empty project-relative path",
                    json!({ "scene": override_path }),
                ));
            }
            let summary = inspect_scene_strict(&root, trimmed, max_entities)?;
            (Some(trimmed.to_owned()), summary)
        }
        None => {
            let summary = manifest
                .entry_scene
                .as_deref()
                .map(|rel| inspect_entry_scene(&root, rel, max_entities))
                .unwrap_or(Value::Null);
            (manifest.entry_scene.clone(), summary)
        }
    };
    let performance_readiness = performance::audit(&root);

    let project_display = project_root.to_string_lossy().replace('\\', "/");
    let feedback_cmd = if let Some(first_test) = manifest.tests.first() {
        format!("kiln feedback --project {project_display} --request {first_test} --compact")
    } else {
        let feedback_scene = selected_scene_path
            .as_deref()
            .unwrap_or("scenes/main.scene.json");
        format!(
            "kiln feedback --project {project_display} --request-json '{{\"path\":\"{feedback_scene}\",\"ticks\":60,\"assertions\":[{{\"path\":\"/tick\",\"op\":\"eq\",\"value\":60}}]}}' --compact"
        )
    };
    let script_check_cmd = match selected_scene_path.as_deref() {
        Some(scene_rel) => format!(
            "kiln script-check --project {project_display} --scene {scene_rel} --dry-run-ticks 60 --compact"
        ),
        None => format!(
            "kiln script-check --project {project_display} --source \"let x = tick();\" --dry-run-ticks 10 --compact"
        ),
    };

    Ok(json!({
        "project": {
            "has_manifest": manifest.has_manifest,
            "runtime": manifest.runtime,
            "name": manifest.name,
            "entry_scene": manifest.entry_scene,
            "scenes": scenes,
            "scenes_truncated": scenes_truncated,
            "game_crate": manifest.game_crate,
            "tests": manifest.tests,
            "build": {
                "jobs": manifest.build_jobs,
                "physics2d": manifest.physics2d,
                "physics3d": manifest.physics3d,
            },
        },
        "entry_scene": entry_scene,
        "performance_readiness": performance_readiness,
        "commands": {
            "health": format!("kiln health --project {project_display} --compact"),
            "see": format!("kiln see --project {project_display} --compact"),
            "playtest": format!("kiln playtest --project {project_display} --runs 20 --policy compare --compact"),
            "feedback": feedback_cmd,
            "play": format!("kiln play --project {project_display}"),
            "script_check": script_check_cmd,
            "doctor_perf": format!("kiln doctor --project {project_display} --perf-only --compact"),
            "verify": format!("kiln verify --project {project_display}"),
        },
    }))
}

struct ManifestSummary {
    has_manifest: bool,
    runtime: &'static str,
    name: String,
    entry_scene: Option<String>,
    game_crate: Option<String>,
    tests: Vec<String>,
    build_jobs: Option<u32>,
    physics2d: bool,
    physics3d: bool,
}

fn read_project_manifest(root: &Path) -> ManifestSummary {
    let fallback_name = root
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("project")
        .to_owned();

    let manifest_path = root.join("engine.toml");
    let Ok(bytes) = read_bounded(&manifest_path, MAX_MANIFEST_BYTES) else {
        return ManifestSummary {
            has_manifest: false,
            runtime: "rust",
            name: fallback_name,
            entry_scene: None,
            game_crate: None,
            tests: Vec::new(),
            build_jobs: None,
            physics2d: true,
            physics3d: true,
        };
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return ManifestSummary {
            has_manifest: false,
            runtime: "rust",
            name: fallback_name,
            entry_scene: None,
            game_crate: None,
            tests: Vec::new(),
            build_jobs: None,
            physics2d: true,
            physics3d: true,
        };
    };
    let Ok(doc) = toml::from_str::<toml::Value>(text) else {
        return ManifestSummary {
            has_manifest: false,
            runtime: "rust",
            name: fallback_name,
            entry_scene: None,
            game_crate: None,
            tests: Vec::new(),
            build_jobs: None,
            physics2d: true,
            physics3d: true,
        };
    };

    let runtime = crate::scripted_runtime::manifest_runtime_from_toml(&doc).as_str();

    let name = doc
        .get("name")
        .and_then(toml::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or(fallback_name);
    let entry_scene = doc
        .get("entry_scene")
        .and_then(toml::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let game_crate = doc
        .get("game_crate")
        .and_then(toml::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let tests = doc
        .get("tests")
        .and_then(toml::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(toml::Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let build = doc.get("build").and_then(toml::Value::as_table);
    let build_jobs = build
        .and_then(|b| b.get("jobs"))
        .and_then(toml::Value::as_integer)
        .and_then(|j| u32::try_from(j).ok());
    let physics2d = build
        .and_then(|b| b.get("physics2d"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);
    let physics3d = build
        .and_then(|b| b.get("physics3d"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);

    ManifestSummary {
        has_manifest: true,
        runtime,
        name,
        entry_scene,
        game_crate,
        tests,
        build_jobs,
        physics2d,
        physics3d,
    }
}

pub(crate) fn read_manifest_entry_scene(root: &Path) -> Option<String> {
    read_project_manifest(root).entry_scene
}

pub(crate) fn discover_project_scenes(
    root: &Path,
    entry_scene: Option<&str>,
) -> (Vec<String>, bool) {
    let mut found = BTreeSet::new();
    let mut scanned_entries = 0usize;
    let mut truncated = false;

    if let Some(rel) = entry_scene
        && let Ok(confined) = confined_path(root, rel, false)
        && fs::metadata(&confined).is_ok_and(|meta| meta.is_file())
    {
        found.insert(rel.replace('\\', "/"));
    }

    let scenes_dir = root.join("scenes");
    if let Ok(meta) = fs::symlink_metadata(&scenes_dir)
        && !meta.file_type().is_symlink()
        && meta.is_dir()
    {
        scan_scenes_dir(
            root,
            &scenes_dir,
            0,
            &mut scanned_entries,
            &mut truncated,
            &mut found,
        );
    }

    if found.len() > MAX_DISCOVERED_SCENES {
        truncated = true;
    }
    let scenes = found.into_iter().take(MAX_DISCOVERED_SCENES).collect();
    (scenes, truncated)
}

fn scan_scenes_dir(
    root: &Path,
    dir: &Path,
    depth: usize,
    scanned_entries: &mut usize,
    truncated: &mut bool,
    found: &mut BTreeSet<String>,
) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = read_dir.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        if *scanned_entries >= MAX_SCENE_SCAN_ENTRIES {
            *truncated = true;
            return;
        }
        *scanned_entries += 1;

        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if depth < MAX_SCENE_SCAN_DEPTH {
                scan_scenes_dir(root, &path, depth + 1, scanned_entries, truncated, found);
            }
            continue;
        }
        if meta.is_file()
            && is_scene_path(&path)
            && let Ok(rel) = path.strip_prefix(root)
        {
            let normalized = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            found.insert(normalized);
        }
    }
}

fn inspect_scene_strict(
    root: &Path,
    relative_path: &str,
    max_entities: usize,
) -> Result<Value, CliError> {
    let candidate = confined_path(root, relative_path, true)?;
    match fs::metadata(&candidate) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            return Err(CliError::new(
                "context_scene_not_found",
                format!("Scene path is not a file: {relative_path}"),
                json!({ "scene": relative_path }),
            ));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(CliError::new(
                "context_scene_not_found",
                format!("Scene file not found: {relative_path}"),
                json!({ "scene": relative_path }),
            ));
        }
        Err(err) => return Err(CliError::io(&candidate, err)),
    }
    let confined = confined_path(root, relative_path, false)?;
    let bytes = read_bounded(&confined, MAX_SCENE_BYTES)?;
    let scene: Value = serde_json::from_slice(&bytes).map_err(|err| {
        CliError::new(
            "invalid_scene_json",
            err.to_string(),
            json!({ "scene": relative_path }),
        )
    })?;
    Ok(summarize_scene_value(relative_path, &scene, max_entities))
}

fn inspect_entry_scene(root: &Path, relative_path: &str, max_entities: usize) -> Value {
    let confined = match confined_path(root, relative_path, false) {
        Ok(path) => path,
        Err(err) => {
            return json!({
                "path": relative_path,
                "error": err.code,
                "message": err.message,
            });
        }
    };
    let bytes = match read_bounded(&confined, MAX_SCENE_BYTES) {
        Ok(bytes) => bytes,
        Err(err) => {
            return json!({
                "path": relative_path,
                "error": err.code,
                "message": err.message,
            });
        }
    };
    let scene: Value = match serde_json::from_slice(&bytes) {
        Ok(val) => val,
        Err(err) => {
            return json!({
                "path": relative_path,
                "error": "invalid_scene_json",
                "message": err.to_string(),
            });
        }
    };
    summarize_scene_value(relative_path, &scene, max_entities)
}

fn summarize_scene_value(relative_path: &str, scene: &Value, max_entities: usize) -> Value {
    let mut entity_entries: Vec<(&String, &Value)> = scene
        .get("entities")
        .and_then(Value::as_object)
        .map(|map| map.iter().collect())
        .unwrap_or_default();
    entity_entries.sort_by_key(|(a, _)| *a);

    let entity_count = entity_entries.len();
    let mut script_entity_count = 0usize;
    let mut summarized = Vec::with_capacity(entity_count.min(max_entities));

    for (idx, (id, entity)) in entity_entries.into_iter().enumerate() {
        let mut components: Vec<&str> = entity
            .get("components")
            .and_then(Value::as_object)
            .map(|c| c.keys().map(String::as_str).collect())
            .unwrap_or_default();
        components.sort_unstable();
        if components.contains(&SCRIPT_COMPONENT) {
            script_entity_count += 1;
        }
        if idx < max_entities {
            let label = entity
                .get("label")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            summarized.push(json!({
                "id": id,
                "label": label,
                "components": components,
            }));
        }
    }

    json!({
        "path": relative_path,
        "entity_count": entity_count,
        "script_entity_count": script_entity_count,
        "truncated": entity_count > max_entities,
        "entities": summarized,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_builds_manifest_scene_scripts_truncation_and_perf_readiness() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("scenes")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = []\n\n[profile.release]\nopt-level = 3\nlto = \"thin\"\ncodegen-units = 1\nstrip = \"debuginfo\"\n\n[profile.wasm-release]\ninherits = \"release\"\nopt-level = \"s\"\nlto = true\ncodegen-units = 1\nstrip = \"symbols\"\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"Sky Citadel\"\nentry_scene = \"scenes/citadel.scene.json\"\ngame_crate = \"game\"\nengine_path = \"../..\"\ntests = [\"tests/citadel_patrol.scenario.json\"]\n\n[build]\njobs = 4\nphysics2d = false\nphysics3d = true\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("scenes/citadel.scene.json"),
            serde_json::to_string_pretty(&json!({
                "schema_version": 1,
                "id": "00000000-0000-4000-8000-000000000001",
                "label": "Citadel",
                "entities": {
                    "e3": {
                        "label": "Pillar",
                        "components": { "engine.transform3d@1": {}, "engine.shape@1": {} }
                    },
                    "e1": {
                        "label": "Sentinel",
                        "components": { "engine.transform3d@1": {}, "engine.script@1": { "source": "tick();" } }
                    },
                    "e2": {
                        "label": "Beacon",
                        "components": { "engine.script@1": { "source": "tick();" }, "engine.light@1": {} }
                    },
                    "e4": {
                        "label": "Floor",
                        "components": { "engine.transform3d@1": {} }
                    },
                    "e5": {
                        "label": "Camera",
                        "components": { "engine.render_pipeline@1": {} }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let ctx = build_project_context_with_limit(dir.path(), 2).unwrap();
        assert_eq!(ctx["project"]["has_manifest"], true);
        assert_eq!(ctx["project"]["name"], "Sky Citadel");
        assert_eq!(ctx["project"]["entry_scene"], "scenes/citadel.scene.json");
        assert_eq!(ctx["project"]["game_crate"], "game");
        assert_eq!(
            ctx["project"]["tests"],
            json!(["tests/citadel_patrol.scenario.json"])
        );
        assert_eq!(ctx["project"]["build"]["jobs"], 4);
        assert_eq!(ctx["project"]["build"]["physics2d"], false);
        assert_eq!(ctx["project"]["build"]["physics3d"], true);

        let scene = &ctx["entry_scene"];
        assert_eq!(scene["path"], "scenes/citadel.scene.json");
        assert_eq!(scene["entity_count"], 5);
        assert_eq!(scene["script_entity_count"], 2);
        assert_eq!(scene["truncated"], true);
        let entities = scene["entities"].as_array().unwrap();
        assert_eq!(entities.len(), 2);
        assert_eq!(entities[0]["id"], "e1");
        assert_eq!(entities[0]["label"], "Sentinel");
        assert_eq!(
            entities[0]["components"],
            json!(["engine.script@1", "engine.transform3d@1"])
        );
        assert_eq!(entities[1]["id"], "e2");
        assert_eq!(
            entities[1]["components"],
            json!(["engine.light@1", "engine.script@1"])
        );

        assert_eq!(ctx["performance_readiness"]["status"], "ok");
        assert_eq!(ctx["performance_readiness"]["advisory_count"], 0);
        assert!(
            ctx["commands"]["script_check"]
                .as_str()
                .unwrap()
                .contains("scenes/citadel.scene.json")
        );
        assert!(
            ctx["commands"]["doctor_perf"]
                .as_str()
                .unwrap()
                .contains("--perf-only")
        );
        assert!(
            ctx["commands"]["feedback"]
                .as_str()
                .unwrap()
                .contains("--request tests/citadel_patrol.scenario.json"),
            "expected feedback command to use declared test: {}",
            ctx["commands"]["feedback"]
        );
        assert!(
            ctx["commands"]["health"]
                .as_str()
                .unwrap()
                .contains("kiln health")
        );
        assert!(
            ctx["commands"]["see"]
                .as_str()
                .unwrap()
                .contains("kiln see")
        );
        assert!(
            ctx["commands"]["playtest"]
                .as_str()
                .unwrap()
                .contains("kiln playtest")
        );

        // Default limit (64) returns all 5 entities without truncation.
        let full = build_project_context(dir.path()).unwrap();
        assert_eq!(full["entry_scene"]["truncated"], false);
        assert_eq!(full["entry_scene"]["entities"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn context_feedback_command_includes_scene_path_when_no_tests_declared() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("scenes")).unwrap();
        fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"NoTests\"\nentry_scene = \"scenes/arena.scene.json\"\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("scenes/arena.scene.json"),
            r#"{"schema_version":1,"entities":{}}"#,
        )
        .unwrap();
        let ctx = build_project_context(dir.path()).unwrap();
        let fb = ctx["commands"]["feedback"].as_str().unwrap();
        assert!(
            fb.contains(r#""path":"scenes/arena.scene.json""#),
            "expected valid ScenarioRequest JSON with path when no tests exist: {fb}"
        );
        let json_start = fb
            .find("--request-json '")
            .expect("expected --request-json in fallback feedback command")
            + "--request-json '".len();
        let json_end = fb[json_start..]
            .find('\'')
            .expect("expected closing quote for --request-json")
            + json_start;
        let req: crate::scenario::ScenarioRequest = serde_json::from_str(&fb[json_start..json_end])
            .expect("fallback feedback --request-json must deserialize as ScenarioRequest");
        assert_eq!(req.path, "scenes/arena.scene.json");
        assert_eq!(req.ticks, 60);
        crate::scenario::validate_assertions(&req.assertions)
            .expect("fallback feedback --request-json must pass assertion validation");
    }

    #[test]
    fn context_handles_non_manifest_directory_traversal_and_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = build_project_context(dir.path()).unwrap();
        assert_eq!(ctx["project"]["has_manifest"], false);
        assert_eq!(ctx["entry_scene"], Value::Null);
        assert_eq!(ctx["performance_readiness"]["status"], "advisory");
        assert_eq!(ctx["performance_readiness"]["advisory_count"], 3);

        // Bounds validation
        assert_eq!(
            build_project_context_with_limit(dir.path(), 0)
                .unwrap_err()
                .code,
            "invalid_context_options"
        );
        assert_eq!(
            build_project_context_with_limit(dir.path(), MAX_ENTITIES_LIMIT + 1)
                .unwrap_err()
                .code,
            "invalid_context_options"
        );

        // Path traversal in entry_scene is rejected cleanly without reading outside project.
        fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"Escape\"\nentry_scene = \"../outside.scene.json\"\n",
        )
        .unwrap();
        let escaped = build_project_context(dir.path()).unwrap();
        assert_eq!(escaped["entry_scene"]["error"], "path_outside_project");
    }

    #[test]
    fn context_scene_override_inspects_alternate_scene_and_rejects_traversal_or_missing() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("scenes")).unwrap();
        fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"MultiScene\"\nentry_scene = \"scenes/main.scene.json\"\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("scenes/main.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "e1": { "label": "Hub", "components": { "engine.transform3d@1": {} } }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            dir.path().join("scenes/boss.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "b2": { "label": "Arena", "components": { "engine.transform3d@1": {} } },
                    "b1": { "label": "Boss", "components": { "engine.script@1": { "source": "tick();" }, "engine.transform3d@1": {} } }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let ctx = build_project_context_with_options(dir.path(), Some("scenes/boss.scene.json"), 1)
            .unwrap();
        assert_eq!(ctx["project"]["entry_scene"], "scenes/main.scene.json");
        assert_eq!(ctx["entry_scene"]["path"], "scenes/boss.scene.json");
        assert_eq!(ctx["entry_scene"]["entity_count"], 2);
        assert_eq!(ctx["entry_scene"]["script_entity_count"], 1);
        assert_eq!(ctx["entry_scene"]["truncated"], true);
        assert_eq!(ctx["entry_scene"]["entities"][0]["id"], "b1");
        assert_eq!(ctx["entry_scene"]["entities"][0]["label"], "Boss");
        assert!(
            ctx["commands"]["script_check"]
                .as_str()
                .unwrap()
                .contains("scenes/boss.scene.json")
        );

        let traversal =
            build_project_context_with_options(dir.path(), Some("../outside.scene.json"), 16)
                .unwrap_err();
        assert_eq!(traversal.code, "path_outside_project");

        let missing =
            build_project_context_with_options(dir.path(), Some("scenes/missing.scene.json"), 16)
                .unwrap_err();
        assert_eq!(missing.code, "context_scene_not_found");

        let empty = build_project_context_with_options(dir.path(), Some("   "), 16).unwrap_err();
        assert_eq!(empty.code, "invalid_context_options");
    }

    #[test]
    fn context_discovers_multi_scenes_nested_entry_truncation_and_real_example() {
        // 1. Missing scenes/ and no manifest -> empty list, not truncated.
        let empty_dir = tempfile::tempdir().unwrap();
        let empty_ctx = build_project_context(empty_dir.path()).unwrap();
        assert_eq!(empty_ctx["project"]["scenes"], json!([]));
        assert_eq!(empty_ctx["project"]["scenes_truncated"], false);

        // 2. Multi-scene layout: nested subdir, entry_scene outside scenes/, hidden & non-scene files skipped.
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("custom")).unwrap();
        fs::create_dir_all(dir.path().join("scenes/levels")).unwrap();
        fs::create_dir_all(dir.path().join("scenes/.secret")).unwrap();
        fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"Discovered\"\nentry_scene = \"custom/root.scene.json\"\n",
        )
        .unwrap();
        let minimal_scene = r#"{"schema_version":1,"entities":{}}"#;
        fs::write(dir.path().join("custom/root.scene.json"), minimal_scene).unwrap();
        fs::write(dir.path().join("scenes/main.scene.json"), minimal_scene).unwrap();
        fs::write(
            dir.path().join("scenes/levels/boss.scene.json"),
            minimal_scene,
        )
        .unwrap();
        fs::write(dir.path().join("scenes/.hidden.scene.json"), minimal_scene).unwrap();
        fs::write(
            dir.path().join("scenes/.secret/nope.scene.json"),
            minimal_scene,
        )
        .unwrap();
        fs::write(dir.path().join("scenes/notes.json"), r#"{"note":true}"#).unwrap();

        let ctx = build_project_context(dir.path()).unwrap();
        assert_eq!(
            ctx["project"]["scenes"],
            json!([
                "custom/root.scene.json",
                "scenes/levels/boss.scene.json",
                "scenes/main.scene.json"
            ])
        );
        assert_eq!(ctx["project"]["scenes_truncated"], false);

        // 3. Cap at MAX_DISCOVERED_SCENES (32) with deterministic lexicographical truncation.
        let big_dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(big_dir.path().join("scenes")).unwrap();
        for idx in 0..35 {
            fs::write(
                big_dir.path().join(format!("scenes/s{idx:02}.scene.json")),
                minimal_scene,
            )
            .unwrap();
        }
        let big_ctx = build_project_context(big_dir.path()).unwrap();
        let big_scenes = big_ctx["project"]["scenes"].as_array().unwrap();
        assert_eq!(big_scenes.len(), MAX_DISCOVERED_SCENES);
        assert_eq!(big_ctx["project"]["scenes_truncated"], true);
        assert_eq!(big_scenes[0], "scenes/s00.scene.json");
        assert_eq!(
            big_scenes[MAX_DISCOVERED_SCENES - 1],
            format!("scenes/s{:02}.scene.json", MAX_DISCOVERED_SCENES - 1)
        );

        // 4. Real multi-scene workspace example (`examples/action-game`).
        let action_game = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/action-game");
        let real_ctx = build_project_context(&action_game).unwrap();
        let real_scenes: Vec<&str> = real_ctx["project"]["scenes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(real_ctx["project"]["scenes_truncated"], false);
        assert!(real_scenes.contains(&"scenes/main.scene.json"));
        assert!(real_scenes.contains(&"scenes/hub.scene.json"));
        assert!(real_scenes.contains(&"scenes/navigation.scene.json"));
        assert!(real_scenes.contains(&"scenes/relay-yard.scene.json"));
    }
}
