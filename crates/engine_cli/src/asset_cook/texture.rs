//! Stage 3: Pure-Rust deterministic KTX2 texture compression (`--compress-textures`)
//! and embedded `.glb` texture repacking (`--compress-glb-textures`) powered by
//! [`engine_assets::texture_encode`] and [`super::glb_textures`].

pub use engine_assets::texture_encode::{
    compute_rgb_psnr_and_rms, encode_bc1_ktx2, full_mip_count,
};

use super::{
    DiscoveredAsset, MAX_SCENE_BYTES,
    glb_textures::{
        GlbCompressedImageReport, GlbEncodedImage, GlbRepackOptions, GlbSkippedImageReport,
        repack_glb_textures,
    },
    references::{ReferenceDocuments, RetainedEntry},
    round_2, write_content_addressed_asset,
};
use crate::{
    CliError,
    project::{MAX_ASSET_BYTES, confined_path},
    store::{digest, read_bounded},
};
use engine_assets::{
    decode_texture_rgba,
    moldpack::{CompressedTextureFormat, MAX_KTX2_DIMENSION, parse_ktx2},
    texture_encode::{TextureEncodeFormat, TextureEncodeOptions, encode_rgba_to_ktx2},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// CLI texture compression format selector for `kiln assets cook`, `kiln texture compress`,
/// and `kiln export --compress-textures`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, clap::ValueEnum, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TextureFormatArg {
    /// Automatically choose the best pure-Rust codec per texture role & channel layout
    /// (`BC7` for alpha/sRGB/normal/ORM; `BC4` for single-channel linear masks).
    #[default]
    Auto,
    /// High-quality 16 B/block BC7 (supports full RGBA alpha, sRGB or linear UNORM).
    Bc7,
    /// Compact 8 B/block BC1 opaque RGB (sRGB or linear UNORM).
    Bc1,
    /// Single-channel 8 B/block BC4 R8 UNORM (roughness / AO / metallic / height masks).
    Bc4,
    /// Two-channel 16 B/block BC5 RG8 UNORM (tangent-space normal maps).
    Bc5,
    /// Mobile-friendly 8 B/block ETC2 RGB8 (sRGB or linear UNORM).
    Etc2,
}

impl TextureFormatArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Bc7 => "bc7",
            Self::Bc1 => "bc1",
            Self::Bc4 => "bc4",
            Self::Bc5 => "bc5",
            Self::Etc2 => "etc2",
        }
    }

    pub fn to_encode_format(self) -> TextureEncodeFormat {
        match self {
            Self::Auto => TextureEncodeFormat::Auto,
            Self::Bc7 => TextureEncodeFormat::Bc7,
            Self::Bc1 => TextureEncodeFormat::Bc1,
            Self::Bc4 => TextureEncodeFormat::Bc4,
            Self::Bc5 => TextureEncodeFormat::Bc5,
            Self::Etc2 => TextureEncodeFormat::Etc2,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TextureCompressionConfig {
    pub enabled: bool,
    pub compress_glb_textures: bool,
    pub format: TextureEncodeFormat,
    pub min_dim_threshold: u32,
    pub max_texture_dim: Option<u32>,
    pub resize_to_block: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct TextureCookedEntry {
    pub old_id: String,
    pub new_id: String,
    pub old_path: String,
    pub new_path: String,
    pub width: u32,
    pub height: u32,
    pub resized_from: Option<[u32; 2]>,
    pub mip_levels: usize,
    pub has_alpha: bool,
    pub is_normal_map: bool,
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
    pub retained: Vec<RetainedEntry>,
    pub scenes_updated: Vec<String>,
    pub raw_file_bytes_total: u64,
    pub raw_rgba_bytes_total: u64,
    pub cooked_bytes_total: u64,
    pub gpu_bytes_total: u64,
    /// Sources that no longer ship, excluding retained ones.
    pub replaced_paths: BTreeSet<String>,
    pub cooked_ktx2_dims: Vec<(String, u32, u32)>,
    pub id_remaps: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct GlbTextureCookedEntry {
    pub old_id: String,
    pub new_id: String,
    pub old_path: String,
    pub new_path: String,
    pub images_scanned: usize,
    pub images_compressed: usize,
    pub images_skipped: usize,
    pub original_glb_bytes: usize,
    pub repacked_glb_bytes: usize,
    pub bytes_saved: usize,
    pub gpu_bytes_total: usize,
    pub compressed_images: Vec<GlbCompressedImageReport>,
    pub skipped_images: Vec<GlbSkippedImageReport>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct GlbTextureSkippedEntry {
    pub asset_id: Option<String>,
    pub path: String,
    pub images_scanned: usize,
    pub reason: String,
    pub detail: String,
}

#[derive(Default)]
pub(crate) struct GlbTextureStageOutcome {
    pub enabled: bool,
    pub glbs_scanned: usize,
    pub glbs_repacked: Vec<GlbTextureCookedEntry>,
    pub glbs_skipped: Vec<GlbTextureSkippedEntry>,
    pub retained: Vec<RetainedEntry>,
    pub scenes_updated: Vec<String>,
    pub images_scanned_total: usize,
    pub images_compressed_total: usize,
    pub images_skipped_total: usize,
    pub original_glb_bytes_total: u64,
    pub repacked_glb_bytes_total: u64,
    pub bytes_saved_total: u64,
    pub gpu_bytes_total: u64,
    /// Source `.glb` paths that no longer ship, excluding retained ones.
    pub replaced_paths: BTreeSet<String>,
    /// Repacked embedded KTX2 dimensions `(glb_path, image_index, width, height)` for Stage 4 audit.
    pub repacked_ktx2_dims: Vec<(String, usize, u32, u32)>,
    pub id_remaps: BTreeMap<String, String>,
}

pub fn format_label(fmt: CompressedTextureFormat) -> &'static str {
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

pub fn encoder_label(fmt: CompressedTextureFormat) -> &'static str {
    match fmt {
        CompressedTextureFormat::Bc7RgbaUnormSrgb | CompressedTextureFormat::Bc7RgbaUnorm => {
            "pure_rust_bc7"
        }
        CompressedTextureFormat::Bc1RgbaUnormSrgb | CompressedTextureFormat::Bc1RgbaUnorm => {
            "pure_rust_bc1"
        }
        CompressedTextureFormat::Bc4RUnorm => "pure_rust_bc4",
        CompressedTextureFormat::Bc5RgUnorm => "pure_rust_bc5",
        CompressedTextureFormat::Etc2Rgb8UnormSrgb | CompressedTextureFormat::Etc2Rgb8Unorm => {
            "pure_rust_etc2"
        }
    }
}

impl TextureStageOutcome {
    /// `(old_path, new_path, bytes)` for [`super::references::asset_bytes_after`].
    pub fn cooked_files(&self) -> impl Iterator<Item = (&str, &str, u64)> + Clone {
        self.compressed.iter().map(|e| {
            (
                e.old_path.as_str(),
                e.new_path.as_str(),
                e.cooked_bytes as u64,
            )
        })
    }
}

impl GlbTextureStageOutcome {
    /// `(old_path, new_path, bytes)` for [`super::references::asset_bytes_after`].
    pub fn cooked_files(&self) -> impl Iterator<Item = (&str, &str, u64)> + Clone {
        self.glbs_repacked.iter().map(|e| {
            (
                e.old_path.as_str(),
                e.new_path.as_str(),
                e.repacked_glb_bytes as u64,
            )
        })
    }
}

pub(super) fn run_texture_compression_stage(
    root: &Path,
    assets: &[DiscoveredAsset],
    documents: &ReferenceDocuments<'_>,
    config: TextureCompressionConfig,
    dry_run: bool,
) -> Result<TextureStageOutcome, CliError> {
    if !config.enabled {
        return Ok(TextureStageOutcome::default());
    }

    let (linear_hint_ids, normal_hint_ids) = collect_texture_role_ids(documents);

    let mut outcome = TextureStageOutcome {
        enabled: true,
        ..TextureStageOutcome::default()
    };
    let mut superseded: Vec<(String, &DiscoveredAsset)> = Vec::new();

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
        if max_dim <= config.min_dim_threshold {
            outcome.skipped.push(TextureSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                width: Some(width),
                height: Some(height),
                reason: "below_size_threshold".to_owned(),
                detail: format!(
                    "Texture {width}x{height} max dimension ({max_dim}px) is <= {}px threshold",
                    config.min_dim_threshold
                ),
            });
            continue;
        }

        if config.max_texture_dim.is_none()
            && (width > MAX_KTX2_DIMENSION || height > MAX_KTX2_DIMENSION)
        {
            outcome.skipped.push(TextureSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                width: Some(width),
                height: Some(height),
                reason: "exceeds_max_dimension".to_owned(),
                detail: format!(
                    "Texture {width}x{height} exceeds KTX2 maximum dimension ({MAX_KTX2_DIMENSION}px); pass --max-texture-dim to resize"
                ),
            });
            continue;
        }

        if !config.resize_to_block && (!width.is_multiple_of(4) || !height.is_multiple_of(4)) {
            outcome.skipped.push(TextureSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                width: Some(width),
                height: Some(height),
                reason: "not_block_aligned".to_owned(),
                detail: format!(
                    "Texture {width}x{height} dimensions are not multiples of 4 required for block compression (omit --no-resize-to-block to auto-align)"
                ),
            });
            continue;
        }

        let has_alpha = decoded.rgba.as_chunks::<4>().0.iter().any(|px| px[3] < 255);
        if has_alpha
            && matches!(
                config.format,
                TextureEncodeFormat::Bc1 | TextureEncodeFormat::Etc2
            )
        {
            outcome.skipped.push(TextureSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                width: Some(width),
                height: Some(height),
                reason: "has_alpha_channel".to_owned(),
                detail: format!(
                    "Texture contains non-opaque alpha pixels; explicit {:?} format does not preserve alpha (use --texture-format auto or bc7)",
                    config.format
                ),
            });
            continue;
        }

        let old_id = asset.asset_id.clone().unwrap_or_else(|| digest(&bytes));
        let is_normal_map = normal_hint_ids.contains(&old_id) || path_looks_normal(&asset.rel_path);
        let is_linear = is_normal_map
            || linear_hint_ids.contains(&old_id)
            || path_looks_linear(&asset.rel_path);
        let srgb = !is_linear;

        let encoded = encode_rgba_to_ktx2(
            width,
            height,
            &decoded.rgba,
            TextureEncodeOptions {
                format: config.format,
                srgb,
                is_normal_map,
                max_dim: config.max_texture_dim,
                resize_to_block: config.resize_to_block,
                power_of_two: false,
            },
        )
        .map_err(|msg| {
            CliError::new(
                "texture_encode_failed",
                msg,
                json!({ "path": asset.rel_path }),
            )
        })?;

        let parsed = parse_ktx2(&encoded.ktx2).map_err(|msg| {
            CliError::new(
                "ktx2_verify_failed",
                format!("Cooked KTX2 failed parse_ktx2 validation: {msg}"),
                json!({ "path": asset.rel_path }),
            )
        })?;

        let new_id = digest(&encoded.ktx2);
        let new_rel_path = format!("assets/{new_id}.ktx2");
        if !dry_run {
            write_content_addressed_asset(root, &new_rel_path, &new_id, &encoded.ktx2)?;
        }
        if asset.rel_path != new_rel_path {
            superseded.push((old_id.clone(), asset));
        }

        let raw_file_bytes = bytes.len();
        let raw_rgba_bytes = decoded.rgba.len();
        let cooked_bytes = encoded.ktx2.len();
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
            .push((new_rel_path.clone(), encoded.width, encoded.height));
        outcome.id_remaps.insert(old_id.clone(), new_id.clone());

        outcome.compressed.push(TextureCookedEntry {
            old_id,
            new_id,
            old_path: asset.rel_path.clone(),
            new_path: new_rel_path,
            width: encoded.width,
            height: encoded.height,
            resized_from: encoded.resized_from.map(|(w, h)| [w, h]),
            mip_levels: parsed.levels.len(),
            has_alpha: encoded.has_alpha,
            is_normal_map,
            color_space: if parsed.format.is_srgb() {
                "srgb"
            } else {
                "linear"
            }
            .to_owned(),
            format: format_label(parsed.format).to_owned(),
            encoder: encoder_label(parsed.format).to_owned(),
            raw_file_bytes,
            raw_rgba_bytes,
            cooked_bytes,
            gpu_bytes,
            vram_compression_ratio: round_2(vram_ratio),
        });
    }

    let update = documents.retire(
        superseded,
        &outcome.id_remaps,
        rewrite_asset_id_strings_recursive,
        dry_run,
    )?;
    for kept in &update.retained {
        outcome.replaced_paths.remove(&kept.path);
    }
    outcome.scenes_updated = update.scenes_updated;
    outcome.retained = update.retained;

    Ok(outcome)
}

pub(super) fn run_glb_texture_compression_stage(
    root: &Path,
    assets: &[DiscoveredAsset],
    documents: &ReferenceDocuments<'_>,
    config: TextureCompressionConfig,
    dry_run: bool,
) -> Result<GlbTextureStageOutcome, CliError> {
    if !config.compress_glb_textures {
        return Ok(GlbTextureStageOutcome::default());
    }

    let mut outcome = GlbTextureStageOutcome {
        enabled: true,
        ..GlbTextureStageOutcome::default()
    };
    let mut superseded: Vec<(String, &DiscoveredAsset)> = Vec::new();
    let repack_opts = GlbRepackOptions {
        min_dim_threshold: config.min_dim_threshold,
        emit_khr_texture_basisu: false,
    };

    for asset in assets.iter().filter(|a| a.extension == "glb") {
        outcome.glbs_scanned += 1;
        let bytes = match read_bounded(&asset.abs_path, MAX_ASSET_BYTES) {
            Ok(bytes) => bytes,
            Err(err) => {
                outcome.glbs_skipped.push(GlbTextureSkippedEntry {
                    asset_id: asset.asset_id.clone(),
                    path: asset.rel_path.clone(),
                    images_scanned: 0,
                    reason: "read_error".to_owned(),
                    detail: err.message,
                });
                continue;
            }
        };

        let repacked = match repack_glb_textures(&bytes, &repack_opts, |input| {
            if !config.resize_to_block
                && (!input.width.is_multiple_of(4) || !input.height.is_multiple_of(4))
            {
                return Ok(None);
            }
            if input.has_alpha
                && matches!(
                    config.format,
                    TextureEncodeFormat::Bc1 | TextureEncodeFormat::Etc2
                )
            {
                return Ok(None);
            }
            let encoded = encode_rgba_to_ktx2(
                input.width,
                input.height,
                input.rgba,
                TextureEncodeOptions {
                    format: config.format,
                    srgb: input.srgb,
                    is_normal_map: input.is_normal_map,
                    max_dim: config.max_texture_dim,
                    resize_to_block: config.resize_to_block,
                    power_of_two: false,
                },
            )?;
            Ok(Some(GlbEncodedImage {
                ktx2_bytes: encoded.ktx2,
                format_label: format_label(encoded.format).to_owned(),
            }))
        }) {
            Ok(res) => res,
            Err(err) => {
                outcome.glbs_skipped.push(GlbTextureSkippedEntry {
                    asset_id: asset.asset_id.clone(),
                    path: asset.rel_path.clone(),
                    images_scanned: 0,
                    reason: "glb_repack_error".to_owned(),
                    detail: err,
                });
                continue;
            }
        };

        outcome.images_scanned_total = outcome
            .images_scanned_total
            .saturating_add(repacked.images_scanned);

        let Some(repacked_bytes) = repacked.repacked_glb else {
            outcome.images_skipped_total = outcome
                .images_skipped_total
                .saturating_add(repacked.images_skipped);
            let reason = if repacked.images_scanned == 0 {
                "no_embedded_images"
            } else {
                "no_eligible_images"
            };
            let detail = if repacked.images_scanned == 0 {
                "GLB contains no embedded images".to_owned()
            } else {
                format!(
                    "All {} embedded GLB image(s) were skipped or already KTX2",
                    repacked.images_scanned
                )
            };
            outcome.glbs_skipped.push(GlbTextureSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                images_scanned: repacked.images_scanned,
                reason: reason.to_owned(),
                detail,
            });
            continue;
        };

        let old_id = asset.asset_id.clone().unwrap_or_else(|| digest(&bytes));
        let new_id = digest(&repacked_bytes);
        let new_rel_path = format!("assets/{new_id}.glb");
        if !dry_run {
            write_content_addressed_asset(root, &new_rel_path, &new_id, &repacked_bytes)?;
        }
        if asset.rel_path != new_rel_path {
            superseded.push((old_id.clone(), asset));
        }

        let glb_gpu_bytes: usize = repacked.compressed.iter().map(|img| img.gpu_bytes).sum();
        let bytes_saved = repacked
            .original_glb_bytes
            .saturating_sub(repacked.repacked_glb_bytes);

        outcome.images_compressed_total = outcome
            .images_compressed_total
            .saturating_add(repacked.images_compressed);
        outcome.images_skipped_total = outcome
            .images_skipped_total
            .saturating_add(repacked.images_skipped);
        outcome.original_glb_bytes_total = outcome
            .original_glb_bytes_total
            .saturating_add(repacked.original_glb_bytes as u64);
        outcome.repacked_glb_bytes_total = outcome
            .repacked_glb_bytes_total
            .saturating_add(repacked.repacked_glb_bytes as u64);
        outcome.bytes_saved_total = outcome.bytes_saved_total.saturating_add(bytes_saved as u64);
        outcome.gpu_bytes_total = outcome.gpu_bytes_total.saturating_add(glb_gpu_bytes as u64);
        outcome.replaced_paths.insert(asset.rel_path.clone());
        outcome.id_remaps.insert(old_id.clone(), new_id.clone());

        for img in &repacked.compressed {
            outcome.repacked_ktx2_dims.push((
                new_rel_path.clone(),
                img.image_index,
                img.width,
                img.height,
            ));
        }

        outcome.glbs_repacked.push(GlbTextureCookedEntry {
            old_id,
            new_id,
            old_path: asset.rel_path.clone(),
            new_path: new_rel_path,
            images_scanned: repacked.images_scanned,
            images_compressed: repacked.images_compressed,
            images_skipped: repacked.images_skipped,
            original_glb_bytes: repacked.original_glb_bytes,
            repacked_glb_bytes: repacked.repacked_glb_bytes,
            bytes_saved,
            gpu_bytes_total: glb_gpu_bytes,
            compressed_images: repacked.compressed,
            skipped_images: repacked.skipped,
        });
    }

    let update = documents.retire(
        superseded,
        &outcome.id_remaps,
        rewrite_asset_id_strings_recursive,
        dry_run,
    )?;
    for kept in &update.retained {
        outcome.replaced_paths.remove(&kept.path);
    }
    outcome.scenes_updated = update.scenes_updated;
    outcome.retained = update.retained;

    Ok(outcome)
}

fn key_looks_normal(key: &str) -> bool {
    key.to_ascii_lowercase().contains("normal")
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

pub fn path_looks_normal(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    lower.contains("normal") || lower.contains("_nrm") || lower.contains("_nor.")
}

pub fn path_looks_linear(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    path_looks_normal(rel_path)
        || lower.contains("roughness")
        || lower.contains("metallic")
        || lower.contains("occlusion")
        || lower.contains("heightmap")
        || lower.contains("_height")
        || lower.contains("_ao.")
        || lower.contains("_ao_")
        || lower.contains("_orm")
        || lower.contains("_mask")
        || lower.contains("_splat")
}

fn collect_texture_role_ids(
    documents: &ReferenceDocuments<'_>,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut linear_ids = BTreeSet::new();
    let mut normal_ids = BTreeSet::new();
    let beyond_discovery = documents
        .project
        .into_iter()
        .flat_map(|project| &project.files)
        .filter(|rel| rel.ends_with(".json"));
    let discovered = documents.scenes.iter().chain(documents.prefabs);
    for rel in discovered.chain(beyond_discovery) {
        let Ok(path) = confined_path(documents.root, rel, false) else {
            continue;
        };
        let Ok(bytes) = read_bounded(&path, MAX_SCENE_BYTES) else {
            continue;
        };
        let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        scan_role_ids(&doc, 0, &mut linear_ids, &mut normal_ids);
    }
    (linear_ids, normal_ids)
}

fn scan_role_ids(
    value: &Value,
    depth: usize,
    linear_out: &mut BTreeSet<String>,
    normal_out: &mut BTreeSet<String>,
) {
    if depth > 32 {
        return;
    }
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if let Value::String(s) = v
                    && s.len() == 64
                    && crate::project::is_asset_id(s)
                {
                    if key_looks_normal(k) {
                        normal_out.insert(s.clone());
                        linear_out.insert(s.clone());
                    } else if key_looks_linear(k) {
                        linear_out.insert(s.clone());
                    }
                } else {
                    scan_role_ids(v, depth + 1, linear_out, normal_out);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                scan_role_ids(item, depth + 1, linear_out, normal_out);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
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
