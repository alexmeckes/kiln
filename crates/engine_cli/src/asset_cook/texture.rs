//! Stage 3: Texture compression pipeline (`--compress-textures`) using the
//! pure-Rust BC1 KTX2 encoder ([`super::bc1`]) with optional `toktx` BC7
//! external tool support and canonical scene/prefab texture reference rewriting.

pub use super::bc1::{compute_rgb_psnr_and_rms, encode_bc1_ktx2, full_mip_count};

use super::{DiscoveredAsset, MAX_SCENE_BYTES, round_2, write_content_addressed_asset};
use crate::{
    CliError,
    project::{MAX_ASSET_BYTES, confined_path},
    store::{atomic_write, digest, read_bounded},
};
use engine_assets::{
    decode_texture_rgba,
    moldpack::{CompressedTextureFormat, MAX_KTX2_DIMENSION, parse_ktx2},
};
use engine_model::Scene;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Debug, Serialize)]
pub(crate) struct TextureCookedEntry {
    pub old_id: String,
    pub new_id: String,
    pub old_path: String,
    pub new_path: String,
    pub width: u32,
    pub height: u32,
    pub mip_levels: usize,
    pub color_space: String,
    pub format: String,
    pub encoder: String,
    pub raw_file_bytes: usize,
    pub raw_rgba_bytes: usize,
    pub cooked_bytes: usize,
    pub gpu_bytes: usize,
    pub vram_compression_ratio: f64,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct TextureSkippedEntry {
    pub asset_id: Option<String>,
    pub path: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub reason: String,
    pub detail: String,
}

#[derive(Default)]
pub(crate) struct TextureStageOutcome {
    pub enabled: bool,
    pub scanned: usize,
    pub compressed: Vec<TextureCookedEntry>,
    pub skipped: Vec<TextureSkippedEntry>,
    pub scenes_updated: Vec<String>,
    pub raw_file_bytes_total: u64,
    pub raw_rgba_bytes_total: u64,
    pub cooked_bytes_total: u64,
    pub gpu_bytes_total: u64,
    pub replaced_paths: BTreeSet<String>,
    pub cooked_ktx2_dims: Vec<(String, u32, u32)>,
    pub id_remaps: BTreeMap<String, String>,
}

fn find_toktx_binary() -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let exe_name = if cfg!(windows) { "toktx.exe" } else { "toktx" };
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Optional external `toktx` BC7 path when `toktx` is installed on `PATH`.
/// Output is strictly verified against `engine_assets::moldpack::parse_ktx2`;
/// any unsupported format/supercompression or error falls back cleanly to pure-Rust BC1.
fn try_encode_with_toktx(
    toktx_bin: &Path,
    source_path: &Path,
    width: u32,
    height: u32,
    srgb: bool,
) -> Option<(Vec<u8>, &'static str)> {
    let temp = tempfile::tempdir().ok()?;
    let out_path = temp.path().join("cooked.ktx2");
    let oetf = if srgb { "srgb" } else { "linear" };
    let status = Command::new(toktx_bin)
        .args([
            "--t2",
            "--genmipmap",
            "--assign_oetf",
            oetf,
            "--target_type",
            "RGBA",
        ])
        .arg(&out_path)
        .arg(source_path)
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    let bytes = fs::read(&out_path).ok()?;
    let parsed = parse_ktx2(&bytes).ok()?;
    let is_bc_supported = matches!(
        parsed.format,
        CompressedTextureFormat::Bc7RgbaUnormSrgb
            | CompressedTextureFormat::Bc7RgbaUnorm
            | CompressedTextureFormat::Bc1RgbaUnormSrgb
            | CompressedTextureFormat::Bc1RgbaUnorm
    );
    if !is_bc_supported
        || parsed.format.is_srgb() != srgb
        || parsed.width != width
        || parsed.height != height
        || !parsed.is_block_aligned()
        || parsed.levels.len() != full_mip_count(width, height)
    {
        return None;
    }
    Some((bytes, "toktx_bc7"))
}

fn format_label(fmt: CompressedTextureFormat) -> &'static str {
    match fmt {
        CompressedTextureFormat::Bc1RgbaUnormSrgb => "bc1_rgb_srgb",
        CompressedTextureFormat::Bc1RgbaUnorm => "bc1_rgb_unorm",
        CompressedTextureFormat::Bc7RgbaUnormSrgb => "bc7_rgba_srgb",
        CompressedTextureFormat::Bc7RgbaUnorm => "bc7_rgba_unorm",
        CompressedTextureFormat::Bc4RUnorm => "bc4_r_unorm",
        CompressedTextureFormat::Bc5RgUnorm => "bc5_rg_unorm",
        CompressedTextureFormat::Etc2Rgb8UnormSrgb => "etc2_rgb8_srgb",
        CompressedTextureFormat::Etc2Rgb8Unorm => "etc2_rgb8_unorm",
    }
}

pub(crate) fn run_texture_compression_stage(
    root: &Path,
    assets: &[DiscoveredAsset],
    scenes: &[String],
    prefabs: &[String],
    enabled: bool,
    min_dim_threshold: u32,
    dry_run: bool,
) -> Result<TextureStageOutcome, CliError> {
    if !enabled {
        return Ok(TextureStageOutcome::default());
    }

    let linear_hint_ids = collect_linear_texture_ids(root, scenes, prefabs);
    let toktx_bin = find_toktx_binary();

    let mut outcome = TextureStageOutcome {
        enabled: true,
        ..TextureStageOutcome::default()
    };
    let mut superseded_paths: Vec<PathBuf> = Vec::new();

    for asset in assets
        .iter()
        .filter(|a| matches!(a.extension.as_str(), "png" | "jpg" | "jpeg"))
    {
        outcome.scanned += 1;
        let bytes = match read_bounded(&asset.abs_path, MAX_ASSET_BYTES) {
            Ok(bytes) => bytes,
            Err(err) => {
                outcome.skipped.push(TextureSkippedEntry {
                    asset_id: asset.asset_id.clone(),
                    path: asset.rel_path.clone(),
                    width: None,
                    height: None,
                    reason: "read_error".to_owned(),
                    detail: err.message,
                });
                continue;
            }
        };

        let decoded = match decode_texture_rgba(&bytes) {
            Ok(decoded) => decoded,
            Err(diagnostics) => {
                let detail = diagnostics
                    .first()
                    .map(|d| d.message.clone())
                    .unwrap_or_else(|| "Texture decode failed".to_owned());
                outcome.skipped.push(TextureSkippedEntry {
                    asset_id: asset.asset_id.clone(),
                    path: asset.rel_path.clone(),
                    width: None,
                    height: None,
                    reason: "decode_error".to_owned(),
                    detail,
                });
                continue;
            }
        };

        let (width, height) = (decoded.width, decoded.height);
        let max_dim = width.max(height);
        if max_dim <= min_dim_threshold {
            outcome.skipped.push(TextureSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                width: Some(width),
                height: Some(height),
                reason: "below_size_threshold".to_owned(),
                detail: format!(
                    "Texture {width}x{height} max dimension ({max_dim}px) is <= {min_dim_threshold}px threshold"
                ),
            });
            continue;
        }

        if width > MAX_KTX2_DIMENSION || height > MAX_KTX2_DIMENSION {
            outcome.skipped.push(TextureSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                width: Some(width),
                height: Some(height),
                reason: "exceeds_max_dimension".to_owned(),
                detail: format!(
                    "Texture {width}x{height} exceeds KTX2 maximum dimension ({MAX_KTX2_DIMENSION}px)"
                ),
            });
            continue;
        }

        if !width.is_multiple_of(4) || !height.is_multiple_of(4) {
            outcome.skipped.push(TextureSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                width: Some(width),
                height: Some(height),
                reason: "not_block_aligned".to_owned(),
                detail: format!(
                    "Texture {width}x{height} dimensions are not multiples of 4 required for BC1/BC7 blocks"
                ),
            });
            continue;
        }

        let has_alpha = decoded.rgba.as_chunks::<4>().0.iter().any(|px| px[3] < 255);
        if has_alpha {
            outcome.skipped.push(TextureSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                width: Some(width),
                height: Some(height),
                reason: "has_alpha_channel".to_owned(),
                detail:
                    "Texture contains non-opaque alpha pixels; pure-Rust BC1 RGB compression skips alpha-bearing textures"
                        .to_owned(),
            });
            continue;
        }

        let old_id = asset.asset_id.clone().unwrap_or_else(|| digest(&bytes));
        let is_linear = linear_hint_ids.contains(&old_id) || path_looks_linear(&asset.rel_path);
        let srgb = !is_linear;

        let (ktx2_bytes, encoder_name) = if let Some(ref bin) = toktx_bin
            && let Some(ext) = try_encode_with_toktx(bin, &asset.abs_path, width, height, srgb)
        {
            ext
        } else {
            let encoded = encode_bc1_ktx2(width, height, &decoded.rgba, srgb).map_err(|msg| {
                CliError::new(
                    "texture_encode_failed",
                    msg,
                    json!({ "path": asset.rel_path }),
                )
            })?;
            (encoded, "pure_rust_bc1")
        };

        let parsed = parse_ktx2(&ktx2_bytes).map_err(|msg| {
            CliError::new(
                "ktx2_verify_failed",
                format!("Cooked KTX2 failed parse_ktx2 validation: {msg}"),
                json!({ "path": asset.rel_path }),
            )
        })?;

        let new_id = digest(&ktx2_bytes);
        let new_rel_path = format!("assets/{new_id}.ktx2");
        if !dry_run {
            write_content_addressed_asset(root, &new_rel_path, &new_id, &ktx2_bytes)?;
            if asset.rel_path != new_rel_path {
                superseded_paths.push(asset.abs_path.clone());
            }
        }

        let raw_file_bytes = bytes.len();
        let raw_rgba_bytes = decoded.rgba.len();
        let cooked_bytes = ktx2_bytes.len();
        let gpu_bytes = parsed.gpu_bytes();
        let vram_ratio = if gpu_bytes == 0 {
            0.0
        } else {
            (raw_rgba_bytes as f64) / (gpu_bytes as f64)
        };

        outcome.raw_file_bytes_total = outcome
            .raw_file_bytes_total
            .saturating_add(raw_file_bytes as u64);
        outcome.raw_rgba_bytes_total = outcome
            .raw_rgba_bytes_total
            .saturating_add(raw_rgba_bytes as u64);
        outcome.cooked_bytes_total = outcome
            .cooked_bytes_total
            .saturating_add(cooked_bytes as u64);
        outcome.gpu_bytes_total = outcome.gpu_bytes_total.saturating_add(gpu_bytes as u64);
        outcome.replaced_paths.insert(asset.rel_path.clone());
        outcome
            .cooked_ktx2_dims
            .push((new_rel_path.clone(), width, height));
        outcome.id_remaps.insert(old_id.clone(), new_id.clone());

        outcome.compressed.push(TextureCookedEntry {
            old_id,
            new_id,
            old_path: asset.rel_path.clone(),
            new_path: new_rel_path,
            width,
            height,
            mip_levels: parsed.levels.len(),
            color_space: if srgb { "srgb" } else { "linear" }.to_owned(),
            format: format_label(parsed.format).to_owned(),
            encoder: encoder_name.to_owned(),
            raw_file_bytes,
            raw_rgba_bytes,
            cooked_bytes,
            gpu_bytes,
            vram_compression_ratio: round_2(vram_ratio),
        });
    }

    // Rewrite scene and prefab texture references before removing superseded PNG/JPEG files.
    if !outcome.id_remaps.is_empty() {
        for scene_rel in scenes {
            if rewrite_texture_references_in_scene(root, scene_rel, &outcome.id_remaps, dry_run)? {
                outcome.scenes_updated.push(scene_rel.clone());
            }
        }
        for prefab_rel in prefabs {
            if rewrite_texture_references_in_json_doc(
                root,
                prefab_rel,
                &outcome.id_remaps,
                dry_run,
            )? {
                outcome.scenes_updated.push(prefab_rel.clone());
            }
        }
    }

    if !dry_run {
        for old_path in superseded_paths {
            let _ = fs::remove_file(&old_path);
        }
    }

    Ok(outcome)
}

fn key_looks_linear(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("normal")
        || lower.contains("roughness")
        || lower.contains("metallic")
        || lower.contains("occlusion")
        || lower.contains("height")
        || lower.contains("splat")
        || lower.contains("mask")
        || lower.contains("linear")
}

fn path_looks_linear(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    lower.contains("normal")
        || lower.contains("roughness")
        || lower.contains("metallic")
        || lower.contains("occlusion")
        || lower.contains("heightmap")
        || lower.contains("_orm")
}

fn collect_linear_texture_ids(
    root: &Path,
    scenes: &[String],
    prefabs: &[String],
) -> BTreeSet<String> {
    let mut linear_ids = BTreeSet::new();
    for rel in scenes.iter().chain(prefabs.iter()) {
        let Ok(path) = confined_path(root, rel, false) else {
            continue;
        };
        let Ok(bytes) = read_bounded(&path, MAX_SCENE_BYTES) else {
            continue;
        };
        let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        scan_linear_ids(&doc, 0, &mut linear_ids);
    }
    linear_ids
}

fn scan_linear_ids(value: &Value, depth: usize, out: &mut BTreeSet<String>) {
    if depth > 32 {
        return;
    }
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if let Value::String(s) = v
                    && s.len() == 64
                    && key_looks_linear(k)
                    && crate::project::is_asset_id(s)
                {
                    out.insert(s.clone());
                } else {
                    scan_linear_ids(v, depth + 1, out);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                scan_linear_ids(item, depth + 1, out);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn rewrite_texture_references_in_scene(
    root: &Path,
    scene_rel: &str,
    id_map: &BTreeMap<String, String>,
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
            for comp_val in entity.components.values_mut() {
                rewrite_asset_id_strings_recursive(comp_val, id_map, 0, &mut changed);
            }
        }
        if changed && !dry_run {
            let formatted = scene.to_pretty_json().map_err(crate::serialization_error)?;
            atomic_write(&path, formatted.as_bytes())?;
        }
        return Ok(changed);
    }

    rewrite_texture_references_in_json_doc(root, scene_rel, id_map, dry_run)
}

fn rewrite_texture_references_in_json_doc(
    root: &Path,
    doc_rel: &str,
    id_map: &BTreeMap<String, String>,
    dry_run: bool,
) -> Result<bool, CliError> {
    let path = confined_path(root, doc_rel, false)?;
    let bytes = read_bounded(&path, MAX_SCENE_BYTES)?;
    let Ok(mut doc) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(false);
    };
    let mut changed = false;
    rewrite_asset_id_strings_recursive(&mut doc, id_map, 0, &mut changed);
    if changed && !dry_run {
        let mut out = serde_json::to_string_pretty(&doc).map_err(crate::serialization_error)?;
        out.push('\n');
        atomic_write(&path, out.as_bytes())?;
    }
    Ok(changed)
}

fn rewrite_asset_id_strings_recursive(
    value: &mut Value,
    id_map: &BTreeMap<String, String>,
    depth: usize,
    changed: &mut bool,
) {
    if depth > 32 {
        return;
    }
    match value {
        Value::String(s) => {
            if let Some(new_id) = id_map.get(s.as_str())
                && new_id != s
            {
                *s = new_id.clone();
                *changed = true;
            }
        }
        Value::Object(map) => {
            for child in map.values_mut() {
                rewrite_asset_id_strings_recursive(child, id_map, depth + 1, changed);
            }
        }
        Value::Array(items) => {
            for item in items {
                rewrite_asset_id_strings_recursive(item, id_map, depth + 1, changed);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}
