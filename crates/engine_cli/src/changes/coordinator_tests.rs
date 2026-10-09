//! Coordinator crashes never repeat admitted callbacks or hide a durable source
//! transaction behind failures in the auxiliary experiment receipt store.
use super::*;
use crate::{store::catalog_revision, transaction::DocumentGuard};
use std::fs;

const SCENE: &str = "main.scene.json";

fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene(SCENE, "empty").unwrap();
    (directory, project)
}

#[test]
fn selected_application_pin_requires_the_executing_authoring_worker() {
    require_current_application(&std::env::current_exe().unwrap()).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let selected = directory.path().join("newly-selected-worker");
    fs::write(&selected, b"a different compiled application").unwrap();
    assert_eq!(
        require_current_application(&selected).unwrap_err().code,
        "change_build_conflict"
    );
}

fn publish_request() -> ChangeRequest {
    ChangeRequest::Publish {
        candidate_id: "1".repeat(64),
        evaluation_id: "2".repeat(64),
        request_id: "committed-publish".into(),
    }
}

fn committed(project: &Project) -> Value {
    let bytes = fs::read(project.root().join(SCENE)).unwrap();
    let mut scene: engine_model::Scene = serde_json::from_slice(&bytes).unwrap();
    scene.label = "Published candidate".into();
    project
        .transaction(TransactionRequest::ApplyContent {
            request_id: "committed-publish".into(),
            validation_catalog: catalog_revision(),
            read_set: BTreeMap::from([(
                SCENE.into(),
                DocumentGuard {
                    document_id: scene.id.clone(),
                    revision: Some(digest(&bytes)),
                },
            )]),
            writes: BTreeMap::from([(SCENE.into(), Some(crate::wire_value(&scene).unwrap()))]),
            world_roots: vec![],
            request_context_digest: Some(engine_core::canonical_hash(&publish_request()).unwrap()),
            query_observation: None,
        })
        .unwrap()
}

fn externally_change_scene(project: &Project) -> Vec<u8> {
    let path = project.root().join(SCENE);
    let mut scene: engine_model::Scene = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    scene.label = "Later unrelated edit".into();
    let bytes = serde_json::to_vec_pretty(&scene).unwrap();
    fs::write(path, &bytes).unwrap();
    bytes
}

#[test]
fn full_auxiliary_store_retains_committed_publication_and_exact_transaction_replay() {
    let (_directory, project) = fixture();
    let receipt = committed(&project);
    let expected = publication(&"1".repeat(64), &"2".repeat(64), receipt.clone());
    {
        let records = Records::open(project.root()).unwrap();
        for index in 0..512 {
            fs::write(records.path("bundles", &format!("filler-{index}")), b"{}").unwrap();
        }
        let result = record_publication(
            &records,
            "committed-publish",
            &engine_core::canonical_hash(&publish_request()).unwrap(),
            expected.clone(),
        );
        assert_eq!(result["status"], "published");
        assert_eq!(result["transaction"], receipt);
        assert_eq!(
            result["receipt_recording"]["cause"]["code"],
            "change_storage_limit"
        );
    }
    let later = externally_change_scene(&project);
    let retry = project.change(publish_request()).unwrap();
    assert_eq!(retry["status"], "published");
    assert_eq!(retry["transaction"], receipt);
    assert_eq!(fs::read(project.root().join(SCENE)).unwrap(), later);
    for entry in fs::read_dir(project.root().join(".engine/changes/bundles")).unwrap() {
        fs::remove_file(entry.unwrap().path()).unwrap();
    }
    assert_eq!(project.change(publish_request()).unwrap(), expected);
    assert_eq!(project.change(publish_request()).unwrap(), expected);
}

#[test]
fn corrupt_auxiliary_receipt_cannot_hide_a_committed_transaction_or_change_its_context() {
    let (_directory, project) = fixture();
    let receipt = committed(&project);
    {
        let records = Records::open(project.root()).unwrap();
        fs::write(
            records.path("receipts", &digest(b"committed-publish")),
            b"{}",
        )
        .unwrap();
    }
    let later = externally_change_scene(&project);
    let retry = project.change(publish_request()).unwrap();
    assert_eq!(retry["status"], "published");
    assert_eq!(retry["transaction"], receipt);
    assert_eq!(
        retry["receipt_recording"]["cause"]["code"],
        "change_corrupt"
    );
    assert_eq!(fs::read(project.root().join(SCENE)).unwrap(), later);
    let altered = ChangeRequest::Publish {
        candidate_id: "3".repeat(64),
        evaluation_id: "2".repeat(64),
        request_id: "committed-publish".into(),
    };
    assert_eq!(
        project.change(altered).unwrap_err().code,
        "request_id_conflict"
    );
}

#[test]
fn interrupted_evaluation_retry_returns_admission_without_loading_or_running_candidate() {
    let (_directory, project) = fixture();
    let request = ChangeRequest::Evaluate {
        candidate_id: "4".repeat(64),
        request_id: "interrupted".into(),
    };
    let hash = engine_core::canonical_hash(&request).unwrap();
    let admission = evaluation_admission(&"4".repeat(64), "interrupted");
    {
        let records = Records::open(project.root()).unwrap();
        records
            .save_receipt("interrupted", &hash, &admission)
            .unwrap();
    }
    // There is intentionally no candidate artifact or executable. Re-entering
    // evaluation would fail its lookup; a replay returns the recorded admission.
    assert_eq!(project.change(request).unwrap(), admission);
    let records = Records::open(project.root()).unwrap();
    let completed = json!({"candidate_id":"4".repeat(64),"status":"failed","passed":false,
        "interrupted":false,"failure":{"code":"change_evidence_limit"}});
    records
        .finish_evaluation("interrupted", &hash, &admission, &completed)
        .unwrap();
    assert_eq!(
        records.receipt("interrupted", &hash).unwrap(),
        Some(completed)
    );
    assert_eq!(
        records
            .finish_evaluation("interrupted", &hash, &admission, &json!({}))
            .unwrap_err()
            .code,
        "change_corrupt"
    );
}

#[test]
fn full_store_preserves_evaluation_admission_and_corrupt_receipt_shapes_are_rejected() {
    let (_directory, project) = fixture();
    let records = Records::open(project.root()).unwrap();
    let hash = "a".repeat(64);
    let admission = evaluation_admission(&"4".repeat(64), "interrupted");
    records
        .save_receipt("interrupted", &hash, &admission)
        .unwrap();
    for index in 0..511 {
        fs::write(records.path("bundles", &format!("filler-{index}")), b"{}").unwrap();
    }
    assert_eq!(
        records
            .finish_evaluation("interrupted", &hash, &admission, &json!({"passed":true}))
            .unwrap_err()
            .code,
        "change_storage_limit"
    );
    assert_eq!(
        records.receipt("interrupted", &hash).unwrap(),
        Some(admission)
    );
    let payload = json!({"request_digest":hash});
    let malformed =
        json!({"sha256":digest(&serde_json::to_vec(&payload).unwrap()),"payload":payload});
    fs::write(
        records.path("receipts", &digest(b"malformed")),
        serde_json::to_vec(&malformed).unwrap(),
    )
    .unwrap();
    assert_eq!(
        records.receipt("malformed", &hash).unwrap_err().code,
        "change_corrupt"
    );
}

#[cfg(unix)]
#[test]
fn executable_pin_retry_finishes_permissions_after_an_interrupted_copy() {
    use std::os::unix::fs::PermissionsExt;
    let (_directory, project) = fixture();
    let records = Records::open(project.root()).unwrap();
    let source = project.root().join("source-executable");
    fs::write(&source, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&source, fs::Permissions::from_mode(0o700)).unwrap();
    let (pinned, _) = records.pin_executable(&source).unwrap();
    fs::set_permissions(&pinned, fs::Permissions::from_mode(0o600)).unwrap();
    records.pin_executable(&source).unwrap();
    assert_eq!(
        fs::metadata(pinned).unwrap().permissions().mode() & 0o777,
        0o700
    );
}
