//! Stage 1: Automatic `.rig` (v1 JSON) -> `KRIG2` binary v2 compression
//! and canonical scene/prefab `clips_asset` reference rewriting.

use super::{
    DiscoveredAsset,
    references::{ReferenceDocuments, RetainedEntry, asset_bytes_after},
    round_2, write_content_addressed_asset,
};
use crate::{
    CliError,
    store::{digest, read_bounded},
};
use engine_features::rig::{
    MAX_RIG_CLIPS_ASSET_BYTES, RIG_CLIPS_BINARY_MAGIC, RigCompressConfig, RigEncodeError,
    encode_rig_clips_v2_with_stats, parse_rig_clips_asset,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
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

pub(crate) const RIG_SKIP_ALREADY_KRIG2: &str = "already_krig2";
pub(crate) const RIG_SKIP_QUANTIZATION_TOLERANCE: &str = "quantization_tolerance_exceeded";

#[derive(Clone, Debug, Serialize)]
pub(crate) struct RigSkippedEntry {
    pub asset_id: Option<String>,
    pub path: String,
    pub bytes: u64,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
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
    pub retained: Vec<RetainedEntry>,
    pub scenes_updated: Vec<String>,
    pub raw_bytes_total: u64,
    pub cooked_bytes_total: u64,
    /// Asset bytes before minus after this stage, counting each file on disk once.
    pub bytes_saved: u64,
    pub rig_joint_counts: Vec<(String, usize)>,
    pub id_remaps: BTreeMap<String, String>,
}

impl RigStageOutcome {
    pub fn skipped_count(&self, reason: &str) -> usize {
        self.skipped.iter().filter(|s| s.reason == reason).count()
    }

    /// `(old_path, new_path, bytes)` for [`asset_bytes_after`].
    pub fn cooked_files(&self) -> impl Iterator<Item = (&str, &str, u64)> + Clone {
        cooked_files(&self.compressed)
    }
}

fn cooked_files(entries: &[RigCookedEntry]) -> impl Iterator<Item = (&str, &str, u64)> + Clone {
    entries.iter().map(|e| {
        (
            e.old_path.as_str(),
            e.new_path.as_str(),
            e.cooked_bytes as u64,
        )
    })
}

pub(super) fn run_rig_compression_stage(
    root: &Path,
    assets: &[DiscoveredAsset],
    documents: &ReferenceDocuments<'_>,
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
    let mut superseded: Vec<(String, &DiscoveredAsset)> = Vec::new();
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
                reason: RIG_SKIP_ALREADY_KRIG2.to_owned(),
                detail: None,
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
            // Valid motion that KRIG2 cannot represent accurately: keep the v1 asset.
            Err(err @ RigEncodeError::QuantizationTolerance { .. }) => {
                rig_joint_counts.push((asset.rel_path.clone(), count_unique_rig_joints(&parsed)));
                skipped.push(RigSkippedEntry {
                    asset_id: asset.asset_id.clone(),
                    path: asset.rel_path.clone(),
                    bytes: asset.bytes,
                    reason: RIG_SKIP_QUANTIZATION_TOLERANCE.to_owned(),
                    detail: Some(err.to_string()),
                });
                continue;
            }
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
        }
        if asset.rel_path != new_rel_path {
            superseded.push((old_id.clone(), asset));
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

    let update = documents.retire(
        superseded,
        &rig_id_map,
        rewrite_clips_asset_recursive,
        dry_run,
    )?;
    let bytes_before: u64 = assets.iter().map(|asset| asset.bytes).sum();
    let bytes_saved = bytes_before.saturating_sub(asset_bytes_after(
        assets,
        cooked_files(&compressed),
        &[&update.retained],
    ));

    Ok(RigStageOutcome {
        scanned,
        compressed,
        skipped,
        errors,
        retained: update.retained,
        scenes_updated: update.scenes_updated,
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
