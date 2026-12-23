//! Unit tests for `mobile::core` Send guarantees and APK content unpacking.
use super::prepare::unpack_content;
use super::*;

/// T3: prepare runs on a worker and hands its result to the engine thread.
#[test]
fn prepared_state_is_send() {
    fn is_send<T: Send>() {}
    is_send::<Prepared>();
    is_send::<Config>();
}

#[test]
fn unpack_reads_through_a_closure_and_verifies_hashes() {
    // A closure stands in for the APK's asset manager.
    let dir = tempfile::tempdir().unwrap();
    let payload = b"payload".to_vec();
    let payloads: Vec<_> = ["scene.json", "assets.index.json", "export-manifest.json"]
        .into_iter()
        .map(|path| serde_json::json!({"path":path,"bytes":payload.len(),"sha256":crate::digest(&payload)}))
        .collect();
    let config = serde_json::json!({"format":"engine-desktop","version":1,"app_id":"com.engine.t","app_name":"T","app_version":"1.0.0","backend":"native","width":320,"height":240,"payloads":payloads});
    let config_bytes = serde_json::to_vec(&config).unwrap();
    let mut reads = Vec::new();
    let root = dir.path().canonicalize().unwrap();
    let result = unpack_content(&root, &mut |path, _| {
        reads.push(path.to_owned());
        match path {
            "desktop.json" => Ok(config_bytes.clone()),
            "player/scene.json" => Ok(b"tampered".to_vec()),
            _ => Err(format!("Missing APK asset {path}")),
        }
    });
    let error = result.err().unwrap();
    assert!(error.contains("hash mismatch"), "{error}");
    assert_eq!(reads, ["desktop.json", "player/scene.json"]);
}
