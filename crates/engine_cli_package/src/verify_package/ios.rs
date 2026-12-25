//! Static integrity and hygiene checks for exported iOS packages
//! (`export-manifest.json` with `target: "ios"` and `package_kind: "ios_player"`).
//!
//! Verifies the bundle layout (`Game.app/engine-ios`, `Game.app/Info.plist`,
//! `Game.app/EngineContent/desktop.json` and `player/` via `engine_desktop::verify_package`),
//! checks every payload SHA-256 and byte length listed in `export-manifest.json`,
//! and rejects symlinks, leaked `.engine/`/`.git/` directories, private tickets/credentials,
//! or dev-only markers.
use super::Check;
use crate::{
    export::ReleaseChannel,
    project::confined_path,
    store::{bounded_file_digest, read_bounded},
};
use serde_json::Value;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_WALK_ENTRIES: usize = 65_536;
const MAX_PAYLOAD_BYTES: u64 = 384 * 1024 * 1024;
const PLAY_CACHE_OWNER_MARKER: &[u8] = b"engine-native-play-cache-v1";
const MACHO_64_LE: [u8; 4] = [0xcf, 0xfa, 0xed, 0xfe];
const MACHO_64_BE: [u8; 4] = [0xfe, 0xed, 0xfa, 0xcf];
const MACHO_FAT_BE: [u8; 4] = [0xca, 0xfe, 0xba, 0xbe];
const MACHO_FAT_LE: [u8; 4] = [0xbe, 0xba, 0xfe, 0xca];

#[derive(Default)]
struct HygieneScan {
    entries_inspected: usize,
    symlinks: Vec<String>,
    engine_dirs: Vec<String>,
    private_tickets: Vec<String>,
    dev_markers: Vec<String>,
    truncated: bool,
}

pub fn verify(
    package: &Path,
    manifest: &Value,
    expect_channel: Option<ReleaseChannel>,
) -> Vec<Check> {
    let canonical_package = match fs::canonicalize(package) {
        Ok(path) => path,
        Err(error) => {
            let msg = format!("failed to canonicalize iOS package root: {error}");
            return vec![
                Check::fail("ios.manifest", msg.clone()),
                Check::fail("ios.bundle", msg.clone()),
                Check::fail("ios.content", msg.clone()),
                Check::fail("ios.payloads", msg.clone()),
                Check::fail("ios.no_symlinks", msg.clone()),
                Check::fail("ios.hygiene", msg),
            ];
        }
    };
    let package = canonical_package.as_path();

    let mut checks = vec![Check::from("ios.manifest", check_manifest(manifest))];
    if let Some(expected) = expect_channel {
        let actual = manifest["channel"].as_str().unwrap_or("<absent>");
        checks.push(Check::from(
            "ios.channel",
            if actual == expected.name() {
                Ok(format!("channel {actual}"))
            } else {
                Err(format!(
                    "channel is '{actual}', expected '{}'",
                    expected.name()
                ))
            },
        ));
    }

    checks.push(Check::from("ios.bundle", check_bundle(package, manifest)));
    checks.push(Check::from("ios.content", check_content(package, manifest)));
    checks.push(Check::from(
        "ios.payloads",
        check_payloads(package, manifest),
    ));

    let mut scan = HygieneScan::default();
    if let Err(error) = scan_tree(package, package, &mut scan) {
        checks.push(Check::fail("ios.no_symlinks", error.clone()));
        checks.push(Check::fail("ios.hygiene", error));
        return checks;
    }
    if scan.truncated {
        let msg = format!("package exceeds maximum inspected entry bound ({MAX_WALK_ENTRIES})");
        checks.push(Check::fail("ios.no_symlinks", msg.clone()));
        checks.push(Check::fail("ios.hygiene", msg));
        return checks;
    }

    let symlinks_check = if scan.symlinks.is_empty() {
        Check::pass(
            "ios.no_symlinks",
            format!(
                "0 symlinks across {} inspected entries",
                scan.entries_inspected
            ),
        )
    } else {
        Check::fail(
            "ios.no_symlinks",
            format!(
                "symlinks are forbidden in iOS packages: {}",
                scan.symlinks.join(", ")
            ),
        )
    };
    checks.push(symlinks_check);

    let mut hygiene_issues = Vec::new();
    if !scan.engine_dirs.is_empty() {
        hygiene_issues.push(format!(
            "leaked metadata directories: {}",
            scan.engine_dirs.join(", ")
        ));
    }
    if !scan.private_tickets.is_empty() {
        hygiene_issues.push(format!(
            "leaked private ticket/credential files: {}",
            scan.private_tickets.join(", ")
        ));
    }
    if !scan.dev_markers.is_empty() {
        hygiene_issues.push(format!(
            "dev-only markers present: {}",
            scan.dev_markers.join(", ")
        ));
    }
    if manifest
        .get("build")
        .and_then(|v| v.get("profile"))
        .and_then(Value::as_str)
        == Some("dev")
    {
        hygiene_issues.push("export-manifest.json:build.profile=dev".into());
    }
    checks.push(if hygiene_issues.is_empty() {
        Check::pass(
            "ios.hygiene",
            format!(
                "clean iOS package ({} entries inspected, 0 leaked workspace/ticket/dev artifacts)",
                scan.entries_inspected
            ),
        )
    } else {
        Check::fail("ios.hygiene", hygiene_issues.join("; "))
    });
    checks
}

fn check_manifest(manifest: &Value) -> Result<String, String> {
    if manifest["package_kind"].as_str() != Some("ios_player") {
        return Err(format!(
            "package_kind must be ios_player, got {:?}",
            manifest["package_kind"]
        ));
    }
    if manifest["target"].as_str() != Some("ios") {
        return Err(format!("target must be ios, got {:?}", manifest["target"]));
    }
    if manifest["runtime"].as_str() != Some("native") {
        return Err(format!(
            "runtime must be native, got {:?}",
            manifest["runtime"]
        ));
    }
    let platform = manifest["platform"]
        .as_str()
        .filter(|value| matches!(*value, "simulator" | "device"))
        .ok_or_else(|| {
            format!(
                "platform must be 'simulator' or 'device', got {:?}",
                manifest["platform"]
            )
        })?;
    let app_id = manifest["app_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "export-manifest.json is missing a non-empty app_id".to_owned())?;
    let app_name = manifest["app_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "export-manifest.json is missing a non-empty app_name".to_owned())?;
    let app = manifest["app"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "export-manifest.json is missing a non-empty app bundle path".to_owned())?;
    Ok(format!(
        "ios_player ({platform}, app={app}, app_id={app_id}, app_name={app_name})"
    ))
}

fn app_bundle_dir(package: &Path, manifest: &Value) -> Result<(String, PathBuf), String> {
    let rel = manifest["app"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("Game.app");
    let path = confined_path(package, rel, false).map_err(|e| e.message)?;
    let meta =
        fs::symlink_metadata(&path).map_err(|e| format!("iOS bundle {rel} is missing: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!("iOS bundle {rel} must be an ordinary directory"));
    }
    Ok((rel.to_owned(), path))
}

fn check_bundle(package: &Path, manifest: &Value) -> Result<String, String> {
    let (app_rel, app_dir) = app_bundle_dir(package, manifest)?;
    if app_dir.join("Resources").exists() {
        return Err(format!(
            "{app_rel}/Resources is reserved by Apple bundle detection and must not exist"
        ));
    }

    let binary = app_dir.join("engine-ios");
    let binary_meta = fs::symlink_metadata(&binary)
        .map_err(|e| format!("{app_rel}/engine-ios is missing or unreadable: {e}"))?;
    if binary_meta.file_type().is_symlink() || !binary_meta.is_file() {
        return Err(format!("{app_rel}/engine-ios must be a regular file"));
    }
    if binary_meta.len() < 4 {
        return Err(format!(
            "{app_rel}/engine-ios is too small ({} bytes) to be a Mach-O executable",
            binary_meta.len()
        ));
    }
    let mut magic = [0u8; 4];
    fs::File::open(&binary)
        .map_err(|e| format!("failed to open {app_rel}/engine-ios: {e}"))?
        .read_exact(&mut magic)
        .map_err(|e| format!("failed to read {app_rel}/engine-ios header: {e}"))?;
    if !matches!(
        magic,
        MACHO_64_LE | MACHO_64_BE | MACHO_FAT_BE | MACHO_FAT_LE
    ) {
        return Err(format!(
            "{app_rel}/engine-ios does not begin with a Mach-O executable magic header"
        ));
    }

    let plist_path = app_dir.join("Info.plist");
    let plist_meta = fs::symlink_metadata(&plist_path)
        .map_err(|e| format!("{app_rel}/Info.plist is missing or unreadable: {e}"))?;
    if plist_meta.file_type().is_symlink() || !plist_meta.is_file() || plist_meta.len() == 0 {
        return Err(format!(
            "{app_rel}/Info.plist must be a non-empty regular file"
        ));
    }
    let plist_bytes = read_bounded(&plist_path, 4 * 1024 * 1024).map_err(|e| e.message)?;
    if let Ok(plist_text) = std::str::from_utf8(&plist_bytes) {
        if let Some(app_id) = manifest["app_id"].as_str()
            && !plist_text.contains(app_id)
        {
            return Err(format!(
                "{app_rel}/Info.plist does not contain expected CFBundleIdentifier {app_id}"
            ));
        }
        if !plist_text.contains("engine-ios") {
            return Err(format!(
                "{app_rel}/Info.plist does not reference CFBundleExecutable engine-ios"
            ));
        }
    }

    Ok(format!(
        "{app_rel}/engine-ios (Mach-O, {} bytes) and Info.plist verified",
        binary_meta.len()
    ))
}

fn check_content(package: &Path, manifest: &Value) -> Result<String, String> {
    let (app_rel, app_dir) = app_bundle_dir(package, manifest)?;
    let content_dir = app_dir.join("EngineContent");
    let config_path = content_dir.join("desktop.json");
    let player_dir = content_dir.join("player");

    let config_meta = fs::symlink_metadata(&config_path)
        .map_err(|e| format!("{app_rel}/EngineContent/desktop.json is missing: {e}"))?;
    if config_meta.file_type().is_symlink() || !config_meta.is_file() {
        return Err(format!(
            "{app_rel}/EngineContent/desktop.json must be a regular file"
        ));
    }
    let player_meta = fs::symlink_metadata(&player_dir)
        .map_err(|e| format!("{app_rel}/EngineContent/player is missing: {e}"))?;
    if player_meta.file_type().is_symlink() || !player_meta.is_dir() {
        return Err(format!(
            "{app_rel}/EngineContent/player must be an ordinary directory"
        ));
    }
    let canon_config = fs::canonicalize(&config_path)
        .map_err(|e| format!("failed to canonicalize desktop.json: {e}"))?;
    let canon_player = fs::canonicalize(&player_dir)
        .map_err(|e| format!("failed to canonicalize player/: {e}"))?;
    let verified = engine_desktop::verify_package(&canon_config, &canon_player)?;
    if let Some(expected_id) = manifest["app_id"].as_str()
        && verified.config.app_id != expected_id
    {
        return Err(format!(
            "EngineContent/desktop.json app_id '{}' differs from manifest app_id '{expected_id}'",
            verified.config.app_id
        ));
    }
    let nested_manifest = player_dir.join("export-manifest.json");
    if nested_manifest.is_file() {
        let bytes = read_bounded(&nested_manifest, 16 * 1024 * 1024).map_err(|e| e.message)?;
        let nested: Value = serde_json::from_slice(&bytes)
            .map_err(|e| format!("invalid player/export-manifest.json: {e}"))?;
        if nested["studio_included"].as_bool() == Some(true) {
            return Err("player/export-manifest.json must not include studio".into());
        }
        if nested["development_service_required"].as_bool() == Some(true) {
            return Err(
                "player/export-manifest.json must not require a development service".into(),
            );
        }
    }
    Ok(format!(
        "{app_rel}/EngineContent verified ({} payloads, app_id={})",
        verified.config.payloads.len(),
        verified.config.app_id
    ))
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn check_payloads(package: &Path, manifest: &Value) -> Result<String, String> {
    let (app_rel, app_dir) = app_bundle_dir(package, manifest)?;
    let payloads = manifest["payloads"]
        .as_array()
        .ok_or_else(|| "export-manifest.json is missing payloads array".to_owned())?;
    if payloads.is_empty() {
        return Err("export-manifest.json payloads array must not be empty".into());
    }
    for (idx, row) in payloads.iter().enumerate() {
        let rel = row["path"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("manifest payload[{idx}] is missing a non-empty path"))?;
        let expected_sha = row["sha256"]
            .as_str()
            .filter(|s| is_sha256_hex(s))
            .ok_or_else(|| format!("manifest payload {rel} has invalid sha256 digest"))?;
        let expected_bytes = row["bytes"]
            .as_u64()
            .ok_or_else(|| format!("manifest payload {rel} is missing integer bytes"))?;
        let path = confined_path(&app_dir, rel, false).map_err(|e| e.message)?;
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("{app_rel}/{rel} is missing or unreadable: {e}"))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(format!("{app_rel}/{rel} must be a regular file"));
        }
        if meta.len() != expected_bytes {
            return Err(format!(
                "{app_rel}/{rel} byte size mismatch: expected {expected_bytes}, actual {}",
                meta.len()
            ));
        }
        let (actual_sha, _) =
            bounded_file_digest(&path, MAX_PAYLOAD_BYTES).map_err(|e| e.message)?;
        if actual_sha != expected_sha {
            return Err(format!(
                "{app_rel}/{rel} SHA-256 mismatch: expected {expected_sha}, actual {actual_sha}"
            ));
        }
    }
    Ok(format!(
        "{} bundle payload(s) verified by SHA-256 and byte length",
        payloads.len()
    ))
}

fn scan_tree(root: &Path, dir: &Path, scan: &mut HygieneScan) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| format!("failed to read {}: {e}", dir.display()))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("failed to list {}: {e}", dir.display()))?;
    entries.sort();

    for path in entries {
        if scan.entries_inspected >= MAX_WALK_ENTRIES {
            scan.truncated = true;
            return Ok(());
        }
        scan.entries_inspected += 1;

        let rel = relative_portable(root, &path);
        let meta =
            fs::symlink_metadata(&path).map_err(|e| format!("failed to inspect {rel}: {e}"))?;
        if meta.file_type().is_symlink() {
            scan.symlinks.push(rel);
            continue;
        }
        let lower_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if meta.is_dir() {
            if lower_name == ".engine" || lower_name == ".git" {
                scan.engine_dirs.push(rel);
            }
            scan_tree(root, &path, scan)?;
            continue;
        }
        if is_private_ticket_filename(&lower_name) {
            scan.private_tickets.push(rel.clone());
        }
        if is_dev_marker_file(&path, &rel, &lower_name) {
            scan.dev_markers.push(rel);
        }
    }
    Ok(())
}

fn relative_portable(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn is_private_ticket_filename(lower_name: &str) -> bool {
    matches!(
        lower_name,
        "tickets.json" | "invitations.json" | "proxy.json" | "credentials.json" | ".env"
    ) || lower_name.starts_with(".env.")
        || lower_name.starts_with("coop_ticket")
        || lower_name.starts_with("network_tickets")
        || lower_name.ends_with(".ticket")
        || lower_name.ends_with(".tickets")
        || lower_name.ends_with(".key")
        || lower_name.ends_with(".pem")
}

fn is_dev_marker_file(path: &Path, rel: &str, lower_name: &str) -> bool {
    if matches!(
        lower_name,
        "steam_appid.txt"
            | "native.lock"
            | ".dev-only"
            | "dev-only.marker"
            | "dev_only"
            | "dev_only.txt"
    ) || lower_name.ends_with(".pdb")
        || lower_name.ends_with(".dwp")
    {
        return true;
    }
    if lower_name == "app.js" && (rel.starts_with("player/") || rel.contains("/player/")) {
        return true;
    }
    if lower_name == "owner"
        && let Ok(bytes) = read_bounded(path, 256)
        && bytes.starts_with(PLAY_CACHE_OWNER_MARKER)
    {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::ExportTarget;
    use crate::store::digest;
    use crate::verify_package;
    use serde_json::json;

    fn write_clean_ios_package(root: &Path) {
        let app = root.join("Game.app");
        let content = app.join("EngineContent");
        let player = content.join("player");
        fs::create_dir_all(&player).unwrap();

        let binary_bytes = b"\xcf\xfa\xed\xfe\x0c\x00\x00\x01arm64-ios-binary-fixture";
        fs::write(app.join("engine-ios"), binary_bytes).unwrap();

        let plist_bytes = br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.kiln.sample</string>
<key>CFBundleExecutable</key><string>engine-ios</string>
</dict></plist>"#;
        fs::write(app.join("Info.plist"), plist_bytes).unwrap();

        let scene_bytes = b"{\"schema_version\":1,\"entities\":{}}";
        fs::write(player.join("scene.json"), scene_bytes).unwrap();
        let assets_index_bytes = b"[]";
        fs::write(player.join("assets.index.json"), assets_index_bytes).unwrap();
        let nested_manifest = serde_json::to_vec_pretty(&json!({
            "format_version": 1,
            "package_kind": "native_content",
            "studio_included": false,
            "development_service_required": false,
        }))
        .unwrap();
        fs::write(player.join("export-manifest.json"), &nested_manifest).unwrap();

        let desktop_config = engine_desktop::DesktopConfig {
            format: "engine-desktop".into(),
            version: 1,
            app_id: "dev.kiln.sample".into(),
            app_name: "Sample".into(),
            app_version: "0.1.0".into(),
            backend: engine_desktop::RendererBackend::Native,
            width: 1280,
            height: 720,
            ui_raster: Default::default(),
            restore: Default::default(),
            limits: None,
            payloads: vec![
                engine_desktop::DesktopPayload {
                    path: "assets.index.json".into(),
                    sha256: digest(assets_index_bytes),
                    bytes: assets_index_bytes.len() as u64,
                },
                engine_desktop::DesktopPayload {
                    path: "export-manifest.json".into(),
                    sha256: digest(&nested_manifest),
                    bytes: nested_manifest.len() as u64,
                },
                engine_desktop::DesktopPayload {
                    path: "scene.json".into(),
                    sha256: digest(scene_bytes),
                    bytes: scene_bytes.len() as u64,
                },
            ],
        };
        desktop_config.validate().unwrap();
        let desktop_bytes = serde_json::to_vec_pretty(&desktop_config).unwrap();
        fs::write(content.join("desktop.json"), &desktop_bytes).unwrap();

        let payloads = vec![
            json!({"path": "EngineContent/desktop.json", "sha256": digest(&desktop_bytes), "bytes": desktop_bytes.len()}),
            json!({"path": "EngineContent/player/assets.index.json", "sha256": digest(assets_index_bytes), "bytes": assets_index_bytes.len()}),
            json!({"path": "EngineContent/player/export-manifest.json", "sha256": digest(&nested_manifest), "bytes": nested_manifest.len()}),
            json!({"path": "EngineContent/player/scene.json", "sha256": digest(scene_bytes), "bytes": scene_bytes.len()}),
            json!({"path": "Info.plist", "sha256": digest(plist_bytes), "bytes": plist_bytes.len()}),
            json!({"path": "engine-ios", "sha256": digest(binary_bytes), "bytes": binary_bytes.len()}),
        ];

        let manifest = json!({
            "format_version": 1,
            "package_kind": "ios_player",
            "runtime": "native",
            "target": "ios",
            "platform": "simulator",
            "architecture": "arm64",
            "minimum_os": "16.0",
            "signing": "ad-hoc",
            "app_id": "dev.kiln.sample",
            "app_name": "Sample",
            "app": "Game.app",
            "payloads": payloads,
            "build": {"profile": "release"},
            "acceptance": "not_run",
        });
        fs::write(
            root.join("export-manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn clean_ios_package_passes_auto_and_explicit_target_verification() {
        let dir = tempfile::tempdir().unwrap();
        write_clean_ios_package(dir.path());

        let auto_report = verify_package::verify(dir.path(), None).unwrap();
        assert_eq!(auto_report["passed"], true, "{auto_report}");
        assert_eq!(auto_report["target"], "ios");

        let explicit =
            verify_package::verify_with_target(dir.path(), None, Some(ExportTarget::Ios)).unwrap();
        assert_eq!(explicit["passed"], true, "{explicit}");

        let mismatch =
            verify_package::verify_with_target(dir.path(), None, Some(ExportTarget::Android))
                .unwrap_err();
        assert_eq!(mismatch.code, "verify_target_mismatch");
    }

    #[test]
    fn tampered_ios_binary_or_content_fails_verification() {
        let dir = tempfile::tempdir().unwrap();
        write_clean_ios_package(dir.path());
        fs::write(dir.path().join("Game.app/engine-ios"), b"NOT_MACHO_DATA").unwrap();
        let report =
            verify_package::verify_with_target(dir.path(), None, Some(ExportTarget::Ios)).unwrap();
        assert_eq!(report["passed"], false);
        let failed: Vec<_> = report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["passed"] != true)
            .map(|c| c["id"].as_str().unwrap())
            .collect();
        assert!(failed.contains(&"ios.bundle"), "{failed:?}");
        assert!(failed.contains(&"ios.payloads"), "{failed:?}");
    }
}
