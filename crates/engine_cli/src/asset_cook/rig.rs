//! Stage 1: Automatic `.rig` (v1 JSON) -> `KRIG2` binary v2 compression
//! and canonical scene/prefab `clips_asset` reference rewriting.

use super::{DiscoveredAsset, MAX_SCENE_BYTES, round_2, write_content_addressed_asset};
use crate::{
    CliError,
    project::confined_path,
    store::{atomic_write, digest, read_bounded},
};
use engine_features::rig::{
    MAX_RIG_CLIPS_ASSET_BYTES, RIG, RIG_CLIPS_BINARY_MAGIC, RigCompressConfig,
    encode_rig_clips_v2_with_stats, parse_rig_clips_asset,
};
use engine_model::Scene;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize)]
pub(crate) struct RigCookedEntry {
    pub old_id: String,
    pub new_id: String,
    pub old_path: String,
    pub new_path: String,
    pub raw_bytes: usize,
    pub cooked_bytes: usize,
    pub compression_ratio: f64,
    pub keys_before: usize,
    pub keys_after: usize,
    pub constant_tracks_collapsed: usize,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct RigSkippedEntry {
    pub asset_id: Option<String>,
    pub path: String,
    pub bytes: u64,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct RigErrorEntry {
    pub path: String,
    pub message: String,
}

pub(crate) struct RigStageOutcome {
    pub scanned: usize,
    pub compressed: Vec<RigCookedEntry>,
    pub skipped: Vec<RigSkippedEntry>,
    pub errors: Vec<RigErrorEntry>,
    pub scenes_updated: Vec<String>,
    pub raw_bytes_total: u64,
    pub cooked_bytes_total: u64,
    pub bytes_saved: u64,
    pub rig_joint_counts: Vec<(String, usize)>,
    pub id_remaps: BTreeMap<String, String>,
}

pub(crate) fn run_rig_compression_stage(
    root: &Path,
    assets: &[DiscoveredAsset],
    scenes: &[String],
    prefabs: &[String],
    rig_config: RigCompressConfig,
    dry_run: bool,
) -> Result<RigStageOutcome, CliError> {
    let mut scanned = 0usize;
    let mut compressed = Vec::new();
    let mut skipped = Vec::new();
    let mut errors = Vec::new();
    let mut raw_bytes_total = 0u64;
    let mut cooked_bytes_total = 0u64;
    let mut rig_id_map: BTreeMap<String, String> = BTreeMap::new();
    let mut superseded_paths: Vec<PathBuf> = Vec::new();
    let mut rig_joint_counts: Vec<(String, usize)> = Vec::new();

    for asset in assets.iter().filter(|a| a.extension == "rig") {
        scanned += 1;
        let bytes = match read_bounded(&asset.abs_path, MAX_RIG_CLIPS_ASSET_BYTES as u64) {
            Ok(bytes) => bytes,
            Err(err) => {
                errors.push(RigErrorEntry {
                    path: asset.rel_path.clone(),
                    message: err.message,
                });
                continue;
            }
        };

        if bytes.starts_with(RIG_CLIPS_BINARY_MAGIC) {
            match parse_rig_clips_asset(&bytes) {
                Ok(parsed) => {
                    rig_joint_counts
                        .push((asset.rel_path.clone(), count_unique_rig_joints(&parsed)));
                }
                Err(err) => {
                    errors.push(RigErrorEntry {
                        path: asset.rel_path.clone(),
                        message: format!("Invalid KRIG2 rig asset: {err}"),
                    });
                }
            }
            skipped.push(RigSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                bytes: asset.bytes,
                reason: "already_krig2".to_owned(),
            });
            continue;
        }

        let parsed = match parse_rig_clips_asset(&bytes) {
            Ok(parsed) => parsed,
            Err(err) => {
                errors.push(RigErrorEntry {
                    path: asset.rel_path.clone(),
                    message: format!("Failed to parse v1 JSON rig asset: {err}"),
                });
                continue;
            }
        };

        let (v2_bytes, stats) = match encode_rig_clips_v2_with_stats(&parsed, rig_config) {
            Ok(encoded) => encoded,
            Err(err) => {
                errors.push(RigErrorEntry {
                    path: asset.rel_path.clone(),
                    message: format!("Failed to encode KRIG2 rig asset: {err}"),
                });
                continue;
            }
        };

        let old_id = asset.asset_id.clone().unwrap_or_else(|| digest(&bytes));
        let new_id = digest(&v2_bytes);
        let new_rel_path = format!("assets/{new_id}.rig");

        rig_joint_counts.push((new_rel_path.clone(), count_unique_rig_joints(&parsed)));

        let raw_bytes = bytes.len();
        let cooked_bytes = v2_bytes.len();
        let compression_ratio = if cooked_bytes == 0 {
            0.0
        } else {
            (raw_bytes as f64) / (cooked_bytes as f64)
        };

        if !dry_run {
            write_content_addressed_asset(root, &new_rel_path, &new_id, &v2_bytes)?;
            if asset.rel_path != new_rel_path {
                superseded_paths.push(asset.abs_path.clone());
            }
        }

        raw_bytes_total = raw_bytes_total.saturating_add(raw_bytes as u64);
        cooked_bytes_total = cooked_bytes_total.saturating_add(cooked_bytes as u64);
        rig_id_map.insert(old_id.clone(), new_id.clone());

        compressed.push(RigCookedEntry {
            old_id,
            new_id,
            old_path: asset.rel_path.clone(),
            new_path: new_rel_path,
            raw_bytes,
            cooked_bytes,
            compression_ratio: round_2(compression_ratio),
            keys_before: stats.keys_before,
            keys_after: stats.keys_after,
            constant_tracks_collapsed: stats.constant_tracks_collapsed,
        });
    }

    // Rewrite `clips_asset` references across discovered scenes and prefabs before
    // removing superseded v1 `.rig` files so references never dangle on disk.
    let mut scenes_updated = Vec::new();
    if !rig_id_map.is_empty() {
        for scene_rel in scenes {
            if rewrite_rig_references_in_scene(root, scene_rel, &rig_id_map, dry_run)? {
                scenes_updated.push(scene_rel.clone());
            }
        }
        for prefab_rel in prefabs {
            if rewrite_rig_references_in_json_doc(root, prefab_rel, &rig_id_map, dry_run)? {
                scenes_updated.push(prefab_rel.clone());
            }
        }
    }

    if !dry_run {
        for old_path in superseded_paths {
            let _ = fs::remove_file(&old_path);
        }
    }

    let bytes_saved = raw_bytes_total.saturating_sub(cooked_bytes_total);

    Ok(RigStageOutcome {
        scanned,
        compressed,
        skipped,
        errors,
        scenes_updated,
        raw_bytes_total,
        cooked_bytes_total,
        bytes_saved,
        rig_joint_counts,
        id_remaps: rig_id_map,
    })
}

fn count_unique_rig_joints(asset: &engine_features::rig::RigClipsAsset) -> usize {
    let mut joints = BTreeSet::new();
    for clip in asset.clips.values() {
        for track in &clip.tracks {
            joints.insert(track.joint.as_str());
        }
    }
    joints.len()
}

fn rewrite_rig_references_in_scene(
    root: &Path,
    scene_rel: &str,
    rig_id_map: &BTreeMap<String, String>,
    dry_run: bool,
) -> Result<bool, CliError> {
    let path = confined_path(root, scene_rel, false)?;
    let bytes = read_bounded(&path, MAX_SCENE_BYTES)?;
    let text = std::str::from_utf8(&bytes).map_err(|err| {
        CliError::new(
            "invalid_scene_utf8",
            format!("Scene {scene_rel} is not valid UTF-8: {err}"),
            json!({ "scene": scene_rel }),
        )
    })?;

    if let Ok(mut scene) = serde_json::from_str::<Scene>(text) {
        let mut changed = false;
        for entity in scene.entities.values_mut() {
            if let Some(rig_obj) = entity
                .components
                .get_mut(RIG)
                .and_then(Value::as_object_mut)
                && let Some(old_ref) = rig_obj.get("clips_asset").and_then(Value::as_str)
                && let Some(new_ref) = rig_id_map.get(old_ref)
                && new_ref != old_ref
            {
                rig_obj.insert("clips_asset".to_owned(), Value::String(new_ref.clone()));
                changed = true;
            }
        }
        if changed && !dry_run {
            let formatted = scene.to_pretty_json().map_err(crate::serialization_error)?;
            atomic_write(&path, formatted.as_bytes())?;
        }
        return Ok(changed);
    }

    rewrite_rig_references_in_json_doc(root, scene_rel, rig_id_map, dry_run)
}

fn rewrite_rig_references_in_json_doc(
    root: &Path,
    doc_rel: &str,
    rig_id_map: &BTreeMap<String, String>,
    dry_run: bool,
) -> Result<bool, CliError> {
    let path = confined_path(root, doc_rel, false)?;
    let bytes = read_bounded(&path, MAX_SCENE_BYTES)?;
    let Ok(mut doc) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(false);
    };
    let mut changed = false;
    rewrite_clips_asset_recursive(&mut doc, rig_id_map, 0, &mut changed);
    if changed && !dry_run {
        let mut out = serde_json::to_string_pretty(&doc).map_err(crate::serialization_error)?;
        out.push('\n');
        atomic_write(&path, out.as_bytes())?;
    }
    Ok(changed)
}

fn rewrite_clips_asset_recursive(
    value: &mut Value,
    rig_id_map: &BTreeMap<String, String>,
    depth: usize,
    changed: &mut bool,
) {
    if depth > 32 {
        return;
    }
    match value {
        Value::Object(map) => {
            if let Some(Value::String(old_id)) = map.get("clips_asset")
                && let Some(new_id) = rig_id_map.get(old_id)
                && new_id != old_id
            {
                map.insert("clips_asset".to_owned(), Value::String(new_id.clone()));
                *changed = true;
            }
            for child in map.values_mut() {
                rewrite_clips_asset_recursive(child, rig_id_map, depth + 1, changed);
            }
        }
        Value::Array(items) => {
            for item in items {
                rewrite_clips_asset_recursive(item, rig_id_map, depth + 1, changed);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}
