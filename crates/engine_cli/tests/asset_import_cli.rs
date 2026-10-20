use engine_cli::{mcp::McpAdapter, project::Project};
use serde_json::{Value, json};
use std::{fs, process::Command};

#[test]
fn import_rejects_renderer_unsupported_glb_before_publication() {
    let directory = tempfile::tempdir().unwrap();
    fs::create_dir(directory.path().join("sources")).unwrap();
    let mut chunk = serde_json::to_vec(&json!({
        "asset":{"version":"2.0"},
        "extensionsUsed":["KHR_materials_emissive_strength"]
    }))
    .unwrap();
    while !chunk.len().is_multiple_of(4) {
        chunk.push(b' ');
    }
    let mut bytes = b"glTF".to_vec();
    bytes.extend(2u32.to_le_bytes());
    bytes.extend(((20 + chunk.len()) as u32).to_le_bytes());
    bytes.extend((chunk.len() as u32).to_le_bytes());
    bytes.extend(0x4e4f534au32.to_le_bytes());
    bytes.extend(chunk);
    fs::write(directory.path().join("sources/unsupported.glb"), bytes).unwrap();
    let project = Project::open(directory.path()).unwrap();
    let error = project
        .import_asset_path("sources/unsupported.glb")
        .unwrap_err();
    assert_eq!(error.code, "unsupported_glb");
    assert_eq!(
        error.details["diagnostics"][0]["code"],
        "unsupported_extension"
    );
    fs::write(
        directory.path().join("sources/valid.glb"),
        include_bytes!("../../../test-assets/characters/CesiumMan/CesiumMan.glb"),
    )
    .unwrap();
    assert!(project.import_asset_path("sources/valid.glb").is_ok());
}

#[test]
fn cli_mcp_import_receipts_match_and_identical_retries_are_safe() {
    let directory = tempfile::tempdir().unwrap();
    fs::create_dir(directory.path().join("sources")).unwrap();
    fs::write(
        directory.path().join("sources/sprite.png"),
        include_bytes!("../../../test-assets/particles/atlas.png"),
    )
    .unwrap();
    let project = Project::open(directory.path()).unwrap();
    let expected = project.import_asset_path("sources/sprite.png").unwrap();
    let mut mcp = McpAdapter::new(directory.path(), directory.path()).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let reply = mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_asset_import","arguments":{"path":"sources/sprite.png"}}})).unwrap();
    assert_eq!(reply["result"]["structuredContent"]["result"], expected);
    for _ in 0..2 {
        let output = Command::new(env!("CARGO_BIN_EXE_engine"))
            .args(["asset-import", "--project"])
            .arg(directory.path())
            .args(["--path", "sources/sprite.png"])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap()["result"],
            expected
        );
    }
    let output = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["assets", "--project"])
        .arg(directory.path())
        .output()
        .unwrap();
    assert!(output.status.success());
    let list: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(list["result"]["assets"].as_array().unwrap().len(), 1);
    assert_eq!(
        list["result"]["assets"][0]["asset_id"],
        expected["asset_id"]
    );
    for path in [
        "../outside.png",
        "/tmp/outside.png",
        ".engine/secret.png",
        "missing.png",
    ] {
        assert!(project.import_asset_path(path).is_err());
    }
    fs::write(
        directory.path().join(expected["path"].as_str().unwrap()),
        b"corrupt",
    )
    .unwrap();
    assert_eq!(
        project
            .import_asset_path("sources/sprite.png")
            .unwrap_err()
            .code,
        "asset_corrupt"
    );
}
