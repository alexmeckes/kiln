use engine_cli::store::{ApplyRequest, SceneStore, atomic_write_new, digest};
use engine_cli::{Cli, Command, execute};
use engine_legacy::sample_scene;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::process::Command as Process;
use tempfile::TempDir;

struct Fixture {
    _directory: TempDir,
    scene: PathBuf,
    original: Vec<u8>,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let scene = directory.path().join("scene.json");
        let original = sample_scene().to_pretty_json().unwrap().into_bytes();
        fs::write(&scene, &original).unwrap();
        Self {
            _directory: directory,
            scene,
            original,
        }
    }

    fn request(&self, request_id: &str) -> Value {
        let bytes = fs::read(&self.scene).unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        let (entity_id, entity) = value["entities"]
            .as_object()
            .unwrap()
            .iter()
            .find(|(_, entity)| {
                entity["components"]["engine.transform3d@1"]["translation"].is_array()
            })
            .expect("sample has an authored transform");
        let expected = entity["components"]["engine.transform3d@1"]["translation"].clone();
        let mut updated = expected.clone();
        updated[0] = json!(expected[0].as_f64().unwrap() + 1.0);
        json!({
            "protocol_version": "1.0",
            "request_id": request_id,
            "method": "project.apply",
            "params": {
                "documents": { value["id"].as_str().unwrap(): digest(&bytes) },
                "operations": [{
                    "op": "component.set",
                    "document_id": value["id"],
                    "entity_id": entity_id,
                    "component": "engine.transform3d@1",
                    "pointer": "/translation",
                    "expected": expected,
                    "value": updated,
                }],
            },
        })
    }

    fn apply(&self, request: Value) -> Result<Value, engine_cli::CliError> {
        let request: ApplyRequest = serde_json::from_value(request).unwrap();
        SceneStore::open(&self.scene)?.apply(request)
    }

    fn history(&self) -> PathBuf {
        let canonical = fs::canonicalize(&self.scene).unwrap();
        self.scene
            .parent()
            .unwrap()
            .join(".engine/scenes")
            .join(digest(canonical.to_str().unwrap().as_bytes()))
    }

    // A process may die after persisting a decision, before installing bytes or receipts.
    // Recreate that on-disk state using snapshots from a real successful transaction.
    fn interrupt_receipt(&self, receipt: &Value) {
        let history = self.history();
        let transaction = receipt["transaction_id"].as_str().unwrap();
        let request = receipt["request_id"].as_str().unwrap();
        fs::write(
            history.join("pending.json"),
            serde_json::to_vec_pretty(receipt).unwrap(),
        )
        .unwrap();
        fs::remove_file(
            history
                .join("transactions")
                .join(transaction)
                .join("receipt.json"),
        )
        .unwrap();
        fs::remove_file(
            history
                .join("requests")
                .join(format!("{}.json", digest(request.as_bytes()))),
        )
        .unwrap();
    }
}

#[test]
fn stale_revision_preserves_external_file_bytes() {
    let fixture = Fixture::new();
    let request = fixture.request("stale");
    let external = [fixture.original.as_slice(), b"\n"].concat();
    fs::write(&fixture.scene, &external).unwrap();
    let error = fixture.apply(request).unwrap_err();
    assert_eq!(error.code, "revision_conflict");
    assert_eq!(fs::read(&fixture.scene).unwrap(), external);
}

#[test]
fn concurrent_guarded_writers_cannot_both_commit_the_same_revision() {
    let fixture = Fixture::new();
    let mut second = fixture.request("writer-two");
    second["params"]["operations"][0]["value"][0] = json!(42.0);
    let requests = [fixture.request("writer-one"), second];
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let workers: Vec<_> = requests
        .into_iter()
        .map(|request| {
            let path = fixture.scene.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                let mut store = SceneStore::open(&path)?;
                store.apply(serde_json::from_value(request).unwrap())
            })
        })
        .collect();
    let results: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter_map(|result| result.as_ref().err())
            .next()
            .unwrap()
            .code,
        "revision_conflict"
    );
    assert!(
        SceneStore::open(&fixture.scene)
            .unwrap()
            .read_scene()
            .is_ok()
    );
}

#[test]
fn a_bad_operation_rejects_the_entire_batch_without_receipt() {
    let fixture = Fixture::new();
    let mut request = fixture.request("bad-batch");
    let mut second = request["params"]["operations"][0].clone();
    second["expected"] = second["value"].clone();
    second["value"] = json!("not a vector");
    request["params"]["operations"]
        .as_array_mut()
        .unwrap()
        .push(second);
    assert_eq!(
        fixture.apply(request).unwrap_err().code,
        "validation_failed"
    );
    assert_eq!(fs::read(&fixture.scene).unwrap(), fixture.original);
    assert_eq!(
        SceneStore::open(&fixture.scene)
            .unwrap()
            .transaction("bad-batch")
            .unwrap_err()
            .code,
        "transaction_not_found"
    );
}

#[test]
fn old_property_value_is_a_real_precondition() {
    let fixture = Fixture::new();
    let mut request = fixture.request("wrong-value");
    request["params"]["operations"][0]["expected"] = json!([99, 99, 99]);
    assert_eq!(fixture.apply(request).unwrap_err().code, "value_conflict");
    assert_eq!(fs::read(&fixture.scene).unwrap(), fixture.original);
}

#[test]
fn identical_retry_returns_the_original_receipt_and_different_payload_fails() {
    let fixture = Fixture::new();
    let request = fixture.request("../../opaque-request-id");
    let first = fixture.apply(request.clone()).unwrap();
    let committed = fs::read(&fixture.scene).unwrap();
    assert_eq!(fixture.apply(request.clone()).unwrap(), first);
    assert_eq!(fs::read(&fixture.scene).unwrap(), committed);
    let mut changed = request;
    changed["params"]["operations"][0]["value"] = json!([20, 1, 20]);
    assert_eq!(
        fixture.apply(changed).unwrap_err().code,
        "request_id_conflict"
    );
    assert_eq!(
        SceneStore::open(&fixture.scene)
            .unwrap()
            .transaction("../../opaque-request-id")
            .unwrap(),
        first
    );
    let request_file = fixture
        .history()
        .join("requests")
        .join(format!("{}.json", digest(b"../../opaque-request-id")));
    assert!(request_file.is_file());
}

#[test]
fn undo_restores_exact_bytes_and_is_itself_idempotent() {
    let fixture = Fixture::new();
    let receipt = fixture.apply(fixture.request("move")).unwrap();
    let transaction = receipt["transaction_id"].as_str().unwrap();
    let undo = SceneStore::open(&fixture.scene)
        .unwrap()
        .undo(transaction, "undo-move".into())
        .unwrap();
    assert_eq!(fs::read(&fixture.scene).unwrap(), fixture.original);
    assert_eq!(undo["kind"], "undo");
    assert_eq!(undo["undo_of"], transaction);
    assert_eq!(
        SceneStore::open(&fixture.scene)
            .unwrap()
            .undo(transaction, "undo-move".into())
            .unwrap(),
        undo
    );
}

#[test]
fn undo_never_overwrites_a_subsequent_scene_edit() {
    let fixture = Fixture::new();
    let first = fixture.apply(fixture.request("first")).unwrap();
    fixture.apply(fixture.request("second")).unwrap();
    let before_undo = fs::read(&fixture.scene).unwrap();
    let error = SceneStore::open(&fixture.scene)
        .unwrap()
        .undo(
            first["transaction_id"].as_str().unwrap(),
            "undo-first".into(),
        )
        .unwrap_err();
    assert_eq!(error.code, "undo_conflict");
    assert_eq!(fs::read(&fixture.scene).unwrap(), before_undo);
}

#[test]
fn recovery_completes_a_durable_decision_before_scene_replacement() {
    let fixture = Fixture::new();
    let receipt = fixture
        .apply(fixture.request("crash-before-replace"))
        .unwrap();
    let committed = fs::read(&fixture.scene).unwrap();
    fixture.interrupt_receipt(&receipt);
    fs::write(&fixture.scene, &fixture.original).unwrap();
    let recovered = SceneStore::open(&fixture.scene).unwrap();
    assert_eq!(
        recovered.transaction("crash-before-replace").unwrap(),
        receipt
    );
    assert_eq!(fs::read(&fixture.scene).unwrap(), committed);
    assert!(!fixture.history().join("pending.json").exists());
}

#[test]
fn recovery_recreates_receipts_after_scene_replacement() {
    let fixture = Fixture::new();
    let receipt = fixture
        .apply(fixture.request("crash-after-replace"))
        .unwrap();
    let committed = fs::read(&fixture.scene).unwrap();
    fixture.interrupt_receipt(&receipt);
    assert_eq!(
        SceneStore::open(&fixture.scene)
            .unwrap()
            .transaction("crash-after-replace")
            .unwrap(),
        receipt
    );
    assert_eq!(fs::read(&fixture.scene).unwrap(), committed);
}

#[test]
fn recovery_preserves_a_third_value_and_pending_evidence() {
    let fixture = Fixture::new();
    let receipt = fixture
        .apply(fixture.request("crash-external-change"))
        .unwrap();
    fixture.interrupt_receipt(&receipt);
    let external = [fixture.original.as_slice(), b"\n\n"].concat();
    fs::write(&fixture.scene, &external).unwrap();
    let error = match SceneStore::open(&fixture.scene) {
        Ok(_) => panic!("recovery must reject third-value content"),
        Err(error) => error,
    };
    assert_eq!(error.code, "reconciliation_required");
    assert_eq!(fs::read(&fixture.scene).unwrap(), external);
    assert!(fixture.history().join("pending.json").exists());
}

#[test]
fn native_simulation_is_repeatable_and_bounded() {
    let fixture = Fixture::new();
    let run = || {
        execute(Cli {
            command: Command::Simulate {
                scene: fixture.scene.clone(),
                ticks: 120,
                seed: 41,
                inputs: None,
                output: None,
                paths: vec![],
                no_checkpoint: false,
            },
        })
        .unwrap()
    };
    assert_eq!(run(), run());
    let error = execute(Cli {
        command: Command::Simulate {
            scene: fixture.scene.clone(),
            ticks: 100_001,
            seed: 41,
            inputs: None,
            output: None,
            paths: vec![],
            no_checkpoint: false,
        },
    })
    .unwrap_err();
    assert_eq!(error.code, "tick_limit");
}

#[test]
fn simulation_wire_numbers_match_direct_typed_runtime_serialization() {
    let fixture = Fixture::new();
    let scene =
        engine_runtime::parse_scene(std::str::from_utf8(&fixture.original).unwrap()).unwrap();
    let simulation = engine_runtime::Simulation::new(scene, 41).unwrap();
    let expected_snapshot: Value =
        serde_json::from_slice(&serde_json::to_vec(&simulation.snapshot()).unwrap()).unwrap();
    let expected_checkpoint: Value =
        serde_json::from_slice(&serde_json::to_vec(&simulation.checkpoint()).unwrap()).unwrap();
    let actual = execute(Cli {
        command: Command::Simulate {
            scene: fixture.scene,
            ticks: 0,
            seed: 41,
            inputs: None,
            output: None,
            paths: vec![],
            no_checkpoint: false,
        },
    })
    .unwrap();
    assert_eq!(actual["snapshot"], expected_snapshot);
    assert_eq!(actual["checkpoint"], expected_checkpoint);
}

#[test]
fn binary_emits_json_for_validation_success_and_failure() {
    let fixture = Fixture::new();
    let success = Process::new(env!("CARGO_BIN_EXE_engine"))
        .arg("check")
        .arg(&fixture.scene)
        .output()
        .unwrap();
    assert!(success.status.success());
    let result: Value = serde_json::from_slice(&success.stdout).unwrap();
    assert_eq!(
        success.stdout,
        (serde_json::to_string_pretty(&result).unwrap() + "\n").as_bytes()
    );
    assert_eq!(result["ok"], true);
    assert_eq!(
        result["result"]["document_revision"],
        digest(&fixture.original)
    );
    assert!(result["result"]["scene_revision"].is_string());
    fs::write(&fixture.scene, "{broken").unwrap();
    let failure = Process::new(env!("CARGO_BIN_EXE_engine"))
        .arg("check")
        .arg(&fixture.scene)
        .output()
        .unwrap();
    assert!(!failure.status.success());
    let result: Value = serde_json::from_slice(&failure.stdout).unwrap();
    assert_eq!(result["ok"], false);
    assert_eq!(result["error"]["code"], "validation_failed");
}

#[test]
fn project_worker_writes_a_single_json_line_on_success_and_error() {
    let project = tempfile::tempdir().unwrap();
    for (operation, success) in [("build_identity", true), ("inspect", false)] {
        let output = Process::new(env!("CARGO_BIN_EXE_engine"))
            .args(["project-operation", "--project"])
            .arg(project.path())
            .args(["--operation", operation])
            .output()
            .unwrap();
        assert_eq!(output.status.success(), success);
        let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(envelope["ok"], success);
        assert_eq!(output.stdout, (envelope.to_string() + "\n").as_bytes());
    }
}

#[test]
fn new_refuses_to_overwrite_an_existing_project() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("game");
    execute(Cli {
        command: Command::New {
            path: path.clone(),
            template: "scene".into(),
            scripted_args: Default::default(),
            sdk_path: None,
            sdk_git: None,
            native_only: false,
            compact: false,
        },
    })
    .unwrap();
    let original = fs::read(path.join("scene.json")).unwrap();
    assert_eq!(
        execute(Cli {
            command: Command::New {
                path: path.clone(),
                template: "scene".into(),
                scripted_args: Default::default(),
                sdk_path: None,
                sdk_git: None,
                native_only: false,
                compact: false,
            }
        })
        .unwrap_err()
        .code,
        "path_exists"
    );
    assert_eq!(fs::read(path.join("scene.json")).unwrap(), original);
}

#[test]
fn simulation_output_cannot_overwrite_existing_artifacts_or_its_source() {
    let fixture = Fixture::new();
    let output = fixture.scene.parent().unwrap().join("valuable.json");
    fs::write(&output, b"existing user data").unwrap();
    let run = |path| {
        execute(Cli {
            command: Command::Simulate {
                scene: fixture.scene.clone(),
                ticks: 1,
                seed: 1,
                inputs: None,
                output: Some(path),
                paths: vec![],
                no_checkpoint: false,
            },
        })
    };
    assert_eq!(run(output.clone()).unwrap_err().code, "output_exists");
    assert_eq!(fs::read(&output).unwrap(), b"existing user data");
    assert_eq!(
        run(fixture.scene.clone()).unwrap_err().code,
        "output_conflict"
    );
    assert_eq!(fs::read(&fixture.scene).unwrap(), fixture.original);
}

#[test]
fn concurrent_output_publication_is_atomic_and_never_clobbers() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("result.json");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let workers: Vec<_> = [
        b"first complete output".as_slice(),
        b"second complete output".as_slice(),
    ]
    .into_iter()
    .map(|bytes| {
        let path = path.clone();
        let barrier = barrier.clone();
        std::thread::spawn(move || {
            barrier.wait();
            atomic_write_new(&path, bytes)
        })
    })
    .collect();
    let results: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter_map(|result| result.as_ref().err())
            .next()
            .unwrap()
            .code,
        "output_exists"
    );
    let result = fs::read(&path).unwrap();
    assert!(result == b"first complete output" || result == b"second complete output");
}

#[cfg(unix)]
#[test]
fn edits_and_undo_preserve_permission_bits_and_journal_files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    fs::set_permissions(&fixture.scene, fs::Permissions::from_mode(0o640)).unwrap();
    let receipt = fixture.apply(fixture.request("permissions")).unwrap();
    assert_eq!(
        fs::metadata(&fixture.scene).unwrap().permissions().mode() & 0o777,
        0o640
    );
    let folder = fixture
        .history()
        .join("transactions")
        .join(receipt["transaction_id"].as_str().unwrap());
    assert_eq!(
        fs::metadata(&folder).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(folder.join("before.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    SceneStore::open(&fixture.scene)
        .unwrap()
        .undo(
            receipt["transaction_id"].as_str().unwrap(),
            "undo-permissions".into(),
        )
        .unwrap();
    assert_eq!(
        fs::metadata(&fixture.scene).unwrap().permissions().mode() & 0o777,
        0o640
    );
}

#[cfg(unix)]
#[test]
fn recovery_never_follows_a_transaction_directory_symlink() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let receipt = fixture.apply(fixture.request("directory-link")).unwrap();
    fixture.interrupt_receipt(&receipt);
    fs::write(&fixture.scene, &fixture.original).unwrap();
    let folder = fixture
        .history()
        .join("transactions")
        .join(receipt["transaction_id"].as_str().unwrap());
    let outside = tempfile::tempdir().unwrap();
    let outside_folder = outside.path().join("relocated");
    fs::rename(&folder, &outside_folder).unwrap();
    symlink(&outside_folder, &folder).unwrap();
    let error = match SceneStore::open(&fixture.scene) {
        Ok(_) => panic!("must reject symlink"),
        Err(error) => error,
    };
    assert_eq!(error.code, "invalid_history_path");
    assert_eq!(fs::read(&fixture.scene).unwrap(), fixture.original);
    assert!(!outside_folder.join("receipt.json").exists());
}

#[cfg(unix)]
#[test]
fn recovery_never_follows_a_snapshot_symlink_even_when_content_hash_matches() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let receipt = fixture.apply(fixture.request("snapshot-link")).unwrap();
    fixture.interrupt_receipt(&receipt);
    fs::write(&fixture.scene, &fixture.original).unwrap();
    let before = fixture
        .history()
        .join("transactions")
        .join(receipt["transaction_id"].as_str().unwrap())
        .join("before.json");
    let outside = tempfile::NamedTempFile::new().unwrap();
    fs::write(outside.path(), &fixture.original).unwrap();
    fs::remove_file(&before).unwrap();
    symlink(outside.path(), &before).unwrap();
    let error = match SceneStore::open(&fixture.scene) {
        Ok(_) => panic!("must reject symlink"),
        Err(error) => error,
    };
    assert_eq!(error.code, "invalid_history_path");
    assert_eq!(fs::read(&fixture.scene).unwrap(), fixture.original);
}

#[test]
fn corrupt_snapshot_hash_or_receipt_identity_cannot_mutate_the_scene() {
    let fixture = Fixture::new();
    let receipt = fixture.apply(fixture.request("corrupt-snapshot")).unwrap();
    let committed = fs::read(&fixture.scene).unwrap();
    fixture.interrupt_receipt(&receipt);
    let after = fixture
        .history()
        .join("transactions")
        .join(receipt["transaction_id"].as_str().unwrap())
        .join("after.json");
    fs::write(&after, b"corrupted bytes").unwrap();
    let error = match SceneStore::open(&fixture.scene) {
        Ok(_) => panic!("must reject bad hash"),
        Err(error) => error,
    };
    assert_eq!(error.code, "journal_corrupt");
    assert_eq!(fs::read(&fixture.scene).unwrap(), committed);
    fs::write(&after, &committed).unwrap();
    let mut malformed = receipt;
    malformed["transaction_id"] = json!("../../outside");
    fs::write(
        fixture.history().join("pending.json"),
        serde_json::to_vec(&malformed).unwrap(),
    )
    .unwrap();
    let error = match SceneStore::open(&fixture.scene) {
        Ok(_) => panic!("must reject bad ID"),
        Err(error) => error,
    };
    assert_eq!(error.code, "journal_corrupt");
    assert_eq!(fs::read(&fixture.scene).unwrap(), committed);
}
