//! Automatic compact binary `.rig` v2 (`KRIG2`) repacking for exported bundles.
//!
//! During durable export (`kiln export`), legacy v1 JSON `.rig` clip banks are
//! re-packed into content-addressed `KRIG2` binary assets while updating
//! `engine.rig@1.clips_asset` references in the exported scene/world JSON and
//! preserving source files on disk untouched. Banks whose translation or scale range is too
//! wide for `KRIG2`'s 16-bit quantization are exported as their original v1 JSON.

use engine_cli_core::{CliError, digest};
use engine_runtime::rig_clips::{
    RIG_CLIPS_BINARY_MAGIC, RigCompressConfig, RigEncodeError, encode_rig_clips_v2,
    parse_rig_clips_asset,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// One exported asset entry `(asset_id, bytes, extension, mime)`.
pub type ExportAssetEntry = (String, Vec<u8>, &'static str, &'static str);

/// Result of inspecting and optionally re-packing a single `.rig` asset for export.
#[derive(Clone, Debug)]
pub struct RepackedRigAsset {
    pub old_id: String,
    pub new_id: String,
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub repacked: bool,
}

/// Re-pack a `.rig` asset into `KRIG2` binary format if it is legacy v1 JSON.
///
/// Assets that already begin with the 5-byte `KRIG2` magic are validated and
/// passed through byte-for-byte unchanged (never double-quantized). A v1 bank that `KRIG2`
/// cannot represent within its quantization tolerance is also passed through unchanged.
pub fn repack_rig_asset_to_krig2(id: &str, bytes: Vec<u8>) -> Result<RepackedRigAsset, CliError> {
    if bytes.starts_with(RIG_CLIPS_BINARY_MAGIC) {
        parse_rig_clips_asset(&bytes)
            .map_err(|message| CliError::new("rig_clips", message, json!({ "asset_id": id })))?;
        return Ok(RepackedRigAsset {
            old_id: id.to_owned(),
            new_id: id.to_owned(),
            bytes,
            mime: "application/octet-stream",
            repacked: false,
        });
    }
    let parsed = parse_rig_clips_asset(&bytes)
        .map_err(|message| CliError::new("rig_clips", message, json!({ "asset_id": id })))?;
    let krig2_bytes = match encode_rig_clips_v2(&parsed, RigCompressConfig::default()) {
        Ok(krig2_bytes) => krig2_bytes,
        Err(RigEncodeError::QuantizationTolerance { .. }) => {
            return Ok(RepackedRigAsset {
                old_id: id.to_owned(),
                new_id: id.to_owned(),
                bytes,
                mime: "application/json",
                repacked: false,
            });
        }
        Err(error) => {
            return Err(CliError::new(
                "rig_clips",
                error.to_string(),
                json!({ "asset_id": id }),
            ));
        }
    };
    // Sanity-verify the emitted binary parses cleanly before publishing.
    parse_rig_clips_asset(&krig2_bytes)
        .map_err(|message| CliError::new("rig_clips", message, json!({ "asset_id": id })))?;
    let new_id = digest(&krig2_bytes);
    Ok(RepackedRigAsset {
        old_id: id.to_owned(),
        new_id,
        bytes: krig2_bytes,
        mime: "application/octet-stream",
        repacked: true,
    })
}

/// Re-pack all v1 JSON `.rig` assets in an export asset list into `KRIG2` binary,
/// returning the updated sorted, deduplicated asset list and the `old_id -> new_id`
/// remap table for rewriting exported `clips_asset` references.
pub fn repack_export_assets_to_krig2(
    assets: Vec<ExportAssetEntry>,
) -> Result<(Vec<ExportAssetEntry>, BTreeMap<String, String>), CliError> {
    let mut remaps = BTreeMap::new();
    let mut seen_ids = BTreeSet::new();
    let mut out = Vec::with_capacity(assets.len());

    for (id, bytes, extension, mime) in assets {
        if extension == "rig" {
            let packed = repack_rig_asset_to_krig2(&id, bytes)?;
            if packed.new_id != packed.old_id {
                remaps.insert(packed.old_id, packed.new_id.clone());
            }
            if seen_ids.insert(packed.new_id.clone()) {
                out.push((packed.new_id, packed.bytes, extension, packed.mime));
            }
        } else if seen_ids.insert(id.clone()) {
            out.push((id, bytes, extension, mime));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok((out, remaps))
}

/// Rewrite `engine.rig@1.clips_asset` references inside a JSON scene document
/// according to `remaps`. Returns the number of rewritten references.
pub fn rewrite_scene_json_rig_clips_assets(
    scene_value: &mut Value,
    remaps: &BTreeMap<String, String>,
) -> usize {
    if remaps.is_empty() {
        return 0;
    }
    let Some(entities) = scene_value
        .get_mut("entities")
        .and_then(Value::as_object_mut)
    else {
        return 0;
    };
    let mut rewritten = 0usize;
    for entity in entities.values_mut() {
        let Some(rig) = entity
            .get_mut("components")
            .and_then(Value::as_object_mut)
            .and_then(|c| c.get_mut("engine.rig@1"))
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        if let Some(old_id) = rig.get("clips_asset").and_then(Value::as_str)
            && let Some(new_id) = remaps.get(old_id)
        {
            rig.insert("clips_asset".into(), Value::String(new_id.clone()));
            rewritten += 1;
        }
    }
    rewritten
}

/// Rewrite `engine.rig@1.clips_asset` references inside a typed `engine_model::Scene`
/// value according to `remaps`. Returns the number of rewritten references.
pub fn rewrite_scene_rig_clips_assets<E>(
    entities: &mut BTreeMap<String, E>,
    mut get_rig: impl FnMut(&mut E) -> Option<&mut Value>,
    remaps: &BTreeMap<String, String>,
) -> usize {
    if remaps.is_empty() {
        return 0;
    }
    let mut rewritten = 0usize;
    for entity in entities.values_mut() {
        let Some(rig) = get_rig(entity).and_then(Value::as_object_mut) else {
            continue;
        };
        if let Some(old_id) = rig.get("clips_asset").and_then(Value::as_str)
            && let Some(new_id) = remaps.get(old_id)
        {
            rig.insert("clips_asset".into(), Value::String(new_id.clone()));
            rewritten += 1;
        }
    }
    rewritten
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn sample_v1_rig_clips_json() -> Vec<u8> {
        // Dense 60-tick translation + rotation + constant scale bank (v1 JSON).
        let mut trans_keys = Vec::new();
        let mut rot_keys = Vec::new();
        let mut scale_keys = Vec::new();
        for tick in 0..=60u32 {
            let t = tick as f32 / 60.0;
            let angle = t * std::f32::consts::FRAC_PI_2;
            let half = angle * 0.5;
            trans_keys.push(json!({
                "tick": tick,
                "value": [t * 2.0, (t * std::f32::consts::PI).sin() * 0.25, 0.0]
            }));
            rot_keys.push(json!({
                "tick": tick,
                "value": [0.0, half.sin(), 0.0, half.cos()]
            }));
            scale_keys.push(json!({
                "tick": tick,
                "value": [1.0, 1.0, 1.0]
            }));
        }
        serde_json::to_vec(&json!({
            "format": "engine-rig-clips",
            "version": 1,
            "clips": {
                "walk": {
                    "duration_ticks": 60,
                    "looped": true,
                    "markers": [{"name": "step", "tick": 30}],
                    "tracks": [
                        {"joint": "hips", "property": "translation", "keys": trans_keys},
                        {"joint": "hips", "property": "rotation", "keys": rot_keys},
                        {"joint": "hips", "property": "scale", "keys": scale_keys}
                    ]
                }
            }
        }))
        .unwrap()
    }

    #[test]
    fn export_repacks_v1_json_rig_to_krig2_with_matching_manifest_sha256() {
        let temp = tempfile::tempdir().unwrap();
        let v1_bytes = sample_v1_rig_clips_json();
        let v1_id = digest(&v1_bytes);

        let source_scene = json!({
            "schema_version": 1,
            "id": "e1000000-0000-4000-8000-000000000000",
            "label": "KRIG2 Export Test",
            "entities": {
                "e1000000-0000-4000-8000-000000000001": {
                    "label": "HeroRig",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.rig@1": {
                            "autoplay": "walk",
                            "clips_asset": v1_id
                        }
                    }
                }
            }
        });
        let source_scene_bytes = serde_json::to_vec_pretty(&source_scene).unwrap();
        let source_scene_path = temp.path().join("source.scene.json");
        fs::write(&source_scene_path, &source_scene_bytes).unwrap();

        let (exported_assets, remaps) = repack_export_assets_to_krig2(vec![(
            v1_id.clone(),
            v1_bytes.clone(),
            "rig",
            "application/json",
        )])
        .unwrap();
        assert_eq!(exported_assets.len(), 1);
        let (krig2_id, krig2_bytes, ext, mime) = &exported_assets[0];
        assert_eq!(*ext, "rig");
        assert_eq!(*mime, "application/octet-stream");
        assert!(krig2_bytes.starts_with(RIG_CLIPS_BINARY_MAGIC));
        assert!(
            krig2_bytes.len() < v1_bytes.len() / 5,
            "expected substantial KRIG2 compression: v1={} B, krig2={} B",
            v1_bytes.len(),
            krig2_bytes.len()
        );
        assert_eq!(digest(krig2_bytes), *krig2_id);
        assert_eq!(remaps.get(&v1_id), Some(krig2_id));

        // Exported scene references the new KRIG2 SHA-256 while source scene is untouched.
        let mut exported_scene = source_scene.clone();
        assert_eq!(
            rewrite_scene_json_rig_clips_assets(&mut exported_scene, &remaps),
            1
        );
        assert_eq!(
            exported_scene["entities"]["e1000000-0000-4000-8000-000000000001"]["components"]["engine.rig@1"]
                ["clips_asset"],
            *krig2_id
        );
        assert_eq!(fs::read(&source_scene_path).unwrap(), source_scene_bytes);

        // Stage export files and verify export-manifest.json + assets.index.json SHA-256 parity.
        let export_dir = temp.path().join("export");
        fs::create_dir_all(export_dir.join("assets")).unwrap();
        let rig_rel = format!("assets/{krig2_id}.rig");
        fs::write(export_dir.join(&rig_rel), krig2_bytes).unwrap();
        fs::write(export_dir.join(format!("assets/{krig2_id}")), krig2_bytes).unwrap();
        let exported_scene_bytes = serde_json::to_vec(&exported_scene).unwrap();
        fs::write(export_dir.join("scene.json"), &exported_scene_bytes).unwrap();
        let assets_index = json!([{
            "asset_id": krig2_id,
            "extension": "rig",
            "mime": mime,
            "kind": "rig_clips",
            "path": rig_rel,
            "url": format!("./{rig_rel}"),
            "content_url": format!("./assets/{krig2_id}"),
            "bytes": krig2_bytes.len()
        }]);
        fs::write(
            export_dir.join("assets.index.json"),
            serde_json::to_vec_pretty(&assets_index).unwrap(),
        )
        .unwrap();
        let manifest = json!({
            "format_version": 1,
            "entry_scene": "scene.json",
            "entry_kind": "scene",
            "assets": [krig2_id],
            "payloads": [{
                "path": "scene.json",
                "sha256": digest(&exported_scene_bytes),
                "bytes": exported_scene_bytes.len()
            }]
        });
        fs::write(
            export_dir.join("export-manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();

        // Read back the exported KRIG2 asset, verify manifest SHA-256, and parse with parse_rig_clips_asset.
        let manifest_read: Value =
            serde_json::from_slice(&fs::read(export_dir.join("export-manifest.json")).unwrap())
                .unwrap();
        let listed_id = manifest_read["assets"][0].as_str().unwrap();
        let disk_bytes = fs::read(export_dir.join(format!("assets/{listed_id}.rig"))).unwrap();
        assert_eq!(digest(&disk_bytes), listed_id);
        let parsed = parse_rig_clips_asset(&disk_bytes).unwrap();
        assert_eq!(parsed.format, "engine-rig-clips");
        assert_eq!(parsed.version, 2);
        assert!(parsed.clips.contains_key("walk"));

        // Re-packing an already-KRIG2 asset is a no-op with identical bytes & hash.
        let repacked_again = repack_rig_asset_to_krig2(krig2_id, disk_bytes.clone()).unwrap();
        assert!(!repacked_again.repacked);
        assert_eq!(repacked_again.new_id, *krig2_id);
        assert_eq!(repacked_again.bytes, disk_bytes);
    }

    #[test]
    fn export_keeps_v1_json_rig_when_quantization_would_exceed_tolerance() {
        let v1_bytes = serde_json::to_vec(&json!({
            "format": "engine-rig-clips",
            "version": 1,
            "clips": {
                "drive": {
                    "duration_ticks": 60,
                    "looped": false,
                    "markers": [],
                    "tracks": [{"joint": "root", "property": "translation", "keys": [
                        {"tick": 0, "value": [0.0, 0.0, 0.0]},
                        {"tick": 30, "value": [333.337, 0.0, 0.0]},
                        {"tick": 60, "value": [1000.0, 0.0, 0.0]}
                    ]}]
                }
            }
        }))
        .unwrap();
        let v1_id = digest(&v1_bytes);
        let entry = (v1_id, v1_bytes, "rig", "application/json");
        let (assets, remaps) = repack_export_assets_to_krig2(vec![entry.clone()]).unwrap();
        assert_eq!(assets, vec![entry]);
        assert!(remaps.is_empty());
        assert_eq!(parse_rig_clips_asset(&assets[0].1).unwrap().version, 1);
    }
}
