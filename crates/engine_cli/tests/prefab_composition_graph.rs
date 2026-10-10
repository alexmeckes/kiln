//! Composed source projections participate in the ordinary project observation
//! and transaction contracts, including dependencies supplied by pinned history.
use engine_cli::{project::Project, store::catalog_revision};
use serde_json::{Value, json};
use std::fs;

const LEAF: &str = "prefabs/leaf.prefab.json";
const ROOM: &str = "prefabs/room.prefab.json";
const SCENE: &str = "main.scene.json";

fn id(n: u32) -> String {
    format!("e6000000-0000-4000-8000-{n:012}")
}

fn leaf(color: [f32; 3]) -> Value {
    json!({"schema_version":1,"id":id(1),"label":"Leaf","entities":{
        id(2):{"label":"Shape","parent":null,"components":{
            "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
            "engine.shape@1":{"kind":"box","color":color}
        }}
    }})
}

fn put(project: &Project, request: &str, path: &str, previous: Value, source: Value) -> Value {
    project
        .prefab_operation(
            "put",
            json!({"request_id":request,"path":path,
        "expected_revision":previous,"template":source}),
        )
        .unwrap()
}

fn fixture() -> (tempfile::TempDir, Project, Value) {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::open(dir.path()).unwrap();
    project.create_scene(SCENE, "empty").unwrap();
    let source = put(&project, "leaf", LEAF, Value::Null, leaf([1., 0., 0.]));
    put(
        &project,
        "room",
        ROOM,
        Value::Null,
        json!({
            "schema_version":1,"id":id(3),"label":"Room","entities":{},
            "composition":{"nested":[{"id":id(4),"source":{"path":LEAF,"revision":source["revision"]}}]}
        }),
    );
    (dir, project, source)
}

fn query(project: &Project) -> Value {
    project
        .query(
            serde_json::from_value(json!({"operation":"entities",
        "filter":{"paths":[ROOM],"components":["engine.shape@1"]},
        "fields":["/components/engine.shape@1/color"]}))
            .unwrap(),
        )
        .unwrap()
}

fn guards(project: &Project, page: &Value) -> Value {
    project
        .query(
            serde_json::from_value(json!({"operation":"guards",
        "observation":page["observation"]}))
            .unwrap(),
        )
        .unwrap()
}

#[test]
fn inherited_query_rows_explain_projection_and_child_changes_stale_observation() {
    let (_dir, project, source) = fixture();
    let before = query(&project);
    assert_eq!(before["rows"].as_array().unwrap().len(), 1);
    let row = &before["rows"][0];
    assert_eq!(row["ownership"]["projection"], "resolved_prefab");
    assert_eq!(row["ownership"]["effective_entity_id"], row["entity_id"]);
    assert!(row["ownership"]["source_entity_id"].is_null());
    assert_eq!(row["ownership"]["provenance_operation"], "prefab.inspect");
    assert_eq!(row["fields"][0]["value"], json!([1., 0., 0.]));
    put(
        &project,
        "leaf-new",
        LEAF,
        source["revision"].clone(),
        leaf([0., 1., 0.]),
    );
    let after = query(&project);
    assert_eq!(
        before["rows"], after["rows"],
        "A pinned parent keeps its old resolved values"
    );
    assert_ne!(before["observation"], after["observation"]);
    let error = project
        .query(
            serde_json::from_value(json!({"operation":"guards",
        "observation":before["observation"]}))
            .unwrap(),
        )
        .unwrap_err();
    assert_eq!(error.code, "stale_query_observation");
}

#[test]
fn transactions_require_complete_composed_dependency_guards() {
    let (dir, project, _) = fixture();
    let page = query(&project);
    let observed = guards(&project, &page);
    let before = fs::read(dir.path().join(SCENE)).unwrap();
    let mut candidate: Value = serde_json::from_slice(&before).unwrap();
    candidate["label"] = json!("Guarded change");
    let mut read_set = observed["read_set"].clone();
    read_set.as_object_mut().unwrap().remove(LEAF);
    let request = json!({"operation":"apply_content","request_id":"incomplete",
        "validation_catalog":catalog_revision(),"read_set":read_set,
        "writes":{SCENE:candidate}});
    let error = project
        .transaction(serde_json::from_value(request).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "read_set_incomplete");
    assert_eq!(fs::read(dir.path().join(SCENE)).unwrap(), before);
    let request = json!({"operation":"apply_content","request_id":"complete",
        "validation_catalog":catalog_revision(),"read_set":observed["read_set"],
        "writes":{SCENE:candidate}});
    project
        .transaction(serde_json::from_value(request).unwrap())
        .unwrap();
    let actual: Value = serde_json::from_slice(&fs::read(dir.path().join(SCENE)).unwrap()).unwrap();
    assert_eq!(actual["label"], "Guarded change");
}

#[test]
fn absent_archived_dependency_is_guarded_and_new_source_invalidates_it() {
    let (dir, project, _) = fixture();
    fs::remove_file(dir.path().join(LEAF)).unwrap();
    let page = query(&project);
    let observed = guards(&project, &page);
    assert!(observed["read_set"][LEAF]["revision"].is_null());
    assert_eq!(observed["read_set"][LEAF]["document_id"], id(1));
    put(&project, "recreated", LEAF, Value::Null, leaf([0., 1., 0.]));
    let error = project
        .query(
            serde_json::from_value(json!({"operation":"guards",
        "observation":page["observation"]}))
            .unwrap(),
        )
        .unwrap_err();
    assert_eq!(error.code, "stale_query_observation");
}

#[test]
fn absent_prefab_guards_survive_transaction_retry_and_undo() {
    let (dir, project, _) = fixture();
    fs::remove_file(dir.path().join(LEAF)).unwrap();
    let observed = guards(&project, &query(&project));
    let before = fs::read(dir.path().join(SCENE)).unwrap();
    let mut candidate: Value = serde_json::from_slice(&before).unwrap();
    candidate["label"] = json!("Archived dependency");
    let request = json!({"operation":"apply_content","request_id":"absent-dependency",
        "validation_catalog":catalog_revision(),"read_set":observed["read_set"],
        "writes":{SCENE:candidate}});
    let receipt = project
        .transaction(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    let retry = project
        .transaction(serde_json::from_value(request).unwrap())
        .unwrap();
    assert_eq!(receipt, retry);
    let current = guards(&project, &query(&project));
    let undo = json!({"operation":"undo","request_id":"undo-absent-dependency",
        "transaction_id":receipt["transaction_id"],"validation_catalog":catalog_revision(),
        "read_set":current["read_set"]});
    project
        .transaction(serde_json::from_value(undo).unwrap())
        .unwrap();
    assert_eq!(fs::read(dir.path().join(SCENE)).unwrap(), before);
    assert!(!dir.path().join(LEAF).exists());
}
