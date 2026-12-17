//! Zero-compile, bounded, symlink-safe project asset integrity & size audit
//! backing `kiln asset-audit`, MCP `engine_asset_audit`, and HTTP `GET /api/asset-audit`.

use crate::{CliError, project::confined_path, store::read_bounded};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

pub const DEFAULT_TOP_LARGEST: usize = 10;
pub const MAX_TOP_LARGEST: usize = 50;

const MAX_SCENE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_JSON_DEPTH: usize = 32;
const MAX_REPORTED_ISSUES: usize = 64;
const MAX_ASSET_SCAN_DEPTH: usize = 4;
const MAX_ASSET_SCAN_ENTRIES: usize = 2_048;
const MAX_PREFAB_FILES: usize = 32;
const MAX_PREFAB_SCAN_DEPTH: usize = 4;
const MAX_PREFAB_SCAN_ENTRIES: usize = 512;

struct DiscoveredAsset {
    path: String,
    asset_id: Option<String>,
    extension: String,
    bytes: u64,
}

#[derive(Default)]
struct ExtensionStats {
    count: usize,
    bytes: u64,
}

/// Audit a project's `assets/` inventory against 64-hex SHA-256 asset ID references across
/// discovered scenes and `prefabs/` without compiling or booting gameplay code.
pub fn audit_project_assets(project_root: &Path, top_largest: usize) -> Result<Value, CliError> {
    if top_largest == 0 || top_largest > MAX_TOP_LARGEST {
        return Err(CliError::new(
            "invalid_asset_audit_options",
            format!("top must be between 1 and {MAX_TOP_LARGEST} (got {top_largest})"),
            json!({
                "top": top_largest,
                "min": 1,
                "max": MAX_TOP_LARGEST,
            }),
        ));
    }

    let root = fs::canonicalize(project_root).map_err(|err| CliError::io(project_root, err))?;
    if !root.is_dir() {
        return Err(CliError::new(
            "invalid_project_root",
            format!(
                "Project root is not a directory: {}",
                project_root.display()
            ),
            json!({ "project": project_root }),
        ));
    }

    let entry_scene = crate::context::read_manifest_entry_scene(&root);
    let (discovered_scenes, scenes_truncated) =
        crate::context::discover_project_scenes(&root, entry_scene.as_deref());

    let mut referenced_by: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut scenes_scanned = 0usize;

    for scene_rel in &discovered_scenes {
        let Ok(confined) = confined_path(&root, scene_rel, false) else {
            continue;
        };
        let Ok(bytes) = read_bounded(&confined, MAX_SCENE_BYTES) else {
            continue;
        };
        let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        scenes_scanned += 1;
        collect_asset_references(&doc, scene_rel, 0, &mut referenced_by);
    }

    let prefab_files = discover_prefab_files(&root);
    for prefab_rel in &prefab_files {
        let Ok(confined) = confined_path(&root, prefab_rel, false) else {
            continue;
        };
        let Ok(bytes) = read_bounded(&confined, MAX_SCENE_BYTES) else {
            continue;
        };
        let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        collect_asset_references(&doc, prefab_rel, 0, &mut referenced_by);
    }

    let (mut assets, assets_truncated) = discover_project_assets(&root);
    let assets_scanned = assets.len();

    let mut total_asset_bytes = 0u64;
    let mut by_extension: BTreeMap<String, ExtensionStats> = BTreeMap::new();
    let mut present_ids: BTreeSet<String> = BTreeSet::new();

    for asset in &assets {
        total_asset_bytes = total_asset_bytes.saturating_add(asset.bytes);
        let entry = by_extension.entry(asset.extension.clone()).or_default();
        entry.count += 1;
        entry.bytes = entry.bytes.saturating_add(asset.bytes);
        if let Some(id) = &asset.asset_id {
            present_ids.insert(id.clone());
        }
    }

    let mut missing_count = 0usize;
    let mut missing_references = Vec::new();
    for (asset_id, sources) in &referenced_by {
        if !present_ids.contains(asset_id) {
            missing_count += 1;
            if missing_references.len() < MAX_REPORTED_ISSUES {
                let refs: Vec<&String> = sources.iter().collect();
                missing_references.push(json!({
                    "asset_id": asset_id,
                    "referenced_by": refs,
                }));
            }
        }
    }
    let missing_truncated = missing_count > missing_references.len();

    // Sort once by largest byte size descending, then normalized path ascending.
    assets.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));

    let mut orphan_count = 0usize;
    let mut orphan_bytes = 0u64;
    let mut orphan_assets = Vec::new();
    for asset in &assets {
        if let Some(asset_id) = &asset.asset_id
            && !referenced_by.contains_key(asset_id)
        {
            orphan_count += 1;
            orphan_bytes = orphan_bytes.saturating_add(asset.bytes);
            if orphan_assets.len() < MAX_REPORTED_ISSUES {
                orphan_assets.push(json!({
                    "asset_id": asset_id,
                    "path": asset.path,
                    "bytes": asset.bytes,
                }));
            }
        }
    }
    let orphan_truncated = orphan_count > orphan_assets.len();

    let largest_assets: Vec<Value> = assets
        .iter()
        .take(top_largest)
        .map(|asset| {
            json!({
                "path": asset.path,
                "asset_id": asset.asset_id,
                "bytes": asset.bytes,
            })
        })
        .collect();

    let by_extension_json: serde_json::Map<String, Value> = by_extension
        .into_iter()
        .map(|(ext, stats)| {
            (
                ext,
                json!({
                    "count": stats.count,
                    "bytes": stats.bytes,
                }),
            )
        })
        .collect();

    let status = if missing_count == 0 {
        "ok"
    } else {
        "missing_assets"
    };

    Ok(json!({
        "status": status,
        "scenes_scanned": scenes_scanned,
        "scenes_truncated": scenes_truncated,
        "assets_scanned": assets_scanned,
        "assets_truncated": assets_truncated,
        "total_asset_bytes": total_asset_bytes,
        "by_extension": Value::Object(by_extension_json),
        "missing_count": missing_count,
        "missing_truncated": missing_truncated,
        "missing_references": missing_references,
        "orphan_count": orphan_count,
        "orphan_bytes": orphan_bytes,
        "orphan_truncated": orphan_truncated,
        "orphan_assets": orphan_assets,
        "largest_assets": largest_assets,
    }))
}

fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_non_asset_hash_key(key: &str) -> bool {
    matches!(
        key,
        "revision" | "sha256" | "digest" | "hash" | "checksum" | "validation_catalog"
    ) || key.ends_with("_revision")
        || key.ends_with("_sha256")
        || key.ends_with("_digest")
        || key.ends_with("_hash")
        || key.ends_with("_checksum")
}

fn collect_asset_references(
    value: &Value,
    source_path: &str,
    depth: usize,
    referenced_by: &mut BTreeMap<String, BTreeSet<String>>,
) {
    if depth > MAX_JSON_DEPTH {
        return;
    }
    match value {
        Value::String(text) => {
            if is_sha256_hex(text) {
                referenced_by
                    .entry(text.clone())
                    .or_default()
                    .insert(source_path.to_owned());
            }
        }
        Value::Array(items) => {
            for item in items {
                if matches!(item, Value::String(_) | Value::Array(_) | Value::Object(_)) {
                    collect_asset_references(item, source_path, depth + 1, referenced_by);
                }
            }
        }
        Value::Object(map) => {
            for (key, val) in map {
                if is_non_asset_hash_key(key) {
                    continue;
                }
                if matches!(val, Value::String(_) | Value::Array(_) | Value::Object(_)) {
                    collect_asset_references(val, source_path, depth + 1, referenced_by);
                }
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn discover_prefab_files(root: &Path) -> Vec<String> {
    let prefabs_dir = root.join("prefabs");
    let Ok(meta) = fs::symlink_metadata(&prefabs_dir) else {
        return Vec::new();
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Vec::new();
    }
    let mut found = BTreeSet::new();
    let mut scanned = 0usize;
    scan_prefabs_dir(root, &prefabs_dir, 0, &mut scanned, &mut found);
    found.into_iter().take(MAX_PREFAB_FILES).collect()
}

fn scan_prefabs_dir(
    root: &Path,
    dir: &Path,
    depth: usize,
    scanned: &mut usize,
    found: &mut BTreeSet<String>,
) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = read_dir.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if *scanned >= MAX_PREFAB_SCAN_ENTRIES {
            return;
        }
        *scanned += 1;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if depth < MAX_PREFAB_SCAN_DEPTH {
                scan_prefabs_dir(root, &path, depth + 1, scanned, found);
            }
            continue;
        }
        if meta.is_file()
            && name_str.ends_with(".json")
            && let Ok(rel) = path.strip_prefix(root)
        {
            found.insert(normalize_rel_path(rel));
        }
    }
}

fn discover_project_assets(root: &Path) -> (Vec<DiscoveredAsset>, bool) {
    let assets_dir = root.join("assets");
    let Ok(meta) = fs::symlink_metadata(&assets_dir) else {
        return (Vec::new(), false);
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return (Vec::new(), false);
    }
    let mut assets = Vec::new();
    let mut scanned = 0usize;
    let mut truncated = false;
    scan_assets_dir(
        root,
        &assets_dir,
        0,
        &mut scanned,
        &mut truncated,
        &mut assets,
    );
    (assets, truncated)
}

fn scan_assets_dir(
    root: &Path,
    dir: &Path,
    depth: usize,
    scanned: &mut usize,
    truncated: &mut bool,
    assets: &mut Vec<DiscoveredAsset>,
) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = read_dir.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if *scanned >= MAX_ASSET_SCAN_ENTRIES {
            *truncated = true;
            return;
        }
        *scanned += 1;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if depth < MAX_ASSET_SCAN_DEPTH {
                scan_assets_dir(root, &path, depth + 1, scanned, truncated, assets);
            }
            continue;
        }
        if meta.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            let asset_id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|stem| is_sha256_hex(stem))
                .map(ToOwned::to_owned);
            let extension = path
                .extension()
                .and_then(|e| e.to_str())
                .filter(|e| !e.is_empty())
                .map(str::to_ascii_lowercase)
                .unwrap_or_else(|| "(none)".to_owned());
            assets.push(DiscoveredAsset {
                path: normalize_rel_path(rel),
                asset_id,
                extension,
                bytes: meta.len(),
            });
        }
    }
}

fn normalize_rel_path(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID_USED_GLB: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const ID_USED_WAV: &str = "2222222222222222222222222222222222222222222222222222222222222222";
    const ID_ORPHAN_PNG: &str = "3333333333333333333333333333333333333333333333333333333333333333";
    const ID_MISSING: &str = "4444444444444444444444444444444444444444444444444444444444444444";

    #[test]
    fn asset_audit_detects_clean_missing_orphans_largest_and_missing_assets_dir() {
        // 1. Missing assets/ directory is handled gracefully.
        let empty = tempfile::tempdir().unwrap();
        let empty_res = audit_project_assets(empty.path(), DEFAULT_TOP_LARGEST).unwrap();
        assert_eq!(empty_res["status"], "ok");
        assert_eq!(empty_res["scenes_scanned"], 0);
        assert_eq!(empty_res["assets_scanned"], 0);
        assert_eq!(empty_res["total_asset_bytes"], 0);
        assert_eq!(empty_res["missing_count"], 0);
        assert_eq!(empty_res["orphan_count"], 0);

        // Bounds validation.
        assert_eq!(
            audit_project_assets(empty.path(), 0).unwrap_err().code,
            "invalid_asset_audit_options"
        );
        assert_eq!(
            audit_project_assets(empty.path(), MAX_TOP_LARGEST + 1)
                .unwrap_err()
                .code,
            "invalid_asset_audit_options"
        );

        // 2. Clean project with used assets in scene + prefab.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("scenes")).unwrap();
        fs::create_dir_all(root.join("prefabs")).unwrap();
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(
            root.join("engine.toml"),
            "format_version = 1\nname = \"AssetAuditDemo\"\nentry_scene = \"scenes/main.scene.json\"\n",
        )
        .unwrap();
        fs::write(
            root.join(format!("assets/{ID_USED_GLB}.glb")),
            vec![0u8; 400],
        )
        .unwrap();
        fs::write(
            root.join(format!("assets/{ID_USED_WAV}.wav")),
            vec![1u8; 120],
        )
        .unwrap();
        fs::write(
            root.join("scenes/main.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "e1": {
                        "label": "Hero",
                        "components": {
                            "engine.mesh@1": { "asset": ID_USED_GLB },
                            "meta": { "document_revision": ID_MISSING }
                        }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            root.join("prefabs/audio.prefab.json"),
            serde_json::to_string(&json!({
                "audio": { "asset": ID_USED_WAV }
            }))
            .unwrap(),
        )
        .unwrap();

        let clean = audit_project_assets(root, 10).unwrap();
        assert_eq!(clean["status"], "ok");
        assert_eq!(clean["scenes_scanned"], 1);
        assert_eq!(clean["assets_scanned"], 2);
        assert_eq!(clean["total_asset_bytes"], 520);
        assert_eq!(clean["by_extension"]["glb"]["count"], 1);
        assert_eq!(clean["by_extension"]["glb"]["bytes"], 400);
        assert_eq!(clean["by_extension"]["wav"]["count"], 1);
        assert_eq!(clean["by_extension"]["wav"]["bytes"], 120);
        assert_eq!(clean["missing_count"], 0);
        assert_eq!(clean["orphan_count"], 0);
        assert_eq!(clean["orphan_bytes"], 0);
        assert_eq!(
            clean["largest_assets"][0]["path"],
            format!("assets/{ID_USED_GLB}.glb")
        );

        // 3. Add orphan asset (250 B) and missing asset reference -> status: "missing_assets".
        fs::write(
            root.join(format!("assets/{ID_ORPHAN_PNG}.png")),
            vec![2u8; 250],
        )
        .unwrap();
        fs::write(
            root.join("scenes/broken.scene.json"),
            serde_json::to_string(&json!({
                "schema_version": 1,
                "entities": {
                    "e2": {
                        "label": "Broken",
                        "components": { "engine.mesh@1": { "asset": ID_MISSING } }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let audited = audit_project_assets(root, 2).unwrap();
        assert_eq!(audited["status"], "missing_assets");
        assert_eq!(audited["scenes_scanned"], 2);
        assert_eq!(audited["assets_scanned"], 3);
        assert_eq!(audited["total_asset_bytes"], 770);
        assert_eq!(audited["missing_count"], 1);
        assert_eq!(audited["missing_truncated"], false);
        assert_eq!(audited["missing_references"][0]["asset_id"], ID_MISSING);
        assert_eq!(
            audited["missing_references"][0]["referenced_by"],
            json!(["scenes/broken.scene.json"])
        );
        assert_eq!(audited["orphan_count"], 1);
        assert_eq!(audited["orphan_bytes"], 250);
        assert_eq!(audited["orphan_truncated"], false);
        assert_eq!(audited["orphan_assets"][0]["asset_id"], ID_ORPHAN_PNG);
        assert_eq!(audited["orphan_assets"][0]["bytes"], 250);
        // `top = 2` caps largest_assets and sorts descending by bytes (400, 250).
        let largest = audited["largest_assets"].as_array().unwrap();
        assert_eq!(largest.len(), 2);
        assert_eq!(largest[0]["bytes"], 400);
        assert_eq!(largest[1]["bytes"], 250);
    }

    #[test]
    fn asset_audit_scans_real_workspace_examples() {
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");

        let action = audit_project_assets(&workspace_root.join("examples/action-game"), 5).unwrap();
        assert_eq!(action["status"], "ok");
        assert_eq!(action["scenes_scanned"], 4);
        assert!(action["assets_scanned"].as_u64().unwrap() >= 10);
        assert!(action["total_asset_bytes"].as_u64().unwrap() > 0);
        assert_eq!(action["missing_count"], 0);
        assert!(action["largest_assets"].as_array().unwrap().len() <= 5);

        let workshop =
            audit_project_assets(&workspace_root.join("examples/workshop-game"), 5).unwrap();
        assert_eq!(workshop["status"], "ok");
        assert!(workshop["scenes_scanned"].as_u64().unwrap() >= 1);
        assert_eq!(workshop["missing_count"], 0);
    }
}
