//! Static integrity, Wasm binary, and shipping-hygiene checks for exported web packages
//! (`export-manifest.json` or `manifest.json` for `--target web`).
//!
//! Verifies required entry files (`index.html`, manifest, entry scene, `.wasm` binary with
//! `\0asm` magic), checks actual on-disk SHA-256 digests and byte lengths for every listed
//! payload and content-addressed asset, rejects leaked Studio/dev/credential artifacts
//! (`app.js`, `debug-panel.js`, `.engine/`, `steam_appid.txt`, `.ticket`/`.key` files, and
//! unreferenced/oversize payloads in `--shell ship`), and emits a structured `size_summary`.
use super::Check;
use crate::{
    CliError,
    project::{MAX_EXPORT_BYTES, confined_path},
    store::{bounded_file_digest, read_bounded},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_WALK_ENTRIES: usize = 65_536;
const MAX_PAYLOAD_BYTES: u64 = 128 * 1024 * 1024;
const PLAY_CACHE_OWNER_MARKER: &[u8] = b"engine-native-play-cache-v1";
const WASM_MAGIC: [u8; 4] = *b"\0asm";
const WASM_VERSION_1: [u8; 4] = [0x01, 0x00, 0x00, 0x00];

/// Structured on-disk byte breakdown reported by `verify_web_package`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct WebSizeSummary {
    pub total_bytes: u64,
    pub wasm_bytes: u64,
    pub js_bytes: u64,
    pub asset_bytes: u64,
    pub scene_bytes: u64,
    pub file_count: usize,
}

#[derive(Default)]
struct WebTreeScan {
    entries_inspected: usize,
    regular_files: Vec<(String, PathBuf, u64)>,
    wasm_files: Vec<(String, PathBuf, u64)>,
    symlinks: Vec<String>,
    engine_dirs: Vec<String>,
    private_tickets: Vec<String>,
    dev_markers: Vec<String>,
    ship_dev_chrome: Vec<String>,
    size_summary: WebSizeSummary,
    truncated: bool,
}

/// Reads and verifies a web export directory (`export-manifest.json` or `manifest.json`).
pub fn verify_web_package(package: &Path) -> Result<Value, CliError> {
    let (manifest_name, manifest) = load_web_manifest(package)?;
    let (checks, summary) = verify(package, &manifest, manifest_name);
    let shell = manifest["shell"].as_str().unwrap_or("dev");
    Ok(json!({
        "passed": checks.iter().all(|c| c.passed),
        "target": "web",
        "shell": shell,
        "size_summary": summary,
        "checks": checks,
    }))
}

pub(crate) fn load_web_manifest(package: &Path) -> Result<(&'static str, Value), CliError> {
    let export_manifest = package.join("export-manifest.json");
    if export_manifest.is_file() {
        let manifest: Value =
            serde_json::from_slice(&read_bounded(&export_manifest, 16 * 1024 * 1024)?)
                .map_err(crate::serialization_error)?;
        return Ok(("export-manifest.json", manifest));
    }
    let fallback_manifest = package.join("manifest.json");
    if fallback_manifest.is_file() {
        let manifest: Value =
            serde_json::from_slice(&read_bounded(&fallback_manifest, 16 * 1024 * 1024)?)
                .map_err(crate::serialization_error)?;
        return Ok(("manifest.json", manifest));
    }
    // Preserve the standard I/O error path when neither manifest exists.
    let bytes = read_bounded(&export_manifest, 16 * 1024 * 1024)?;
    let manifest: Value = serde_json::from_slice(&bytes).map_err(crate::serialization_error)?;
    Ok(("export-manifest.json", manifest))
}

pub(crate) fn verify(
    package: &Path,
    manifest: &Value,
    manifest_filename: &str,
) -> (Vec<Check>, WebSizeSummary) {
    let canonical_package = match fs::canonicalize(package) {
        Ok(path) => path,
        Err(error) => {
            let msg = format!("failed to canonicalize web package root: {error}");
            return (
                vec![
                    Check::fail("web.manifest", msg.clone()),
                    Check::fail("web.entrypoints", msg.clone()),
                    Check::fail("web.wasm_binary", msg.clone()),
                    Check::fail("web.payloads", msg.clone()),
                    Check::fail("web.no_symlinks", msg.clone()),
                    Check::fail("web.hygiene", msg),
                ],
                WebSizeSummary::default(),
            );
        }
    };
    let package = canonical_package.as_path();
    let is_ship = manifest["shell"].as_str() == Some("ship");
    let entry_scene = manifest["entry_scene"].as_str().unwrap_or("scene.json");
    let entry_world = manifest["entry_world"].as_str();

    let mut scan = WebTreeScan::default();
    let walk_err = scan_tree(package, package, entry_scene, entry_world, &mut scan).err();

    let manifest_check = Check::from("web.manifest", check_manifest(manifest, is_ship));
    let entrypoints_check = Check::from(
        "web.entrypoints",
        check_entrypoints(package, entry_scene, entry_world),
    );

    if let Some(error) = walk_err {
        return (
            vec![
                manifest_check,
                entrypoints_check,
                Check::fail("web.wasm_binary", error.clone()),
                Check::fail("web.payloads", error.clone()),
                Check::fail("web.no_symlinks", error.clone()),
                Check::fail("web.hygiene", error),
            ],
            scan.size_summary,
        );
    }

    if scan.truncated {
        let msg = format!("package exceeds maximum inspected entry bound ({MAX_WALK_ENTRIES})");
        return (
            vec![
                manifest_check,
                entrypoints_check,
                Check::fail("web.wasm_binary", msg.clone()),
                Check::fail("web.payloads", msg.clone()),
                Check::fail("web.no_symlinks", msg.clone()),
                Check::fail("web.hygiene", msg),
            ],
            scan.size_summary,
        );
    }

    let wasm_check = Check::from("web.wasm_binary", check_wasm_binaries(&scan.wasm_files));
    let (payloads_result, referenced_paths) = check_payloads_and_assets(package, manifest);
    let payloads_check = Check::from("web.payloads", payloads_result);

    let symlinks_check = if scan.symlinks.is_empty() {
        Check::pass(
            "web.no_symlinks",
            format!(
                "0 symlinks across {} inspected entries",
                scan.entries_inspected
            ),
        )
    } else {
        Check::fail(
            "web.no_symlinks",
            format!(
                "symlinks are forbidden in web packages: {}",
                scan.symlinks.join(", ")
            ),
        )
    };

    let hygiene_check = Check::from(
        "web.hygiene",
        check_hygiene(
            manifest_filename,
            entry_scene,
            entry_world,
            is_ship,
            &scan,
            &referenced_paths,
        ),
    );

    (
        vec![
            manifest_check,
            entrypoints_check,
            wasm_check,
            payloads_check,
            symlinks_check,
            hygiene_check,
        ],
        scan.size_summary,
    )
}

fn check_manifest(manifest: &Value, is_ship: bool) -> Result<String, String> {
    if let Some(target) = manifest.get("target").and_then(Value::as_str)
        && target != "web"
    {
        return Err(format!(
            "web package manifest must target web, got {target:?}"
        ));
    }
    if let Some(kind) = manifest.get("package_kind").and_then(Value::as_str)
        && kind != "standalone_player"
    {
        return Err(format!(
            "package_kind must be standalone_player for web exports, got {kind:?}"
        ));
    }
    if manifest["studio_included"].as_bool() != Some(false) {
        return Err("studio_included must be false in exported web packages".into());
    }
    if manifest["development_service_required"].as_bool() != Some(false) {
        return Err("development_service_required must be false in exported web packages".into());
    }
    match manifest["service_routes"].as_array() {
        Some(routes) if routes.is_empty() => {}
        _ => {
            return Err("service_routes must be an empty array in exported web packages".into());
        }
    }
    if let Some(entrypoint) = manifest.get("entrypoint").and_then(Value::as_str)
        && entrypoint != "index.html"
    {
        return Err(format!(
            "web package entrypoint must be index.html, got {entrypoint:?}"
        ));
    }
    if let Some(shell) = manifest.get("shell").and_then(Value::as_str)
        && !matches!(shell, "dev" | "ship")
    {
        return Err(format!("unsupported web shell {shell:?}"));
    }
    let payloads = manifest["payloads"]
        .as_array()
        .ok_or_else(|| "web manifest is missing payloads array".to_owned())?;
    if payloads.is_empty() {
        return Err("web manifest payloads array must not be empty".into());
    }
    if is_ship
        && manifest
            .get("application_build")
            .and_then(|v| v.get("profile"))
            .and_then(Value::as_str)
            == Some("dev")
    {
        return Err("ship web export must not reference application_build.profile=dev".into());
    }
    let shell_label = if is_ship { "ship" } else { "dev" };
    Ok(format!(
        "standalone_player (shell={shell_label}, {} listed payloads)",
        payloads.len()
    ))
}

fn check_entrypoints(
    package: &Path,
    entry_scene: &str,
    entry_world: Option<&str>,
) -> Result<String, String> {
    let index_path = confined_path(package, "index.html", false).map_err(|e| e.message)?;
    let index_meta = fs::symlink_metadata(&index_path)
        .map_err(|e| format!("index.html is missing or unreadable: {e}"))?;
    if index_meta.file_type().is_symlink() || !index_meta.is_file() || index_meta.len() == 0 {
        return Err("index.html must be a non-empty regular file".into());
    }

    let scene_path = confined_path(package, entry_scene, false).map_err(|e| e.message)?;
    let scene_meta = fs::symlink_metadata(&scene_path)
        .map_err(|e| format!("entry scene {entry_scene} is missing or unreadable: {e}"))?;
    if scene_meta.file_type().is_symlink() || !scene_meta.is_file() || scene_meta.len() == 0 {
        return Err(format!(
            "entry scene {entry_scene} must be a non-empty regular file"
        ));
    }
    let scene_bytes = read_bounded(&scene_path, 32 * 1024 * 1024).map_err(|e| e.message)?;
    let parsed_scene: Value = serde_json::from_slice(&scene_bytes)
        .map_err(|e| format!("entry scene {entry_scene} is not valid JSON: {e}"))?;
    if !parsed_scene.is_object() {
        return Err(format!("entry scene {entry_scene} must be a JSON object"));
    }

    if let Some(world_rel) = entry_world {
        let world_path = confined_path(package, world_rel, false).map_err(|e| e.message)?;
        let world_meta = fs::symlink_metadata(&world_path)
            .map_err(|e| format!("entry world {world_rel} is missing or unreadable: {e}"))?;
        if world_meta.file_type().is_symlink() || !world_meta.is_file() || world_meta.len() == 0 {
            return Err(format!(
                "entry world {world_rel} must be a non-empty regular file"
            ));
        }
        let world_bytes = read_bounded(&world_path, 64 * 1024 * 1024).map_err(|e| e.message)?;
        serde_json::from_slice::<Value>(&world_bytes)
            .map_err(|e| format!("entry world {world_rel} is not valid JSON: {e}"))?;
    }

    Ok(format!(
        "index.html ({} bytes) and {entry_scene} ({} bytes) verified",
        index_meta.len(),
        scene_meta.len()
    ))
}

fn check_wasm_binaries(wasm_files: &[(String, PathBuf, u64)]) -> Result<String, String> {
    if wasm_files.is_empty() {
        return Err("web package is missing a compiled .wasm binary".into());
    }
    let mut total_bytes = 0u64;
    for (rel, path, len) in wasm_files {
        if *len < 8 {
            return Err(format!(
                "Wasm binary {rel} is too small ({len} bytes) to contain a valid header"
            ));
        }
        if *len > MAX_PAYLOAD_BYTES {
            return Err(format!(
                "Wasm binary {rel} exceeds maximum payload size ({len} > {MAX_PAYLOAD_BYTES} bytes)"
            ));
        }
        let mut header = [0u8; 8];
        let mut file =
            fs::File::open(path).map_err(|e| format!("failed to read Wasm binary {rel}: {e}"))?;
        file.read_exact(&mut header)
            .map_err(|e| format!("failed to read Wasm header from {rel}: {e}"))?;
        if header[0..4] != WASM_MAGIC {
            return Err(format!(
                "Wasm binary {rel} is missing required \\0asm magic header"
            ));
        }
        if header[4..8] != WASM_VERSION_1 {
            return Err(format!(
                "Wasm binary {rel} has unsupported binary version header {:02x?}",
                &header[4..8]
            ));
        }
        total_bytes = total_bytes.saturating_add(*len);
    }
    Ok(format!(
        "{} Wasm binary file(s) verified (\\0asm v1, {total_bytes} bytes)",
        wasm_files.len()
    ))
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn check_payloads_and_assets(
    package: &Path,
    manifest: &Value,
) -> (Result<String, String>, BTreeSet<String>) {
    let mut referenced = BTreeSet::new();
    let result = (|| -> Result<String, String> {
        let payloads = manifest["payloads"]
            .as_array()
            .ok_or_else(|| "web manifest is missing payloads array".to_owned())?;
        let mut verified_payloads = 0usize;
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
            if expected_bytes > MAX_PAYLOAD_BYTES {
                return Err(format!(
                    "manifest payload {rel} exceeds maximum payload size ({expected_bytes} > {MAX_PAYLOAD_BYTES})"
                ));
            }
            if !referenced.insert(rel.to_owned()) {
                return Err(format!("manifest payload {rel} is listed more than once"));
            }
            let path = confined_path(package, rel, false).map_err(|e| e.message)?;
            let meta = fs::symlink_metadata(&path)
                .map_err(|e| format!("manifest payload {rel} is missing or unreadable: {e}"))?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(format!(
                    "manifest payload {rel} must be a regular non-symlink file"
                ));
            }
            if meta.len() != expected_bytes {
                return Err(format!(
                    "manifest payload {rel} byte size mismatch: expected {expected_bytes}, actual {}",
                    meta.len()
                ));
            }
            let (actual_sha, _) =
                bounded_file_digest(&path, MAX_PAYLOAD_BYTES).map_err(|e| e.message)?;
            if actual_sha != expected_sha {
                return Err(format!(
                    "manifest payload {rel} SHA-256 mismatch: expected {expected_sha}, actual {actual_sha}"
                ));
            }
            verified_payloads += 1;
        }

        // Verify content-addressed assets listed in `assets.index.json` and `manifest["assets"]`.
        let mut verified_assets = 0usize;
        let mut indexed_asset_ids = BTreeSet::new();
        let assets_index_path = package.join("assets.index.json");
        if assets_index_path.is_file() {
            let bytes =
                read_bounded(&assets_index_path, 16 * 1024 * 1024).map_err(|e| e.message)?;
            let rows: Vec<Value> = serde_json::from_slice(&bytes)
                .map_err(|e| format!("assets.index.json must be a JSON array: {e}"))?;
            for (idx, row) in rows.iter().enumerate() {
                let asset_id = row["asset_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("assets.index.json[{idx}] is missing asset_id"))?;
                let rel = row["path"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("assets.index.json[{idx}] is missing path"))?;
                let expected_bytes = row["bytes"]
                    .as_u64()
                    .ok_or_else(|| format!("assets.index.json[{idx}] is missing bytes"))?;
                if expected_bytes > MAX_PAYLOAD_BYTES {
                    return Err(format!(
                        "asset {rel} exceeds maximum payload size ({expected_bytes} > {MAX_PAYLOAD_BYTES})"
                    ));
                }
                let path = confined_path(package, rel, false).map_err(|e| e.message)?;
                let meta = fs::symlink_metadata(&path)
                    .map_err(|e| format!("indexed asset {rel} is missing or unreadable: {e}"))?;
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(format!("indexed asset {rel} must be a regular file"));
                }
                if meta.len() != expected_bytes {
                    return Err(format!(
                        "indexed asset {rel} byte size mismatch: expected {expected_bytes}, actual {}",
                        meta.len()
                    ));
                }
                if is_sha256_hex(asset_id) {
                    let (actual_sha, _) =
                        bounded_file_digest(&path, MAX_PAYLOAD_BYTES).map_err(|e| e.message)?;
                    if actual_sha != asset_id {
                        return Err(format!(
                            "asset {rel} SHA-256 mismatch: expected {asset_id}, actual {actual_sha}"
                        ));
                    }
                }
                referenced.insert(rel.to_owned());
                let raw_rel = format!("assets/{asset_id}");
                let raw_path = package.join(&raw_rel);
                if raw_path.exists() {
                    let raw_meta = fs::symlink_metadata(&raw_path)
                        .map_err(|e| format!("asset {raw_rel} is unreadable: {e}"))?;
                    if raw_meta.file_type().is_symlink() || !raw_meta.is_file() {
                        return Err(format!("asset {raw_rel} must be a regular file"));
                    }
                    if raw_meta.len() != expected_bytes {
                        return Err(format!(
                            "asset {raw_rel} byte size mismatch: expected {expected_bytes}, actual {}",
                            raw_meta.len()
                        ));
                    }
                    if is_sha256_hex(asset_id) {
                        let (raw_sha, _) = bounded_file_digest(&raw_path, MAX_PAYLOAD_BYTES)
                            .map_err(|e| e.message)?;
                        if raw_sha != asset_id {
                            return Err(format!(
                                "asset {raw_rel} SHA-256 mismatch: expected {asset_id}, actual {raw_sha}"
                            ));
                        }
                    }
                    referenced.insert(raw_rel);
                }
                indexed_asset_ids.insert(asset_id.to_owned());
                verified_assets += 1;
            }
        }

        if let Some(asset_ids) = manifest.get("assets").and_then(Value::as_array) {
            for (idx, id_val) in asset_ids.iter().enumerate() {
                let asset_id = id_val
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("manifest assets[{idx}] must be a non-empty string"))?;
                if indexed_asset_ids.contains(asset_id) {
                    continue;
                }
                let raw_rel = format!("assets/{asset_id}");
                let raw_path = confined_path(package, &raw_rel, false).map_err(|e| e.message)?;
                let meta = fs::symlink_metadata(&raw_path)
                    .map_err(|e| format!("manifest asset {raw_rel} is missing: {e}"))?;
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(format!("manifest asset {raw_rel} must be a regular file"));
                }
                if is_sha256_hex(asset_id) {
                    let (actual_sha, _) =
                        bounded_file_digest(&raw_path, MAX_PAYLOAD_BYTES).map_err(|e| e.message)?;
                    if actual_sha != asset_id {
                        return Err(format!(
                            "manifest asset {raw_rel} SHA-256 mismatch: expected {asset_id}, actual {actual_sha}"
                        ));
                    }
                }
                referenced.insert(raw_rel);
                verified_assets += 1;
            }
        }

        Ok(format!(
            "{verified_payloads} payload(s) and {verified_assets} asset(s) verified by SHA-256 and byte length"
        ))
    })();
    (result, referenced)
}

fn check_hygiene(
    manifest_filename: &str,
    entry_scene: &str,
    entry_world: Option<&str>,
    is_ship: bool,
    scan: &WebTreeScan,
    referenced_paths: &BTreeSet<String>,
) -> Result<String, String> {
    let mut issues = Vec::new();
    if !scan.engine_dirs.is_empty() {
        issues.push(format!(
            "leaked metadata directories: {}",
            scan.engine_dirs.join(", ")
        ));
    }
    if !scan.private_tickets.is_empty() {
        issues.push(format!(
            "leaked private ticket/credential files: {}",
            scan.private_tickets.join(", ")
        ));
    }
    if !scan.dev_markers.is_empty() {
        issues.push(format!(
            "leaked Studio/dev artifacts: {}",
            scan.dev_markers.join(", ")
        ));
    }
    if is_ship && !scan.ship_dev_chrome.is_empty() {
        issues.push(format!(
            "dev-player chrome leaked into --shell ship package: {}",
            scan.ship_dev_chrome.join(", ")
        ));
    }
    if scan.size_summary.total_bytes > MAX_EXPORT_BYTES as u64 {
        issues.push(format!(
            "web package total size {} exceeds {MAX_EXPORT_BYTES}-byte export limit",
            scan.size_summary.total_bytes
        ));
    }
    if is_ship {
        let mut unreferenced = Vec::new();
        for (rel, _, _) in &scan.regular_files {
            let allowed_meta = rel == manifest_filename
                || rel == entry_scene
                || entry_world == Some(rel.as_str())
                || rel == "assets.index.json"
                || rel == "CREDITS.md";
            if !allowed_meta && !referenced_paths.contains(rel) {
                unreferenced.push(rel.clone());
            }
        }
        if !unreferenced.is_empty() {
            issues.push(format!(
                "unreferenced files in --shell ship package: {}",
                unreferenced.join(", ")
            ));
        }
    }
    if !issues.is_empty() {
        return Err(issues.join("; "));
    }
    Ok(format!(
        "clean web package ({} files, {} bytes, 0 leaked Studio/dev/credential artifacts)",
        scan.size_summary.file_count, scan.size_summary.total_bytes
    ))
}

fn scan_tree(
    root: &Path,
    dir: &Path,
    entry_scene: &str,
    entry_world: Option<&str>,
    scan: &mut WebTreeScan,
) -> Result<(), String> {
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
            scan_tree(root, &path, entry_scene, entry_world, scan)?;
            continue;
        }

        let len = meta.len();
        scan.size_summary.file_count += 1;
        scan.size_summary.total_bytes = scan.size_summary.total_bytes.saturating_add(len);
        if lower_name.ends_with(".wasm") {
            scan.size_summary.wasm_bytes = scan.size_summary.wasm_bytes.saturating_add(len);
            scan.wasm_files.push((rel.clone(), path.clone(), len));
        } else if lower_name.ends_with(".js") || lower_name.ends_with(".mjs") {
            scan.size_summary.js_bytes = scan.size_summary.js_bytes.saturating_add(len);
        } else if rel.starts_with("assets/") {
            scan.size_summary.asset_bytes = scan.size_summary.asset_bytes.saturating_add(len);
        } else if rel == entry_scene
            || entry_world == Some(rel.as_str())
            || lower_name.ends_with(".scene.json")
        {
            scan.size_summary.scene_bytes = scan.size_summary.scene_bytes.saturating_add(len);
        }

        if is_private_ticket_filename(&lower_name) {
            scan.private_tickets.push(rel.clone());
        }
        if is_studio_or_dev_artifact(&path, &lower_name) {
            scan.dev_markers.push(rel.clone());
        }
        if is_dev_player_chrome(&lower_name) {
            scan.ship_dev_chrome.push(rel.clone());
        }
        scan.regular_files.push((rel, path, len));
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

fn is_studio_or_dev_artifact(path: &Path, lower_name: &str) -> bool {
    if matches!(
        lower_name,
        "app.js"
            | "debug-panel.js"
            | "inspector.js"
            | "steam_appid.txt"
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
    if lower_name == "owner"
        && let Ok(bytes) = read_bounded(path, 256)
        && bytes.starts_with(PLAY_CACHE_OWNER_MARKER)
    {
        return true;
    }
    false
}

fn is_dev_player_chrome(lower_name: &str) -> bool {
    matches!(
        lower_name,
        "player.html"
            | "playtest-panel.js"
            | "playtest.css"
            | "progress-panel.js"
            | "progress-cloud.js"
            | "progress-cloud-panel.js"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::ExportTarget;
    use crate::store::digest;
    use crate::verify_package;
    use serde_json::json;

    fn write_clean_ship_web_package(root: &Path) -> String {
        fs::create_dir_all(root.join("pkg")).unwrap();
        fs::create_dir_all(root.join("ship")).unwrap();
        fs::create_dir_all(root.join("assets")).unwrap();

        let index_bytes = b"<!doctype html><html><body><script type=\"module\" src=\"./ship/ship.js\"></script></body></html>";
        let player_bytes = b"export const player = true;\n";
        let ship_js_bytes = b"export function boot() {}\n";
        let wasm_bytes = b"\0asm\x01\x00\x00\x00\x00\x08custom";
        let scene_bytes = br#"{"schema_version":1,"id":"00000000-0000-4000-8000-000000000001","label":"Ship","entities":{}}"#;
        let asset_bytes = b"\x89PNG\r\n\x1a\nfake-png-payload";
        let asset_id = digest(asset_bytes);

        fs::write(root.join("index.html"), index_bytes).unwrap();
        fs::write(root.join("player.js"), player_bytes).unwrap();
        fs::write(root.join("ship/ship.js"), ship_js_bytes).unwrap();
        fs::write(root.join("pkg/engine_web_bg.wasm"), wasm_bytes).unwrap();
        fs::write(root.join("scene.json"), scene_bytes).unwrap();
        fs::write(root.join(format!("assets/{asset_id}.png")), asset_bytes).unwrap();
        fs::write(root.join(format!("assets/{asset_id}")), asset_bytes).unwrap();

        let assets_index = serde_json::to_vec_pretty(&json!([{
            "asset_id": asset_id,
            "extension": "png",
            "mime": "image/png",
            "kind": "image",
            "path": format!("assets/{asset_id}.png"),
            "url": format!("./assets/{asset_id}.png"),
            "content_url": format!("./assets/{asset_id}"),
            "bytes": asset_bytes.len(),
        }]))
        .unwrap();
        fs::write(root.join("assets.index.json"), &assets_index).unwrap();

        let manifest = json!({
            "format_version": 1,
            "entry_scene": "scene.json",
            "entrypoint": "index.html",
            "package_kind": "standalone_player",
            "shell": "ship",
            "studio_included": false,
            "development_service_required": false,
            "service_routes": [],
            "payloads": [
                {"path": "index.html", "sha256": digest(index_bytes), "bytes": index_bytes.len()},
                {"path": "player.js", "sha256": digest(player_bytes), "bytes": player_bytes.len()},
                {"path": "ship/ship.js", "sha256": digest(ship_js_bytes), "bytes": ship_js_bytes.len()},
                {"path": "pkg/engine_web_bg.wasm", "sha256": digest(wasm_bytes), "bytes": wasm_bytes.len()},
            ],
            "assets": [asset_id],
        });
        fs::write(
            root.join("export-manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        asset_id
    }

    fn failed_ids(report: &Value) -> Vec<String> {
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["passed"] != true)
            .map(|c| c["id"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn clean_ship_web_export_passes_with_structured_size_summary() {
        let dir = tempfile::tempdir().unwrap();
        write_clean_ship_web_package(dir.path());

        let direct = verify_web_package(dir.path()).unwrap();
        assert_eq!(direct["passed"], true, "{direct}");
        assert_eq!(direct["target"], "web");
        assert_eq!(direct["shell"], "ship");
        let summary = &direct["size_summary"];
        assert!(summary["total_bytes"].as_u64().unwrap() > 0);
        assert!(summary["wasm_bytes"].as_u64().unwrap() > 0);
        assert!(summary["js_bytes"].as_u64().unwrap() > 0);
        assert!(summary["asset_bytes"].as_u64().unwrap() > 0);
        assert!(summary["scene_bytes"].as_u64().unwrap() > 0);
        assert_eq!(summary["file_count"].as_u64().unwrap(), 9);

        // Both auto-detect and explicit `--target web` succeed identically.
        let auto = verify_package::verify(dir.path(), None).unwrap();
        assert_eq!(auto["passed"], true, "{auto}");
        let explicit =
            verify_package::verify_with_target(dir.path(), None, Some(ExportTarget::Web)).unwrap();
        assert_eq!(explicit["passed"], true, "{explicit}");
    }

    #[test]
    fn tampered_wasm_and_asset_sha256_fail_payload_check() {
        let dir = tempfile::tempdir().unwrap();
        let asset_id = write_clean_ship_web_package(dir.path());

        // Tamper Wasm byte (preserving length & magic).
        fs::write(
            dir.path().join("pkg/engine_web_bg.wasm"),
            b"\0asm\x01\x00\x00\x00\x00\x08TAMPER",
        )
        .unwrap();
        let report = verify_web_package(dir.path()).unwrap();
        assert_eq!(report["passed"], false);
        assert!(failed_ids(&report).contains(&"web.payloads".to_owned()));

        // Fresh package with tampered content-addressed asset.
        let dir2 = tempfile::tempdir().unwrap();
        let _ = write_clean_ship_web_package(dir2.path());
        fs::write(
            dir2.path().join(format!("assets/{asset_id}.png")),
            b"\x89PNG\r\n\x1a\nTAMPER-payload!!",
        )
        .unwrap();
        let report2 = verify_web_package(dir2.path()).unwrap();
        assert_eq!(report2["passed"], false);
        assert!(failed_ids(&report2).contains(&"web.payloads".to_owned()));
    }

    #[test]
    fn invalid_wasm_magic_fails_wasm_binary_check() {
        let dir = tempfile::tempdir().unwrap();
        write_clean_ship_web_package(dir.path());
        let bad_wasm = b"NOTWASM!\x00\x08custom";
        fs::write(dir.path().join("pkg/engine_web_bg.wasm"), bad_wasm).unwrap();
        // Update manifest hash so only the Wasm magic check catches the invalid binary.
        let manifest_path = dir.path().join("export-manifest.json");
        let mut manifest: Value =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        for row in manifest["payloads"].as_array_mut().unwrap() {
            if row["path"] == "pkg/engine_web_bg.wasm" {
                row["sha256"] = json!(digest(bad_wasm));
                row["bytes"] = json!(bad_wasm.len());
            }
        }
        fs::write(
            &manifest_path,
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let report = verify_web_package(dir.path()).unwrap();
        assert_eq!(report["passed"], false);
        assert_eq!(failed_ids(&report), vec!["web.wasm_binary"]);
    }

    #[test]
    fn leaked_studio_files_engine_dir_and_tickets_fail_hygiene() {
        for (rel, content) in [
            ("app.js", b"console.log('studio');".as_slice()),
            ("debug-panel.js", b"export const debug = 1;".as_slice()),
            (".engine/cache.json", b"{}".as_slice()),
            ("steam_appid.txt", b"480".as_slice()),
            ("coop_ticket.ticket", b"secret-token".as_slice()),
            ("private.key", b"PRIVATE KEY".as_slice()),
            (
                "playtest-panel.js",
                b"export const devChrome = 1;".as_slice(),
            ),
            ("extra-unreferenced.txt", b"stray".as_slice()),
        ] {
            let dir = tempfile::tempdir().unwrap();
            write_clean_ship_web_package(dir.path());
            let target = dir.path().join(rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&target, content).unwrap();
            let report = verify_web_package(dir.path()).unwrap();
            assert_eq!(report["passed"], false, "{rel} must fail web hygiene");
            assert!(
                failed_ids(&report).contains(&"web.hygiene".to_owned()),
                "{rel} failed checks: {:?}",
                failed_ids(&report)
            );
        }
    }

    #[test]
    fn manifest_json_fallback_is_supported_for_explicit_web_target() {
        let dir = tempfile::tempdir().unwrap();
        write_clean_ship_web_package(dir.path());
        fs::rename(
            dir.path().join("export-manifest.json"),
            dir.path().join("manifest.json"),
        )
        .unwrap();
        let report =
            verify_package::verify_with_target(dir.path(), None, Some(ExportTarget::Web)).unwrap();
        assert_eq!(report["passed"], true, "{report}");
        assert_eq!(report["target"], "web");
    }

    #[test]
    fn target_mismatch_and_dev_profile_on_ship_web_export_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        write_clean_ship_web_package(dir.path());

        let err = verify_package::verify_with_target(dir.path(), None, Some(ExportTarget::Windows))
            .unwrap_err();
        assert_eq!(err.code, "verify_target_mismatch");

        let manifest_path = dir.path().join("export-manifest.json");
        let mut manifest: Value =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        manifest["application_build"] = json!({"profile": "dev"});
        fs::write(
            &manifest_path,
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let report = verify_web_package(dir.path()).unwrap();
        assert_eq!(report["passed"], false);
        assert!(failed_ids(&report).contains(&"web.manifest".to_owned()));
    }
}
