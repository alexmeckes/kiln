use engine_cli::cloud_progress::*;
use engine_core::progress::{ProgressProvenance, ProgressSave, ProgressSummary, SectionEnvelope};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
const TOKEN: &str = "fixture-alice-progress-token-00000001";
const OTHER: &str = "fixture-bob-progress-token-0000000002";
fn config() -> CloudConfig {
    CloudConfig {
        credentials: [(TOKEN, "alice"), (OTHER, "bob")]
            .into_iter()
            .map(|(token, account)| Credential {
                token_sha256: format!("{:x}", Sha256::digest(token)),
                account: account.into(),
                game_id: "fixture.progress".into(),
            })
            .collect(),
    }
}
fn save(value: u32) -> String {
    let mut s = ProgressSave {
        format: "engine-progress-save".into(),
        version: 1,
        game_id: "fixture.progress".into(),
        schema_version: 1,
        label: "Fixture".into(),
        data: json!({"level":value}),
        engine: Default::default(),
        summary: None,
        provenance: ProgressProvenance {
            application_identity: None,
            catalog_hash: "0".repeat(64),
        },
        seed: 1,
        checksum: String::new(),
    };
    s.checksum = s.digest().unwrap();
    serde_json::to_string(&s).unwrap()
}
// The service never loads a game, so it stores an engine section without registering it.
fn save_v2(value: u32) -> String {
    let mut s: ProgressSave = serde_json::from_str(&save(value)).unwrap();
    s.version = 2;
    s.engine.insert(
        "engine.test_section@1".into(),
        SectionEnvelope {
            version: 1,
            data: json!({"gems":value}),
        },
    );
    s.summary = Some(
        serde_json::from_value::<ProgressSummary>(
            json!({"progress_key":value.to_string(),"caption":format!("Level {value}")}),
        )
        .unwrap(),
    );
    s.checksum = s.digest().unwrap();
    serde_json::to_string(&s).unwrap()
}
fn write(id: u128, revision: Option<&str>, value: u32) -> CloudRequest {
    CloudRequest::Write {
        slot: "progress".into(),
        request_id: uuid::Uuid::from_u128(id).to_string(),
        expected_revision: revision.map(str::to_owned),
        save_json: save(value),
    }
}
fn inspect() -> CloudRequest {
    CloudRequest::Inspect {
        slot: "progress".into(),
    }
}
#[test]
fn durable_conflicts_retries_tombstones_and_account_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = CloudStore::open(dir.path(), config()).unwrap();
    assert!(CloudStore::open(dir.path(), config()).is_err());
    assert_eq!(
        store.execute(TOKEN, inspect()).unwrap()["revision"],
        Value::Null
    );
    let first = store.execute(TOKEN, write(1, None, 1)).unwrap();
    assert_eq!(first["revision"], "1");
    assert_eq!(store.execute(TOKEN, write(1, None, 1)).unwrap(), first);
    assert_eq!(
        store.execute(TOKEN, write(1, None, 2)).unwrap_err().code,
        "cloud_request_reuse"
    );
    assert_eq!(
        store.execute(TOKEN, write(2, None, 2)).unwrap_err().code,
        "cloud_conflict"
    );
    assert_eq!(
        store.execute(OTHER, inspect()).unwrap()["json"],
        Value::Null
    );
    store.execute(OTHER, write(1, None, 3)).unwrap();
    store
        .execute(
            TOKEN,
            CloudRequest::Remove {
                slot: "progress".into(),
                request_id: uuid::Uuid::from_u128(3).to_string(),
                expected_revision: Some("1".into()),
            },
        )
        .unwrap();
    assert_eq!(store.execute(TOKEN, inspect()).unwrap()["revision"], "2");
    assert_eq!(
        store.execute(TOKEN, write(4, None, 2)).unwrap_err().code,
        "cloud_conflict"
    );
    drop(store);
    let mut store = CloudStore::open(dir.path(), config()).unwrap();
    // An old acknowledged request remains a receipt, not permission to resurrect deleted data.
    assert_eq!(store.execute(TOKEN, write(1, None, 1)).unwrap(), first);
    assert_eq!(
        store.execute(TOKEN, inspect()).unwrap()["json"],
        Value::Null
    );
    store.execute(TOKEN, write(4, Some("2"), 2)).unwrap();
    assert_eq!(store.execute(TOKEN, inspect()).unwrap()["json"], save(2));
}
#[test]
fn version_two_envelope_with_sections_is_stored_verbatim_and_checksummed() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = CloudStore::open(dir.path(), config()).unwrap();
    let with = |id, save: String| {
        let mut request = write(id, None, 1);
        if let CloudRequest::Write { save_json, .. } = &mut request {
            *save_json = save;
        }
        request
    };
    store.execute(TOKEN, with(1, save_v2(5))).unwrap();
    assert_eq!(store.execute(TOKEN, inspect()).unwrap()["json"], save_v2(5));
    let tampered = save_v2(5).replace("\"gems\":5", "\"gems\":6");
    assert_ne!(tampered, save_v2(5));
    assert!(store.execute(OTHER, with(2, tampered)).is_err());
}
#[test]
fn auth_envelope_scope_duplicate_keys_and_quota_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = CloudStore::open(dir.path(), config()).unwrap();
    assert_eq!(
        store.execute("wrong", inspect()).unwrap_err().code,
        "cloud_auth"
    );
    for text in [
        save(1).replacen("{", "{\"version\":1,", 1),
        save(1).replace("fixture.progress", "other.game"),
        "{}".into(),
    ] {
        let mut request = write(1, None, 1);
        if let CloudRequest::Write { save_json, .. } = &mut request {
            *save_json = text;
        }
        assert!(store.execute(TOKEN, request).is_err());
    }
    for n in 0..16 {
        let mut request = write(n + 1, None, 1);
        if let CloudRequest::Write { slot, .. } = &mut request {
            *slot = format!("slot{n}");
        }
        store.execute(TOKEN, request).unwrap();
    }
    assert_eq!(
        store.execute(TOKEN, write(50, None, 1)).unwrap_err().code,
        "cloud_capacity"
    );
}
#[test]
fn http_auth_origin_and_persistent_receipt() {
    use std::{
        io::{Read, Write},
        net::TcpStream,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };
    let dir = tempfile::tempdir().unwrap();
    let store = CloudStore::open(dir.path(), config()).unwrap();
    let server = CloudServer::bind(store, 0, None).unwrap();
    let port = server.port();
    let stop = Arc::new(AtomicBool::new(false));
    let signal = stop.clone();
    let thread = std::thread::spawn(move || server.run(signal).unwrap());
    let call = |token: &str, origin: &str, request: CloudRequest| {
        let body = serde_json::to_string(&request).unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        write!(stream,"POST /cloud-progress HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {origin}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        reply
    };
    let origin = format!("http://127.0.0.1:{port}");
    let first = call(TOKEN, &origin, write(1, None, 1));
    assert!(first.starts_with("HTTP/1.1 200"), "{first}");
    assert!(call("invalid", &origin, inspect()).starts_with("HTTP/1.1 401"));
    assert!(call(TOKEN, "https://evil.example", inspect()).starts_with("HTTP/1.1 400"));
    assert!(call(TOKEN, &origin, write(2, None, 2)).starts_with("HTTP/1.1 409"));
    stop.store(true, Ordering::Relaxed);
    thread.join().unwrap();
    let mut reopened = CloudStore::open(dir.path(), config()).unwrap();
    assert_eq!(
        reopened.execute(TOKEN, write(1, None, 1)).unwrap()["revision"],
        "1"
    );
}
#[test]
fn evicted_retry_cannot_reapply_and_corrupt_storage_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = CloudStore::open(dir.path(), config()).unwrap();
    for n in 1..=130 {
        let guard = (n > 1).then(|| (n - 1).to_string());
        store.execute(TOKEN, write(n, guard.as_deref(), 1)).unwrap();
    }
    assert_eq!(
        store.execute(TOKEN, write(1, None, 1)).unwrap_err().code,
        "cloud_conflict"
    );
    let path = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "json"))
        .unwrap();
    let mut data: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    data["slots"]["progress"]["json"] = json!(save(4));
    std::fs::write(path, serde_json::to_vec(&data).unwrap()).unwrap();
    assert_eq!(
        store.execute(TOKEN, inspect()).unwrap_err().code,
        "cloud_store"
    );
}
