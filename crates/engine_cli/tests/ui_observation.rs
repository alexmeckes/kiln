//! Observation must refuse recovery/build work. Crash fixtures below reconstruct
//! pending decisions from real public writes, then prove explicit recovery works.
use engine_cli::{
    project::Project,
    store::{SceneStore, catalog_revision, digest},
    ui::UiQueryRequest,
};
use engine_features::{UI, UI_LAYOUT};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

const SCENE: &str = "ui.scene.json";
const PANEL: &str = "84000000-0000-4000-8000-000000000001";
const CHILD: &str = "84000000-0000-4000-8000-000000000002";
const INSTANCE: &str = "84000000-0000-4000-8000-000000000003";
const TEMPLATE: &str = "84000000-0000-4000-8000-000000000004";

fn fixture() -> (tempfile::TempDir, Project) {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::open(dir.path()).unwrap();
    project.create_scene(SCENE, "empty").unwrap();
    (dir, project)
}

fn query() -> UiQueryRequest {
    UiQueryRequest {
        device: None,
        scene: SCENE.into(),
        viewport: [320., 240.],
        scroll: BTreeMap::new(),
        input: None,
        entity_ids: Vec::new(),
        diagnostics_only: false,
    }
}

fn source(project: &Project) -> (Vec<u8>, Value) {
    let bytes = fs::read(project.root().join(SCENE)).unwrap();
    let value = serde_json::from_slice(&bytes).unwrap();
    (bytes, value)
}

fn independent_manifest(root: &Path) {
    fs::create_dir_all(root.join("game")).unwrap();
    fs::create_dir_all(root.join("sdk/crates")).unwrap();
    fs::create_dir_all(root.join("sdk/web")).unwrap();
    fs::write(root.join("engine.toml"),"format_version = 1\nname = \"UI observation\"\nentry_scene = \"ui.scene.json\"\ngame_crate = \"game\"\nengine_path = \"sdk\"\n").unwrap();
}

fn replace(project: &Project, request_id: &str, value: Value) -> Value {
    let (before, old) = source(project);
    project.apply(SCENE, serde_json::from_value(json!({
        "protocol_version":"1.0","request_id":request_id,"method":"project.apply",
        "params":{"documents":{old["id"].as_str().unwrap():digest(&before)},"validation_catalog":catalog_revision(),
            "operations":[{"op":"scene.replace","document_id":old["id"],"value":value}]}
    })).unwrap()).unwrap()
}

fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(root: &Path, path: &Path, result: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(root, &path, result);
            } else {
                result.insert(
                    path.strip_prefix(root).unwrap().to_owned(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut result = BTreeMap::new();
    visit(root, root, &mut result);
    result
}

#[test]
fn pending_single_scene_is_not_recovered_by_ui_observation() {
    let (_dir, project) = fixture();
    let (before, mut value) = source(&project);
    value["label"] = json!("Committed UI edit");
    let receipt = replace(&project, "ui-single-pending", value);
    let after = source(&project).0;
    let path = fs::canonicalize(project.root().join(SCENE)).unwrap();
    let history = project
        .root()
        .join(".engine/scenes")
        .join(digest(path.to_str().unwrap().as_bytes()));
    fs::write(
        history.join("pending.json"),
        serde_json::to_vec(&receipt).unwrap(),
    )
    .unwrap();
    fs::remove_file(
        history
            .join("transactions")
            .join(receipt["transaction_id"].as_str().unwrap())
            .join("receipt.json"),
    )
    .unwrap();
    fs::remove_file(
        history
            .join("requests")
            .join(format!("{}.json", digest(b"ui-single-pending"))),
    )
    .unwrap();
    fs::write(&path, &before).unwrap();
    let protected = files(project.root());
    assert_eq!(
        project.ui_layout(query()).unwrap_err().code,
        "pending_recovery"
    );
    assert_eq!(files(project.root()), protected);
    independent_manifest(project.root());
    let protected = files(project.root());
    assert_eq!(
        project.inspect_source(SCENE).unwrap_err().code,
        "pending_recovery"
    );
    assert_eq!(files(project.root()), protected);
    // The refusal was not just rejection of malformed fixture bytes.
    drop(SceneStore::open(&path).unwrap());
    assert_eq!(fs::read(path).unwrap(), after);
}

#[test]
fn pending_group_is_not_recovered_by_ui_observation() {
    let (_dir, project) = fixture();
    let (before, mut value) = source(&project);
    let document_id = value["id"].clone();
    value["label"] = json!("Committed grouped UI edit");
    let receipt = project.transaction(serde_json::from_value(json!({
        "operation":"apply","request_id":"ui-group-pending","validation_catalog":catalog_revision(),
        "read_set":{SCENE:{"document_id":document_id,"revision":digest(&before)}},"writes":{SCENE:value}
    })).unwrap()).unwrap();
    let after = source(&project).0;
    let history = project.root().join(".engine/transactions");
    let group = history.join(receipt["transaction_id"].as_str().unwrap());
    let pointer = fs::read(group.join("committed.json")).unwrap();
    fs::write(history.join("pending.json"), pointer).unwrap();
    fs::remove_file(group.join("committed.json")).unwrap();
    fs::remove_file(
        history
            .join("requests")
            .join(format!("{}.json", digest(b"ui-group-pending"))),
    )
    .unwrap();
    fs::write(project.root().join(SCENE), &before).unwrap();
    let protected = files(project.root());
    assert_eq!(
        project.ui_layout(query()).unwrap_err().code,
        "pending_recovery"
    );
    assert_eq!(files(project.root()), protected);
    independent_manifest(project.root());
    let protected = files(project.root());
    assert_eq!(
        project.inspect_source(SCENE).unwrap_err().code,
        "pending_recovery"
    );
    assert_eq!(files(project.root()), protected);
    fs::remove_file(project.root().join("engine.toml")).unwrap();
    project
        .transaction(serde_json::from_value(json!({"operation":"recover"})).unwrap())
        .unwrap();
    assert_eq!(source(&project).0, after);
}

#[test]
fn unbuilt_or_stale_independent_project_never_builds_or_selects_a_profile() {
    for stale in [false, true] {
        let (_dir, project) = fixture();
        let root = project.root();
        fs::create_dir_all(root.join("game")).unwrap();
        fs::create_dir_all(root.join("sdk/crates")).unwrap();
        fs::create_dir_all(root.join("sdk/web")).unwrap();
        fs::write(root.join("engine.toml"),"format_version = 1\nname = \"UI observation\"\nentry_scene = \"ui.scene.json\"\ngame_crate = \"game\"\nengine_path = \"sdk\"\n").unwrap();
        fs::write(
            root.join("game/changed.rs"),
            "// Current source differs from publication\n",
        )
        .unwrap();
        if stale {
            fs::write(root.join(".engine/build-status.json"), serde_json::to_vec(&json!({
                "status":"ready","profile":"dev","source_hash":"old-source","build_id":"old-build",
                "native":"must-never-launch","web":"must-never-build"
            })).unwrap()).unwrap();
        }
        let protected = files(root);
        assert_eq!(
            project.ui_layout(query()).unwrap_err().code,
            "build_not_fresh"
        );
        assert_eq!(files(root), protected);
        assert!(!root.join(".engine/target").exists());
        assert!(!root.join(".engine/build-status-dev.json").exists());
    }
}

#[test]
fn unbuilt_and_stale_source_inspection_preserves_custom_content_without_validation_or_build() {
    for stale in [false, true] {
        let (_dir, project) = fixture();
        independent_manifest(project.root());
        let (_, mut value) = source(&project);
        value["entities"] = json!({PANEL:{"label":"Custom source","parent":null,"components":{
            "fixture.unknown@1":{"amount":7,"nested":{"unchanged":true}},
            "engine.prefab@1":{"source":"prefabs/not-loaded.prefab.json","overrides":[]}
        }}});
        let bytes = serde_json::to_vec_pretty(&value).unwrap();
        fs::write(project.root().join(SCENE), &bytes).unwrap();
        if stale {
            fs::write(project.root().join(".engine/build-status.json"), serde_json::to_vec(&json!({
                "status":"ready","profile":"dev","source_hash":"old-source","build_id":"old-build",
                "native":"must-never-launch","web":"must-never-build"
            })).unwrap()).unwrap();
        }
        let protected = files(project.root());
        let result = project.inspect_source(SCENE).unwrap();
        assert_eq!(result["document_revision"], digest(&bytes));
        assert_eq!(result["document_id"], value["id"]);
        assert_eq!(result["scene"], value);
        assert!(result["validation_catalog"].is_null());
        assert_eq!(
            result["registry_validation"],
            json!({"status":"not_performed","reason":"build_not_fresh"})
        );
        assert!(result.get("runtime_catalog").is_none());
        assert!(result.get("runtime_diagnostic").is_none());
        for explicit in [false, true] {
            let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_engine"));
            command.args(["inspect", "--source-only"]);
            if explicit {
                command.arg("--project").arg(project.root()).arg(SCENE);
            } else {
                command.arg(project.root().join(SCENE));
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(envelope["result"], result);
        }
        assert_eq!(files(project.root()), protected);
        assert!(!project.root().join(".engine/target").exists());
        assert!(
            !project
                .root()
                .join(".engine/build-status-dev.json")
                .exists()
        );
        // Normal inspection still rejects components outside its registry.
        fs::remove_file(project.root().join("engine.toml")).unwrap();
        assert_eq!(
            project.inspect(SCENE).unwrap_err().code,
            "validation_failed"
        );
    }
}

#[test]
fn source_fallback_still_rejects_duplicate_keys_invalid_structure_and_unconfined_paths() {
    let (_dir, project) = fixture();
    independent_manifest(project.root());
    assert_eq!(
        project.inspect_source("../ui.scene.json").unwrap_err().code,
        "path_outside_project"
    );
    for text in ["{\"entities\":{},\"entities\":{}}", "{\"id\":7}"] {
        fs::write(project.root().join(SCENE), text).unwrap();
        assert_eq!(
            project.inspect_source(SCENE).unwrap_err().code,
            "invalid_scene"
        );
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            project.root().join(SCENE),
            project.root().join("alias.scene.json"),
        )
        .unwrap();
        assert_eq!(
            project.inspect_source("alias.scene.json").unwrap_err().code,
            "source_symlink"
        );
    }
}

#[test]
fn public_prefab_capture_instantiate_and_rebase_remap_ui_parent_and_preserve_null() {
    let (_dir, project) = fixture();
    let (_, mut value) = source(&project);
    value["entities"] = json!({
        PANEL:{"label":"Panel","parent":null,"components":{UI:{"kind":"panel","rect":[0,0,200,100]},UI_LAYOUT:{"parent":null,"direction":"row"}}},
        CHILD:{"label":"Child","parent":null,"components":{UI:{"kind":"panel","rect":[0,0,50,40]},UI_LAYOUT:{"parent":PANEL}}}
    });
    replace(&project, "ui-prefab-source", value);
    let captured = project.prefab_operation("capture",json!({
        "request_id":"ui-capture","path":"prefabs/ui.prefab.json","expected_revision":null,
        "scene":SCENE,"expected_scene_revision":digest(&source(&project).0),"entity_ids":[PANEL,CHILD],
        "template_id":TEMPLATE,"label":"Reusable UI"
    })).unwrap();
    assert!(captured["template"]["entities"][PANEL]["components"][UI_LAYOUT]["parent"].is_null());
    assert_eq!(
        captured["template"]["entities"][CHILD]["components"][UI_LAYOUT]["parent"],
        PANEL
    );
    let receipt = project.prefab_operation("instantiate",json!({
        "request_id":"ui-instance","scene":SCENE,"expected_revision":digest(&source(&project).0),
        "source":"prefabs/ui.prefab.json","instance":{"id":INSTANCE,"template_id":TEMPLATE,
            "transform":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"overrides":[]}
    })).unwrap();
    let map = &receipt["prefab"]["entity_map"];
    let root_id = map[PANEL].as_str().unwrap();
    let child_id = map[CHILD].as_str().unwrap();
    let (_, expanded) = source(&project);
    assert_eq!(
        expanded["entities"][child_id]["components"][UI_LAYOUT]["parent"],
        root_id
    );
    assert!(expanded["entities"][root_id]["components"][UI_LAYOUT]["parent"].is_null());
    let mut changed = captured["template"].clone();
    changed["entities"][PANEL]["components"][UI_LAYOUT]["gap"] = json!(12);
    project.prefab_operation("put",json!({"request_id":"ui-template-update","path":"prefabs/ui.prefab.json","expected_revision":captured["revision"],"template":changed})).unwrap();
    project.prefab_operation("rebase",json!({"request_id":"ui-rebase","scene":SCENE,"expected_revision":digest(&source(&project).0),"source":"prefabs/ui.prefab.json","instance_id":INSTANCE})).unwrap();
    let (_, rebased) = source(&project);
    assert_eq!(
        rebased["entities"][child_id]["components"][UI_LAYOUT]["parent"],
        root_id
    );
    assert!(rebased["entities"][root_id]["components"][UI_LAYOUT]["parent"].is_null());
    assert_eq!(
        project.ui_layout(query()).unwrap()["layout"]["elements"][child_id]["rect"][0].as_f64(),
        Some(0.0)
    );
    assert_eq!(
        rebased["entities"][root_id]["components"][UI_LAYOUT]["gap"],
        12
    );
}

#[test]
fn source_observation_never_runs_selected_application_startup() {
    fn application() -> Result<engine_core::EngineBuilder, String> {
        let mut b = engine_core::EngineBuilder::new();
        b.add_plugin(engine_features::FeaturesPlugin)?;
        b.add_startup_system(
            engine_core::SystemDescriptor::new("fixture.forbidden_startup"),
            |_, _| Err("Forbidden authoring startup".into()),
        )?;
        Ok(b)
    }
    engine_runtime::install_application(application).unwrap();
    let (_dir, project) = fixture();
    // Omitting an optional parent is valid. Inspecting the file should leave it
    // absent, even though the typed model serializes a missing parent as null.
    let (_, mut authored) = source(&project);
    authored["entities"][PANEL] = json!({"label":"Root", "components":{}});
    let bytes = serde_json::to_vec_pretty(&authored).unwrap();
    fs::write(project.root().join(SCENE), &bytes).unwrap();
    let result = project.inspect_source(SCENE).unwrap();
    assert_eq!(result["scene"], authored);
    assert_eq!(result["document_revision"], digest(&bytes));
    assert_eq!(result["registry_validation"]["status"], "passed");
    assert_eq!(result["scope"], "authored_source_without_startup");
    assert!(result.get("runtime_catalog").is_none());
    assert!(result.get("runtime_diagnostic").is_none());
    assert!(
        project.inspect(SCENE).unwrap()["runtime_diagnostic"]
            .as_str()
            .unwrap()
            .contains("Forbidden authoring startup")
    );
}
