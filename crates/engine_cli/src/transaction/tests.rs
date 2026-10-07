//! Recovery fixtures call the same stage/decision functions as production, then
//! stop at exact publication boundaries. Direct writes below simulate crashes or
//! noncooperating editors; normal edits use Project operations.
use super::*;
use crate::transaction::{DocumentGuard, TransactionRequest, validation};
use crate::{
    project::Project,
    store::{atomic_write, catalog_revision, digest},
};
use engine_model::Scene;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, sync::mpsc, time::Duration};

const A: &str = "scenes/a.scene.json";
const B: &str = "scenes/b.scene.json";
const META: &str = "eb000000-0000-4000-8000-000000000001";
const EDGE: &str = "eb000000-0000-4000-8000-000000000002";
const ANCHOR: &str = "eb000000-0000-4000-8000-000000000003";

struct Fixture {
    _directory: tempfile::TempDir,
    project: Project,
}
impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        for path in [A, B] {
            project.create_scene(path, "empty").unwrap();
        }
        Self {
            _directory: directory,
            project,
        }
    }
    fn bytes(&self, path: &str) -> Vec<u8> {
        fs::read(self.project.root().join(path)).unwrap()
    }
    fn scene(&self, path: &str) -> Scene {
        serde_json::from_slice(&self.bytes(path)).unwrap()
    }
    fn guards(&self) -> BTreeMap<String, DocumentGuard> {
        [A, B]
            .into_iter()
            .map(|path| {
                (
                    path.into(),
                    DocumentGuard {
                        document_id: self.scene(path).id,
                        revision: Some(digest(&self.bytes(path))),
                    },
                )
            })
            .collect()
    }
    fn request(&self, id: &str) -> TransactionRequest {
        let writes = [A, B]
            .into_iter()
            .map(|path| {
                let mut scene = self.scene(path);
                scene.label = format!("Updated {path}");
                (path.into(), Some(scene))
            })
            .collect();
        TransactionRequest::Apply {
            request_id: id.into(),
            validation_catalog: catalog_revision(),
            read_set: self.guards(),
            writes,
            world_roots: vec![],
        }
    }
    fn apply(&self, value: Value) -> Result<Value, crate::CliError> {
        self.project
            .transaction(serde_json::from_value(value).unwrap())
    }
    fn decide(&self, id: &str) -> (StoredDecision, Vec<validation::StagedDocument>) {
        let request = self.request(id);
        let hash = digest(&serde_json::to_vec(&request).unwrap());
        let TransactionRequest::Apply {
            request_id,
            validation_catalog,
            read_set,
            writes,
            world_roots,
        } = request
        else {
            unreachable!()
        };
        let writes = writes
            .into_iter()
            .map(|(path, scene)| {
                (
                    path,
                    scene.map(|s| s.to_pretty_json().unwrap().into_bytes()),
                )
            })
            .collect();
        let documents =
            validation::stage(&self.project, &validation_catalog, &read_set, writes).unwrap();
        let stored = decide(
            &self.project,
            request_id,
            hash,
            validation_catalog,
            &documents,
            world_roots,
            None,
        )
        .unwrap();
        (stored, documents)
    }
}

#[test]
fn group_retry_stale_guards_and_guarded_undo_preserve_exact_bytes() {
    let fixture = Fixture::new();
    let before = [fixture.bytes(A), fixture.bytes(B)];
    let request = serde_json::to_value(fixture.request("edit")).unwrap();
    let receipt = fixture.apply(request.clone()).unwrap();
    assert_eq!(receipt["status"], "committed");
    assert_eq!(fixture.apply(request.clone()).unwrap(), receipt);
    let mut reused = request.clone();
    reused["writes"][A]["label"] = json!("different");
    assert_eq!(
        fixture.apply(reused).unwrap_err().code,
        "request_id_conflict"
    );
    let mut stale = request;
    stale["request_id"] = json!("stale");
    assert_eq!(fixture.apply(stale).unwrap_err().code, "revision_conflict");
    let undo = json!({"operation":"undo","request_id":"undo","transaction_id":receipt["transaction_id"],"validation_catalog":catalog_revision(),"read_set":fixture.guards()});
    let undone = fixture.apply(undo.clone()).unwrap();
    assert_eq!(fixture.apply(undo).unwrap(), undone);
    assert_eq!([fixture.bytes(A), fixture.bytes(B)], before);
    assert_eq!(
        fixture
            .apply(json!({"operation":"status","request_id":"edit"}))
            .unwrap(),
        receipt
    );
}

#[test]
fn recovery_completes_before_partial_and_after_publication_boundaries() {
    for count in 0..=2 {
        let fixture = Fixture::new();
        let guard = fixture.project.authored_guard().unwrap();
        let (stored, documents) = fixture.decide("interrupted");
        for document in documents.iter().take(count) {
            atomic_write(
                &fixture.project.root().join(&document.path),
                document.after.as_ref().unwrap(),
            )
            .unwrap();
        }
        if count == 2 {
            // Crash after the commit marker, before the request index or clearing pending.
            let pointer = DecisionPointer {
                transaction_id: stored.decision.receipt.transaction_id.clone(),
                checksum: stored.checksum.clone(),
            };
            publish_marker(
                &group(&fixture.project, &pointer.transaction_id)
                    .unwrap()
                    .join("committed.json"),
                &encode(&pointer).unwrap(),
            )
            .unwrap();
        }
        drop(guard);
        fixture.project.inspect(A).unwrap(); // Public cooperating read performs recovery.
        for document in documents {
            assert_eq!(fixture.bytes(&document.path), document.after.unwrap());
        }
        assert!(!has_pending(&fixture.project).unwrap());
        assert_eq!(
            fixture
                .apply(json!({"operation":"status","request_id":"interrupted"}))
                .unwrap()["transaction_id"],
            stored.decision.receipt.transaction_id
        );
    }
}

#[test]
fn a_late_third_value_is_checked_before_any_remaining_document_is_written() {
    let fixture = Fixture::new();
    let before = fixture.bytes(A);
    let guard = fixture.project.authored_guard().unwrap();
    let (_, documents) = fixture.decide("conflict");
    let mut external = fixture.scene(B);
    external.label = "external editor".into();
    let external = external.to_pretty_json().unwrap().into_bytes();
    fs::write(fixture.project.root().join(B), &external).unwrap();
    drop(guard);
    assert_eq!(
        fixture.project.inspect(A).unwrap_err().code,
        "reconciliation_required"
    );
    assert_eq!(
        fixture.bytes(A),
        before,
        "recovery must not publish A before detecting B's conflict"
    );
    assert_eq!(fixture.bytes(B), external);
    assert!(has_pending(&fixture.project).unwrap());
    // Explicit reconciliation to a recorded before value permits normal recovery.
    fs::write(
        fixture.project.root().join(B),
        documents[1].before.as_ref().unwrap(),
    )
    .unwrap();
    fixture.apply(json!({"operation":"recover"})).unwrap();
    assert_eq!(
        fixture.bytes(A),
        documents[0].after.as_ref().unwrap().clone()
    );
}

#[test]
fn observation_refuses_pending_without_recovery_and_readers_wait_for_complete_group() {
    let fixture = Fixture::new();
    let before = fixture.bytes(B);
    let guard = fixture.project.authored_guard().unwrap();
    let (_, documents) = fixture.decide("reader");
    atomic_write(
        &fixture.project.root().join(A),
        documents[0].after.as_ref().unwrap(),
    )
    .unwrap();
    let project = fixture.project.clone();
    let (started, start) = mpsc::channel();
    let (done, receive) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        started.send(()).unwrap();
        let observed = project.observation_guard();
        done.send(observed.err().map(|error| error.code)).unwrap();
    });
    start.recv().unwrap();
    assert!(
        receive.recv_timeout(Duration::from_millis(50)).is_err(),
        "another thread cannot inherit this thread's guard"
    );
    drop(guard);
    assert_eq!(
        receive.recv_timeout(Duration::from_secs(3)).unwrap(),
        Some("pending_recovery".into())
    );
    worker.join().unwrap();
    assert_eq!(fixture.bytes(B), before);
    assert!(has_pending(&fixture.project).unwrap());
    let descriptions = fixture.project.describe().unwrap();
    assert!(
        descriptions["scenes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|scene| scene["label"].as_str().unwrap().starts_with("Updated"))
    );
}

#[test]
fn archived_bytes_are_verified_but_roll_forward_does_not_readmit_the_decision() {
    for corrupt_bytes in [false, true] {
        let fixture = Fixture::new();
        let before = fixture.bytes(A);
        let guard = fixture.project.authored_guard().unwrap();
        let (mut stored, _) = fixture.decide("corrupt");
        let directory = group(&fixture.project, &stored.decision.receipt.transaction_id).unwrap();
        if corrupt_bytes {
            fs::write(snapshot_path(&directory, 1, false), b"corrupt").unwrap();
        } else {
            stored.decision.receipt.validation_catalog = "0".repeat(64);
            stored.checksum = digest(&encode(&stored.decision).unwrap());
            atomic_write(&directory.join("decision.json"), &encode(&stored).unwrap()).unwrap();
            atomic_write(
                &pending(&fixture.project),
                &encode(&DecisionPointer {
                    transaction_id: stored.decision.receipt.transaction_id.clone(),
                    checksum: stored.checksum.clone(),
                })
                .unwrap(),
            )
            .unwrap();
        }
        drop(guard);
        if corrupt_bytes {
            assert_eq!(
                fixture.project.inspect(A).unwrap_err().code,
                "transaction_corrupt"
            );
            assert_eq!(fixture.bytes(A), before);
        } else {
            fixture.project.inspect(A).unwrap();
            let receipt = fixture
                .apply(json!({"operation":"status","request_id":"corrupt"}))
                .unwrap();
            assert_eq!(
                receipt["validation_catalog"],
                "0".repeat(64),
                "recovery preserves the recorded admission"
            );
            let mut next = serde_json::to_value(fixture.request("new-edit")).unwrap();
            next["validation_catalog"] = json!("0".repeat(64));
            assert_eq!(
                fixture.apply(next).unwrap_err().code,
                "catalog_conflict",
                "a new edit must use the current catalog"
            );
        }
    }
}

#[test]
fn final_world_can_add_member_and_edge_together_and_undo_creation() {
    let fixture = Fixture::new();
    let hub_id = fixture.scene(A).id;
    let new_id = uuid::Uuid::new_v4().to_string();
    let new_path = "scenes/new/mission.scene.json";
    let mut hub = serde_json::to_value(fixture.scene(A)).unwrap();
    hub["entities"][META] = json!({"label":"Campaign","parent":null,"components":{
        "engine.world@1":{"entry_scene":hub_id,"scenes":{hub_id.clone():{"path":A},new_id.clone():{"path":new_path}},"transitions":{EDGE:{"label":"Go","from":hub_id,"to":new_id,"entry_anchor":ANCHOR}}}
    }});
    let member = json!({"schema_version":1,"id":new_id,"label":"New mission","entities":{ANCHOR:{"label":"Arrival","parent":null,"components":{"engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}}}}});
    let mut guards = fixture.guards();
    guards.remove(B);
    guards.insert(
        new_path.into(),
        DocumentGuard {
            document_id: new_id.clone(),
            revision: None,
        },
    );
    let request = json!({"operation":"apply","request_id":"add-world","validation_catalog":catalog_revision(),"read_set":guards,"writes":{A:hub,new_path:member},"world_roots":[A]});
    let receipt = fixture.apply(request).unwrap();
    assert_eq!(receipt["validated_worlds"].as_array().unwrap().len(), 1);
    assert_eq!(
        fixture
            .project
            .world(serde_json::from_value(json!({"path":A})).unwrap())
            .unwrap()["scenes"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    for path in [A, new_path] {
        let observed = fixture.project.inspect(path).unwrap();
        guards.insert(
            path.into(),
            DocumentGuard {
                document_id: observed["document_id"].as_str().unwrap().into(),
                revision: Some(observed["document_revision"].as_str().unwrap().into()),
            },
        );
    }
    fixture.apply(json!({"operation":"undo","request_id":"undo-world","transaction_id":receipt["transaction_id"],"validation_catalog":catalog_revision(),"read_set":guards})).unwrap();
    assert!(!fixture.project.root().join(new_path).exists());
    assert!(fixture.scene(A).entities.is_empty());
}

#[test]
fn missing_world_dependency_bad_anchor_asset_or_document_id_rejects_without_writes() {
    let fixture = Fixture::new();
    let before = fixture.bytes(A);
    let mut request = serde_json::to_value(fixture.request("invalid-world")).unwrap();
    let hub = fixture.scene(A).id;
    let mission = fixture.scene(B).id;
    request["writes"][A]["entities"][META] = json!({"label":"Campaign","parent":null,"components":{"engine.world@1":{
        "entry_scene":hub,"scenes":{hub.clone():{"path":A},mission.clone():{"path":B}},"transitions":{EDGE:{"label":"Go","from":hub,"to":mission,"entry_anchor":ANCHOR}}
    }}});
    assert_eq!(
        fixture.apply(request.clone()).unwrap_err().code,
        "world_invalid"
    );
    request["read_set"].as_object_mut().unwrap().remove(B);
    request["writes"].as_object_mut().unwrap().remove(B);
    assert_eq!(
        fixture.apply(request).unwrap_err().code,
        "read_set_incomplete"
    );
    let mut bad = serde_json::to_value(fixture.request("bad-id")).unwrap();
    bad["writes"][A]["id"] = json!(uuid::Uuid::new_v4().to_string());
    assert_eq!(
        fixture.apply(bad).unwrap_err().code,
        "document_identity_conflict"
    );
    let mut bad = serde_json::to_value(fixture.request("bad-asset")).unwrap();
    bad["writes"][A]["entities"][META] = json!({"label":"Mesh","parent":null,"components":{"engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.mesh@1":{"asset":"a".repeat(64)}}});
    assert_eq!(fixture.apply(bad).unwrap_err().code, "asset_not_found");
    assert_eq!(fixture.bytes(A), before);
    assert!(!has_pending(&fixture.project).unwrap());
}

#[test]
fn unchanged_dependencies_are_guarded_during_recovery() {
    let fixture = Fixture::new();
    let before = fixture.bytes(A);
    let guard = fixture.project.authored_guard().unwrap();
    let mut scene = fixture.scene(A);
    scene.label = "new".into();
    let documents = validation::stage(
        &fixture.project,
        &catalog_revision(),
        &fixture.guards(),
        BTreeMap::from([(A.into(), Some(scene.to_pretty_json().unwrap().into_bytes()))]),
    )
    .unwrap();
    decide(
        &fixture.project,
        "readonly-conflict".into(),
        "f".repeat(64),
        catalog_revision(),
        &documents,
        vec![],
        None,
    )
    .unwrap();
    let mut external = fixture.scene(B);
    external.label = "external".into();
    fs::write(
        fixture.project.root().join(B),
        external.to_pretty_json().unwrap(),
    )
    .unwrap();
    drop(guard);
    assert_eq!(
        fixture.project.inspect(A).unwrap_err().code,
        "reconciliation_required"
    );
    assert_eq!(fixture.bytes(A), before);
}

#[test]
fn bounded_request_and_read_set_reject_before_any_decision() {
    let fixture = Fixture::new();
    let mut request = serde_json::to_value(fixture.request("large")).unwrap();
    request["writes"][A]["label"] = json!("x".repeat(crate::transaction::MAX_REQUEST_BYTES));
    assert_eq!(
        fixture.apply(request).unwrap_err().code,
        "transaction_limit"
    );
    let mut request = serde_json::to_value(fixture.request("many")).unwrap();
    for index in 0..super::MAX_DOCUMENTS {
        request["read_set"][format!("scene-{index}.scene.json")] =
            json!({"document_id":uuid::Uuid::new_v4().to_string(),"revision":null});
    }
    assert_eq!(
        fixture.apply(request).unwrap_err().code,
        "transaction_limit"
    );
    assert!(!has_pending(&fixture.project).unwrap());
}

#[test]
fn aliases_are_rejected_before_a_delete_can_publish() {
    for alias in ["scenes//a.scene.json", "scenes/A.scene.json"] {
        let fixture = Fixture::new();
        let before = fixture.bytes(A);
        let observed = fixture.project.inspect(A).unwrap();
        let request = json!({"operation":"apply","request_id":"aliases","validation_catalog":catalog_revision(),
            "read_set":{A:{"document_id":observed["document_id"],"revision":observed["document_revision"]},alias:{"document_id":observed["document_id"],"revision":observed["document_revision"]}},
            "writes":{A:null,alias:observed["scene"]}});
        let error = fixture.apply(request).unwrap_err();
        assert!(
            matches!(
                error.code.as_str(),
                "invalid_scene_path" | "document_path_alias"
            ),
            "{error:?}"
        );
        assert_eq!(fixture.bytes(A), before);
        assert!(!has_pending(&fixture.project).unwrap());
    }
}

#[cfg(unix)]
#[test]
fn physical_file_aliases_are_rejected_and_existing_unicode_paths_work() {
    let fixture = Fixture::new();
    let alias = "scenes/alias.scene.json";
    fs::hard_link(
        fixture.project.root().join(A),
        fixture.project.root().join(alias),
    )
    .unwrap();
    let mut reads = fixture.guards();
    reads.insert(alias.into(), reads[A].clone());
    let mut request = serde_json::to_value(fixture.request("hardlink")).unwrap();
    request["read_set"] = json!(reads);
    assert_eq!(
        fixture.apply(request).unwrap_err().code,
        "document_path_alias"
    );
    let unicode = "scenes/世界.scene.json";
    fixture.project.create_scene(unicode, "empty").unwrap();
    let observed = fixture.project.inspect(unicode).unwrap();
    let mut scene = observed["scene"].clone();
    scene["label"] = json!("Unicode remains editable");
    fixture.apply(json!({"operation":"apply","request_id":"unicode","validation_catalog":catalog_revision(),"read_set":{unicode:{"document_id":observed["document_id"],"revision":observed["document_revision"]}},"writes":{unicode:scene}})).unwrap();
    assert_eq!(fixture.scene(unicode).label, "Unicode remains editable");
}

#[test]
fn a_prior_single_scene_journal_and_group_journal_keep_distinct_retry_receipts() {
    let fixture = Fixture::new();
    let observed = fixture.project.inspect(A).unwrap();
    let mut scene = observed["scene"].clone();
    scene["label"] = json!("Single edit");
    let request = json!({"protocol_version":"1.0","request_id":"same-id","method":"project.apply","params":{"documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},"validation_catalog":catalog_revision(),"operations":[{"op":"scene.replace","document_id":observed["document_id"],"value":scene}]}});
    let single = fixture
        .project
        .apply(A, serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    let group = fixture
        .project
        .transaction(fixture.request("same-id"))
        .unwrap();
    assert_ne!(single["transaction_id"], group["transaction_id"]);
    assert_eq!(
        fixture
            .project
            .apply(A, serde_json::from_value(request).unwrap())
            .unwrap(),
        single
    );
    assert_eq!(
        fixture
            .apply(json!({"operation":"status","request_id":"same-id"}))
            .unwrap(),
        group
    );
    assert!(fixture.scene(A).label.starts_with("Updated"));
}

#[test]
fn already_published_recovery_repeats_file_and_ancestor_barriers_before_receipts() {
    let fixture = Fixture::new();
    let guard = fixture.project.authored_guard().unwrap();
    let (stored, documents) = fixture.decide("barrier");
    for document in &documents {
        // Deliberately no sync: this models interruption after a visible write.
        fs::write(
            fixture.project.root().join(&document.path),
            document.after.as_ref().unwrap(),
        )
        .unwrap();
    }
    let mut visited = Vec::new();
    let error = finish_with_sync(&fixture.project, &stored, &documents, |path| {
        visited.push(path.to_path_buf());
        if path == fixture.project.root().join("scenes") {
            Err(crate::CliError::new(
                "injected_sync_failure",
                "Durability barrier failed",
                json!({}),
            ))
        } else {
            sync_path(path)
        }
    })
    .unwrap_err();
    assert_eq!(error.code, "injected_sync_failure");
    assert!(visited.contains(&fixture.project.root().join(A)));
    assert!(visited.contains(&fixture.project.root().join(B)));
    assert!(has_pending(&fixture.project).unwrap());
    assert!(
        !group(&fixture.project, &stored.decision.receipt.transaction_id)
            .unwrap()
            .join("committed.json")
            .exists()
    );
    drop(guard);
    fixture
        .project
        .transaction(TransactionRequest::Recover {})
        .unwrap();
    assert!(!has_pending(&fixture.project).unwrap());
}

#[test]
fn deleted_documents_still_sync_parent_and_creation_ancestors() {
    let fixture = Fixture::new();
    let guard = fixture.project.authored_guard().unwrap();
    let new_path = "scenes/deep/nested/new.scene.json";
    let mut guards = fixture.guards();
    let mut created = fixture.scene(B);
    created.id = uuid::Uuid::new_v4().to_string();
    guards.insert(
        new_path.into(),
        DocumentGuard {
            document_id: created.id.clone(),
            revision: None,
        },
    );
    let documents = validation::stage(
        &fixture.project,
        &catalog_revision(),
        &guards,
        BTreeMap::from([
            (A.into(), None),
            (
                new_path.into(),
                Some(created.to_pretty_json().unwrap().into_bytes()),
            ),
        ]),
    )
    .unwrap();
    let stored = decide(
        &fixture.project,
        "create-delete".into(),
        "f".repeat(64),
        catalog_revision(),
        &documents,
        vec![],
        None,
    )
    .unwrap();
    fs::remove_file(fixture.project.root().join(A)).unwrap();
    fs::create_dir_all(fixture.project.root().join("scenes/deep/nested")).unwrap();
    fs::write(
        fixture.project.root().join(new_path),
        created.to_pretty_json().unwrap(),
    )
    .unwrap();
    let mut visited = Vec::new();
    finish_with_sync(&fixture.project, &stored, &documents, |path| {
        visited.push(path.to_path_buf());
        sync_path(path)
    })
    .unwrap();
    for path in ["scenes/deep/nested", "scenes/deep", "scenes", ""] {
        assert!(
            visited.contains(&fixture.project.root().join(path)),
            "ancestor {path} was not synced"
        );
    }
    assert!(
        !visited.contains(&fixture.project.root().join(A)),
        "deleted inode must not be opened"
    );
    drop(guard);
}

#[test]
fn neutral_recovery_and_status_work_when_the_game_manifest_is_broken() {
    let fixture = Fixture::new();
    let guard = fixture.project.authored_guard().unwrap();
    fixture.decide("broken-game");
    fs::write(
        fixture.project.root().join("engine.toml"),
        "not valid TOML !",
    )
    .unwrap();
    drop(guard);
    fixture
        .project
        .transaction(TransactionRequest::Recover {})
        .unwrap();
    let receipt = fixture
        .project
        .transaction(TransactionRequest::Status {
            request_id: "broken-game".into(),
        })
        .unwrap();
    assert_eq!(receipt["status"], "committed");
    assert!(fixture.scene(A).label.starts_with("Updated"));
    assert!(
        !fixture
            .project
            .root()
            .join(".engine/build-status.json")
            .exists()
    );
}
