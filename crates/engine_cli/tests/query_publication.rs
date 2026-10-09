//! Queries are observations, not permission to refresh a reviewed edit's guards.
//! Publication checks the original inventory before its durable decision; retries
//! recover the historical decision even when that inventory has since changed.
use engine_cli::{CliError, project::Project};
use serde_json::{Value, json};
use std::{fs, path::Path};

const SCENE: &str = "main.scene.json";
const ENTITY: &str = "97000000-0000-4000-8000-000000000001";
const RECIPE: &str = "asset-sources/sound.asset.json";

fn read(project: &Project, path: &str) -> Value {
    serde_json::from_slice(&fs::read(project.root().join(path)).unwrap()).unwrap()
}

fn query(project: &Project, request: Value) -> Value {
    project
        .query(serde_json::from_value(request).unwrap())
        .unwrap()
}

fn guards(project: &Project) -> Value {
    let page = query(project, json!({"operation":"entities","limit":1}));
    query(
        project,
        json!({"operation":"guards","observation":page["observation"]}),
    )
}

fn transaction(project: &Project, request: Value) -> Result<Value, CliError> {
    project.transaction(serde_json::from_value(request).unwrap())
}

fn pipeline(project: &Project, request: Value) -> Result<Value, CliError> {
    project.asset_pipeline(serde_json::from_value(request).unwrap())
}

fn candidate(project: &Project, guard: &Value, id: &str, operation: &str) -> Value {
    let mut scene = read(project, SCENE);
    scene["label"] = json!("Reviewed change");
    json!({"operation":operation,"request_id":id,"validation_catalog":guard["validation_catalog"],
        "query_observation":guard["observation"],"read_set":guard["read_set"],"world_roots":guard["world_roots"],
        "writes":{SCENE:scene}})
}

fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene(SCENE, "empty").unwrap();
    project
        .create_scene("unrelated.scene.json", "empty")
        .unwrap();
    (directory, project)
}

#[test]
fn query_guard_rejects_phantoms_and_requires_all_consumed_reads_before_publication() {
    let (_directory, project) = fixture();
    let observed = guards(&project);
    let before = fs::read(project.root().join(SCENE)).unwrap();
    let mut incomplete = candidate(&project, &observed, "incomplete", "apply");
    incomplete["read_set"]
        .as_object_mut()
        .unwrap()
        .remove("unrelated.scene.json");
    assert_eq!(
        transaction(&project, incomplete).unwrap_err().code,
        "query_read_set_incomplete"
    );

    let request = candidate(&project, &observed, "phantom", "apply");
    project
        .create_scene("new-consumer.scene.json", "empty")
        .unwrap();
    assert_eq!(
        transaction(&project, request).unwrap_err().code,
        "stale_query_observation"
    );
    assert_eq!(fs::read(project.root().join(SCENE)).unwrap(), before);
    assert_eq!(
        transaction(
            &project,
            json!({"operation":"status","request_id":"phantom"})
        )
        .unwrap_err()
        .code,
        "transaction_not_found"
    );
}

#[test]
fn mixed_query_guards_include_prefab_reads_and_exact_retries_remain_historical() {
    let (_directory, project) = fixture();
    project.prefab_operation("put", json!({"request_id":"template","path":"unused.prefab.json",
        "expected_revision":null,"template":{"schema_version":1,"id":"97000000-0000-4000-8000-000000000002",
        "label":"Unrelated template","entities":{ENTITY:{"label":"Template entity","parent":null,"components":{}}}}})).unwrap();
    let observed = guards(&project);
    assert!(observed["read_set"].get("unused.prefab.json").is_some());
    let request = candidate(&project, &observed, "mixed", "apply_content");
    let receipt = transaction(&project, request.clone()).unwrap();
    let prefab_receipt = receipt["documents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|document| document["path"] == "unused.prefab.json")
        .unwrap();
    assert_eq!(prefab_receipt["write"], false);
    project.create_scene("later.scene.json", "empty").unwrap();
    assert_eq!(transaction(&project, request.clone()).unwrap(), receipt);
    let mut changed_payload = request;
    changed_payload["query_observation"] = guards(&project)["observation"].clone();
    assert_eq!(
        transaction(&project, changed_payload).unwrap_err().code,
        "request_id_conflict"
    );
}

fn wave(sample: i16) -> Vec<u8> {
    let mut bytes = b"RIFF".to_vec();
    bytes.extend(38u32.to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(8000u32.to_le_bytes());
    bytes.extend(16000u32.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(2u32.to_le_bytes());
    bytes.extend(sample.to_le_bytes());
    bytes
}

fn source(project: &Project, bytes: &[u8]) {
    let directory = project.root().join("sources");
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("sound.wav"), bytes).unwrap();
}

#[test]
fn reimport_pins_query_selection_before_prepare_and_publish_without_breaking_retries() {
    let (_directory, project) = fixture();
    let asset = project.import_asset(&wave(1)).unwrap()["asset_id"].clone();
    source(&project, &wave(1));
    let observed = guards(&project);
    let mut setup = candidate(&project, &observed, "setup", "apply_content");
    setup["writes"][SCENE]["entities"][ENTITY] = json!({"label":"Sound","parent":null,"components":{
        "engine.transform3d@1":engine_core::Transform::default(),
        "engine.audio_source@1":{"asset":asset,"duration_ticks":2,"gain":0.1}}});
    transaction(&project, setup).unwrap();
    let observed = guards(&project);
    let mut request = json!({"path":RECIPE,"expected_revision":null,"source_hash":asset,
        "query_observation":observed["observation"],"track":{
        "id":"97000000-0000-4000-8000-000000000003","label":"Sound source","source_path":"sources/sound.wav",
        "asset_id":asset,"importer":{"kind":"copy"},"bindings":[{"kind":"reference","scene":SCENE,
        "entity_id":ENTITY,"component":"engine.audio_source@1","field":"/asset"}]}});
    let plan = pipeline(&project, json!({"operation":"prepare","request":request})).unwrap();
    project
        .create_scene("new-consumer.scene.json", "empty")
        .unwrap();
    assert_eq!(
        pipeline(&project, json!({"operation":"prepare","request":request}))
            .unwrap_err()
            .code,
        "stale_query_observation"
    );
    assert_eq!(
        pipeline(
            &project,
            json!({"operation":"apply","request_id":"stale","request":request,
        "preparation_hash":plan["preparation_hash"]})
        )
        .unwrap_err()
        .code,
        "stale_query_observation"
    );
    assert!(!project.root().join(RECIPE).exists());

    // This is a deliberate fresh observation/new review after confirmed conflict.
    request["query_observation"] = guards(&project)["observation"].clone();
    let plan = pipeline(&project, json!({"operation":"prepare","request":request})).unwrap();
    let apply = json!({"operation":"apply","request_id":"adopt","request":request,"preparation_hash":plan["preparation_hash"]});
    let receipt = pipeline(&project, apply.clone()).unwrap();
    project.create_scene("later.scene.json", "empty").unwrap();
    assert_eq!(pipeline(&project, apply).unwrap(), receipt);

    source(&project, &wave(2));
    let asset_state = pipeline(&project, json!({"operation":"inspect","path":RECIPE})).unwrap();
    let request = json!({"path":RECIPE,"expected_revision":asset_state["read_set"][RECIPE]["revision"],
        "source_hash":asset_state["source"]["hash"],"query_observation":guards(&project)["observation"]});
    let plan = pipeline(&project, json!({"operation":"prepare","request":request})).unwrap();
    let replacement = plan["source_hash"].as_str().unwrap();
    assert!(project.asset_bytes(replacement).is_err());
    project.create_scene("another.scene.json", "empty").unwrap();
    assert_eq!(
        pipeline(
            &project,
            json!({"operation":"apply","request_id":"reimport-stale","request":request,
        "preparation_hash":plan["preparation_hash"]})
        )
        .unwrap_err()
        .code,
        "stale_query_observation"
    );
    assert!(
        !project
            .root()
            .join(Path::new("assets").join(format!("{replacement}.wav")))
            .exists()
    );
    assert_eq!(
        read(&project, SCENE)["entities"][ENTITY]["components"]["engine.audio_source@1"]["asset"],
        asset
    );
}
