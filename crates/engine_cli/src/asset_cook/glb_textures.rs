//! Deterministic, pure-Rust embedded `.glb` texture repacker (`PNG`/`JPEG` -> `KTX2`).
//!
//! Many artist-authored and AI-generated 3D `.glb` assets embed multi-megabyte
//! PNG or JPEG textures inside the binary chunk. This module parses GLB v2
//! containers with strict bounds validation, classifies each embedded image's
//! color space and material role (`baseColorTexture` / `emissiveTexture` as
//! sRGB; `normalTexture` as linear normal map; `metallicRoughnessTexture` /
//! `occlusionTexture` as linear data), invokes a caller-supplied KTX2 encoder
//! callback, rebuilds the JSON + 4-byte-aligned BIN chunks while preserving
//! every non-replaced `bufferView` (meshes, indices, skins, animations, morph
//! targets, skipped images), and validates the emitted GLB through
//! [`engine_assets::CharacterAsset::parse`] before returning.

#![forbid(unsafe_code)]
#![allow(dead_code)]

use engine_assets::{
    CharacterAsset, MAX_GLB_BYTES, MAX_JSON_BYTES, decode_texture_rgba,
    moldpack::{KTX2_IDENTIFIER, parse_ktx2},
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

const GLB_MAGIC: u32 = 0x4654_6C67; // "glTF"
const GLB_VERSION: u32 = 2;
const GLB_CHUNK_TYPE_JSON: u32 = 0x4E4F_534A; // "JSON"
const GLB_CHUNK_TYPE_BIN: u32 = 0x004E_4942; // "BIN\0"
const GLB_HEADER_BYTES: usize = 12;
const GLB_CHUNK_HEADER_BYTES: usize = 8;

const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
const JPEG_MAGIC: [u8; 3] = [0xFF, 0xD8, 0xFF];
const KHR_TEXTURE_BASISU: &str = "KHR_texture_basisu";

/// Configuration controlling embedded `.glb` texture repacking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlbRepackOptions {
    /// Minimum texture max-dimension (strictly greater than this threshold) eligible
    /// for compression. Set to `0` to consider all embedded PNG/JPEG textures.
    pub min_dim_threshold: u32,
    /// Whether to add `"KHR_texture_basisu"` to `extensionsUsed` when at least one
    /// embedded image is repacked to `image/ktx2`.
    ///
    /// Defaults to `false` to match Kiln's native embedded `image/ktx2` GLB contract
    /// (where `engine_assets::CharacterAsset::parse` loads `images[i].mimeType = "image/ktx2"`
    /// directly via core `textures[j].source` and allowlists only `"KHR_texture_transform"`
    /// in `extensionsUsed`). Set to `true` when targeting external glTF viewers that
    /// expect `"KHR_texture_basisu"` declared.
    pub emit_khr_texture_basisu: bool,
}

impl Default for GlbRepackOptions {
    fn default() -> Self {
        Self {
            min_dim_threshold: 512,
            emit_khr_texture_basisu: false,
        }
    }
}

/// Decoded embedded `.glb` image passed to a caller-supplied KTX2 encoder callback.
#[derive(Clone, Debug)]
pub struct GlbImageInput<'a> {
    pub image_index: usize,
    pub width: u32,
    pub height: u32,
    pub rgba: &'a [u8],
    pub srgb: bool,
    pub is_normal_map: bool,
    pub has_alpha: bool,
    pub original_bytes: usize,
}

/// Encoded KTX2 payload returned by the encoder callback to replace an embedded image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlbEncodedImage {
    pub ktx2_bytes: Vec<u8>,
    pub format_label: String,
}

/// Per-image report for an embedded `.glb` image compressed into KTX2.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct GlbCompressedImageReport {
    pub image_index: usize,
    pub width: u32,
    pub height: u32,
    pub mip_levels: usize,
    pub srgb: bool,
    pub is_normal_map: bool,
    pub has_alpha: bool,
    pub format: String,
    pub original_bytes: usize,
    pub ktx2_bytes: usize,
    pub gpu_bytes: usize,
}

/// Per-image report for an embedded `.glb` image left unchanged.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct GlbSkippedImageReport {
    pub image_index: usize,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub reason: String,
    pub detail: String,
}

/// Complete report and optional repacked `.glb` payload returned by [`repack_glb_textures`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlbRepackOutcome {
    /// Repacked binary `.glb` bytes when at least one embedded image was replaced,
    /// or `None` when no images were modified (clean no-op).
    pub repacked_glb: Option<Vec<u8>>,
    pub images_scanned: usize,
    pub images_compressed: usize,
    pub images_skipped: usize,
    pub original_glb_bytes: usize,
    pub repacked_glb_bytes: usize,
    pub compressed: Vec<GlbCompressedImageReport>,
    pub skipped: Vec<GlbSkippedImageReport>,
}

struct ParsedGlb<'a> {
    doc: Value,
    bin_chunk: Option<&'a [u8]>,
    extra_chunks: Vec<(u32, &'a [u8])>,
}

#[derive(Clone, Copy, Debug, Default)]
struct ImageRoleUsage {
    used_as_srgb: bool,
    used_as_normal: bool,
    used_as_other_linear: bool,
}

impl ImageRoleUsage {
    fn used_as_linear(self) -> bool {
        self.used_as_normal || self.used_as_other_linear
    }
}

struct ReplacedImage {
    orig_buffer_view: usize,
    ktx2_bytes: Vec<u8>,
}

/// Repack embedded PNG/JPEG textures inside a binary glTF 2.0 (`.glb`) asset into
/// embedded `image/ktx2` payloads using a caller-supplied encoder callback.
///
/// Preserves all non-replaced `bufferViews` (meshes, indices, skin weights, inverse
/// bind matrices, animation keyframes, morph targets, and skipped images) at 4-byte
/// aligned offsets, and validates any emitted `.glb` via [`CharacterAsset::parse`].
pub fn repack_glb_textures<F>(
    glb_bytes: &[u8],
    options: &GlbRepackOptions,
    mut encoder: F,
) -> Result<GlbRepackOutcome, String>
where
    F: FnMut(&GlbImageInput<'_>) -> Result<Option<GlbEncodedImage>, String>,
{
    let original_glb_bytes = glb_bytes.len();
    let parsed = parse_glb_container(glb_bytes)?;

    let images_len = parsed
        .doc
        .get("images")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);

    if images_len == 0 {
        return Ok(GlbRepackOutcome {
            repacked_glb: None,
            images_scanned: 0,
            images_compressed: 0,
            images_skipped: 0,
            original_glb_bytes,
            repacked_glb_bytes: original_glb_bytes,
            compressed: Vec::new(),
            skipped: Vec::new(),
        });
    }

    let buffer_views = parse_buffer_view_slices(&parsed.doc, parsed.bin_chunk)?;
    let role_usage = classify_image_roles(&parsed.doc, images_len);

    let mut compressed_reports = Vec::new();
    let mut skipped_reports = Vec::new();
    let mut replacements: BTreeMap<usize, ReplacedImage> = BTreeMap::new();

    let images_array = parsed
        .doc
        .get("images")
        .and_then(Value::as_array)
        .expect("images_len > 0 guarantees images array");

    for (image_index, image_val) in images_array.iter().enumerate() {
        let Some(image_obj) = image_val.as_object() else {
            return Err(format!("GLB /images/{image_index} must be a JSON object"));
        };

        if image_obj.contains_key("uri") {
            skipped_reports.push(GlbSkippedImageReport {
                image_index,
                width: None,
                height: None,
                reason: "external_uri".to_owned(),
                detail: "Image uses a URI rather than an embedded bufferView".to_owned(),
            });
            continue;
        }

        let Some(bv_u64) = image_obj.get("bufferView").and_then(Value::as_u64) else {
            skipped_reports.push(GlbSkippedImageReport {
                image_index,
                width: None,
                height: None,
                reason: "missing_buffer_view".to_owned(),
                detail: "Image has no bufferView index".to_owned(),
            });
            continue;
        };
        let bv_index = usize::try_from(bv_u64)
            .map_err(|_| format!("GLB /images/{image_index}/bufferView overflows usize"))?;
        let bv_info = buffer_views.get(bv_index).ok_or_else(|| {
            format!(
                "GLB /images/{image_index}/bufferView ({bv_index}) is out of bounds (bufferViews len = {})",
                buffer_views.len()
            )
        })?;
        if bv_info.buffer != 0 {
            skipped_reports.push(GlbSkippedImageReport {
                image_index,
                width: None,
                height: None,
                reason: "external_buffer".to_owned(),
                detail: format!("Image references non-BIN buffer {}", bv_info.buffer),
            });
            continue;
        }
        let bin = parsed.bin_chunk.ok_or_else(|| {
            format!("GLB /images/{image_index} references BIN bufferView {bv_index}, but BIN chunk is missing")
        })?;
        let raw_bytes = &bin[bv_info.offset..bv_info.offset + bv_info.length];

        let mime_type = image_obj.get("mimeType").and_then(Value::as_str);
        if mime_type == Some("image/ktx2") || raw_bytes.starts_with(&KTX2_IDENTIFIER) {
            skipped_reports.push(GlbSkippedImageReport {
                image_index,
                width: None,
                height: None,
                reason: "already_ktx2".to_owned(),
                detail: "Embedded image is already encoded as KTX2".to_owned(),
            });
            continue;
        }

        let is_png_or_jpeg = matches!(mime_type, Some("image/png" | "image/jpeg"))
            || raw_bytes.starts_with(&PNG_MAGIC)
            || raw_bytes.starts_with(&JPEG_MAGIC);
        if !is_png_or_jpeg {
            skipped_reports.push(GlbSkippedImageReport {
                image_index,
                width: None,
                height: None,
                reason: "unsupported_format".to_owned(),
                detail: format!(
                    "Embedded image is not PNG or JPEG (mimeType={})",
                    mime_type.unwrap_or("<none>")
                ),
            });
            continue;
        }

        let usage = role_usage[image_index];
        if usage.used_as_srgb && usage.used_as_linear() {
            skipped_reports.push(GlbSkippedImageReport {
                image_index,
                width: None,
                height: None,
                reason: "mixed_color_space".to_owned(),
                detail: "Image is referenced by both sRGB color and linear data material slots"
                    .to_owned(),
            });
            continue;
        }
        if !usage.used_as_srgb && !usage.used_as_linear() {
            skipped_reports.push(GlbSkippedImageReport {
                image_index,
                width: None,
                height: None,
                reason: "unreferenced_image".to_owned(),
                detail: "Image is not referenced by any material texture slot".to_owned(),
            });
            continue;
        }

        let srgb = usage.used_as_srgb;
        let is_normal_map = usage.used_as_normal && !usage.used_as_other_linear;

        let decoded = match decode_texture_rgba(raw_bytes) {
            Ok(decoded) => decoded,
            Err(diagnostics) => {
                let detail = diagnostics
                    .first()
                    .map(|d| d.message.clone())
                    .unwrap_or_else(|| "Failed to decode embedded PNG/JPEG image".to_owned());
                skipped_reports.push(GlbSkippedImageReport {
                    image_index,
                    width: None,
                    height: None,
                    reason: "decode_error".to_owned(),
                    detail,
                });
                continue;
            }
        };

        let max_dim = decoded.width.max(decoded.height);
        if max_dim <= options.min_dim_threshold {
            skipped_reports.push(GlbSkippedImageReport {
                image_index,
                width: Some(decoded.width),
                height: Some(decoded.height),
                reason: "below_size_threshold".to_owned(),
                detail: format!(
                    "Image {}x{} max dimension ({max_dim}px) is <= {}px threshold",
                    decoded.width, decoded.height, options.min_dim_threshold
                ),
            });
            continue;
        }

        let has_alpha = decoded.rgba.as_chunks::<4>().0.iter().any(|px| px[3] < 255);
        let input = GlbImageInput {
            image_index,
            width: decoded.width,
            height: decoded.height,
            rgba: &decoded.rgba,
            srgb,
            is_normal_map,
            has_alpha,
            original_bytes: raw_bytes.len(),
        };

        let encoded = match encoder(&input)? {
            Some(encoded) => encoded,
            None => {
                skipped_reports.push(GlbSkippedImageReport {
                    image_index,
                    width: Some(decoded.width),
                    height: Some(decoded.height),
                    reason: "encoder_skipped".to_owned(),
                    detail: "Encoder callback declined to compress this image".to_owned(),
                });
                continue;
            }
        };

        let ktx2 = parse_ktx2(&encoded.ktx2_bytes).map_err(|err| {
            format!("Encoder produced invalid KTX2 for GLB image {image_index}: {err}")
        })?;
        if ktx2.format.is_srgb() != srgb {
            return Err(format!(
                "Encoder color space mismatch for GLB image {image_index}: expected srgb={srgb}, got {:?}",
                ktx2.format
            ));
        }

        compressed_reports.push(GlbCompressedImageReport {
            image_index,
            width: ktx2.width,
            height: ktx2.height,
            mip_levels: ktx2.levels.len(),
            srgb,
            is_normal_map,
            has_alpha,
            format: encoded.format_label,
            original_bytes: raw_bytes.len(),
            ktx2_bytes: encoded.ktx2_bytes.len(),
            gpu_bytes: ktx2.gpu_bytes(),
        });

        replacements.insert(
            image_index,
            ReplacedImage {
                orig_buffer_view: bv_index,
                ktx2_bytes: encoded.ktx2_bytes,
            },
        );
    }

    if replacements.is_empty() {
        return Ok(GlbRepackOutcome {
            repacked_glb: None,
            images_scanned: images_len,
            images_compressed: 0,
            images_skipped: skipped_reports.len(),
            original_glb_bytes,
            repacked_glb_bytes: original_glb_bytes,
            compressed: compressed_reports,
            skipped: skipped_reports,
        });
    }

    let orig_bin = parsed
        .bin_chunk
        .ok_or_else(|| "GLB BIN chunk missing during repack".to_owned())?;
    let repacked_doc_and_bin = rebuild_glb_document_and_bin(
        parsed.doc,
        orig_bin,
        &buffer_views,
        &replacements,
        options.emit_khr_texture_basisu,
    )?;

    let repacked_glb = assemble_glb(
        &repacked_doc_and_bin.doc,
        &repacked_doc_and_bin.bin,
        &parsed.extra_chunks,
    )?;

    validate_repacked_glb(
        &repacked_glb,
        &repacked_doc_and_bin.doc,
        &repacked_doc_and_bin.bin,
        &parsed.extra_chunks,
        options.emit_khr_texture_basisu,
    )?;

    let repacked_glb_bytes = repacked_glb.len();
    Ok(GlbRepackOutcome {
        repacked_glb: Some(repacked_glb),
        images_scanned: images_len,
        images_compressed: compressed_reports.len(),
        images_skipped: skipped_reports.len(),
        original_glb_bytes,
        repacked_glb_bytes,
        compressed: compressed_reports,
        skipped: skipped_reports,
    })
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| format!("Unexpected EOF reading u32 at offset {offset}"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn parse_glb_container(bytes: &[u8]) -> Result<ParsedGlb<'_>, String> {
    if bytes.len() > MAX_GLB_BYTES {
        return Err(format!(
            "GLB size {} exceeds maximum allowed size {MAX_GLB_BYTES}",
            bytes.len()
        ));
    }
    if bytes.len() < GLB_HEADER_BYTES + GLB_CHUNK_HEADER_BYTES {
        return Err(format!(
            "GLB is truncated ({} bytes; minimum is {} bytes)",
            bytes.len(),
            GLB_HEADER_BYTES + GLB_CHUNK_HEADER_BYTES
        ));
    }

    let magic = read_u32_le(bytes, 0)?;
    if magic != GLB_MAGIC {
        return Err(format!(
            "Invalid GLB magic 0x{magic:08X} (expected 0x{GLB_MAGIC:08X} \"glTF\")"
        ));
    }
    let version = read_u32_le(bytes, 4)?;
    if version != GLB_VERSION {
        return Err(format!(
            "Unsupported GLB version {version} (expected version {GLB_VERSION})"
        ));
    }
    let declared_len = read_u32_le(bytes, 8)? as usize;
    if declared_len != bytes.len() {
        return Err(format!(
            "GLB declared length ({declared_len}) does not match actual byte length ({})",
            bytes.len()
        ));
    }

    let json_len = read_u32_le(bytes, 12)? as usize;
    let json_type = read_u32_le(bytes, 16)?;
    if json_type != GLB_CHUNK_TYPE_JSON {
        return Err(format!(
            "First GLB chunk must be JSON (0x{GLB_CHUNK_TYPE_JSON:08X}), found 0x{json_type:08X}"
        ));
    }
    if json_len == 0 || json_len > MAX_JSON_BYTES {
        return Err(format!(
            "GLB JSON chunk length {json_len} is out of valid range 1..={MAX_JSON_BYTES}"
        ));
    }
    let json_start = GLB_HEADER_BYTES + GLB_CHUNK_HEADER_BYTES;
    let json_end = json_start
        .checked_add(json_len)
        .filter(|&end| end <= bytes.len())
        .ok_or_else(|| {
            format!(
                "GLB JSON chunk ({json_len} bytes at offset {json_start}) exceeds total length {}",
                bytes.len()
            )
        })?;

    let doc: Value = serde_json::from_slice(&bytes[json_start..json_end])
        .map_err(|err| format!("GLB JSON chunk is not valid JSON: {err}"))?;
    if !doc.is_object() {
        return Err("GLB JSON root must be a JSON object".to_owned());
    }

    let mut cursor = json_end;
    let mut bin_chunk: Option<&[u8]> = None;
    let mut extra_chunks: Vec<(u32, &[u8])> = Vec::new();

    while cursor < bytes.len() {
        if bytes.len() - cursor < GLB_CHUNK_HEADER_BYTES {
            return Err(format!(
                "Truncated GLB chunk header at offset {cursor} ({} trailing bytes)",
                bytes.len() - cursor
            ));
        }
        let chunk_len = read_u32_le(bytes, cursor)? as usize;
        let chunk_type = read_u32_le(bytes, cursor + 4)?;
        let data_start = cursor + GLB_CHUNK_HEADER_BYTES;
        let data_end = data_start
            .checked_add(chunk_len)
            .filter(|&end| end <= bytes.len())
            .ok_or_else(|| {
                format!(
                    "GLB chunk 0x{chunk_type:08X} ({chunk_len} bytes at offset {data_start}) exceeds total length {}",
                    bytes.len()
                )
            })?;
        let chunk_data = &bytes[data_start..data_end];
        if chunk_type == GLB_CHUNK_TYPE_BIN {
            if bin_chunk.is_some() {
                return Err("GLB contains duplicate BIN chunks".to_owned());
            }
            bin_chunk = Some(chunk_data);
        } else {
            extra_chunks.push((chunk_type, chunk_data));
        }
        cursor = data_end;
    }

    if let Some(buffers) = doc.get("buffers").and_then(Value::as_array)
        && let Some(first_buf) = buffers.first()
        && first_buf.get("uri").is_none()
        && let Some(declared_buf_len) = first_buf.get("byteLength").and_then(Value::as_u64)
    {
        let declared_buf_len = usize::try_from(declared_buf_len)
            .map_err(|_| "GLB /buffers/0/byteLength overflows usize".to_owned())?;
        let actual_bin_len = bin_chunk.map_or(0, <[u8]>::len);
        if declared_buf_len > actual_bin_len {
            return Err(format!(
                "GLB /buffers/0/byteLength ({declared_buf_len}) exceeds BIN chunk size ({actual_bin_len})"
            ));
        }
    }

    Ok(ParsedGlb {
        doc,
        bin_chunk,
        extra_chunks,
    })
}

#[derive(Clone, Copy, Debug)]
struct BufferViewSpan {
    buffer: usize,
    offset: usize,
    length: usize,
}

fn parse_buffer_view_slices(
    doc: &Value,
    bin_chunk: Option<&[u8]>,
) -> Result<Vec<BufferViewSpan>, String> {
    let Some(views) = doc.get("bufferViews").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let bin_len = bin_chunk.map_or(0, <[u8]>::len);
    let mut spans = Vec::with_capacity(views.len());
    for (idx, view) in views.iter().enumerate() {
        let Some(obj) = view.as_object() else {
            return Err(format!("GLB /bufferViews/{idx} must be a JSON object"));
        };
        let buffer = match obj.get("buffer") {
            Some(v) => usize::try_from(
                v.as_u64()
                    .ok_or_else(|| format!("GLB /bufferViews/{idx}/buffer must be an integer"))?,
            )
            .map_err(|_| format!("GLB /bufferViews/{idx}/buffer overflows usize"))?,
            None => 0,
        };
        let offset =
            match obj.get("byteOffset") {
                Some(v) => usize::try_from(v.as_u64().ok_or_else(|| {
                    format!("GLB /bufferViews/{idx}/byteOffset must be an integer")
                })?)
                .map_err(|_| format!("GLB /bufferViews/{idx}/byteOffset overflows usize"))?,
                None => 0,
            };
        let length = usize::try_from(obj.get("byteLength").and_then(Value::as_u64).ok_or_else(
            || format!("GLB /bufferViews/{idx}/byteLength must be a non-negative integer"),
        )?)
        .map_err(|_| format!("GLB /bufferViews/{idx}/byteLength overflows usize"))?;

        if buffer == 0 {
            let end = offset.checked_add(length).ok_or_else(|| {
                format!("GLB /bufferViews/{idx} byteOffset + byteLength overflows usize")
            })?;
            if end > bin_len {
                return Err(format!(
                    "GLB /bufferViews/{idx} range {offset}..{end} exceeds BIN chunk size {bin_len}"
                ));
            }
        }
        spans.push(BufferViewSpan {
            buffer,
            offset,
            length,
        });
    }
    Ok(spans)
}

fn texture_image_index(texture: &Value) -> Option<usize> {
    let source = texture.get("source").and_then(Value::as_u64).or_else(|| {
        texture
            .get("extensions")
            .and_then(|ext| ext.get(KHR_TEXTURE_BASISU))
            .and_then(|b| b.get("source"))
            .and_then(Value::as_u64)
    })?;
    usize::try_from(source).ok()
}

fn slot_texture_index(parent: &Value, key: &str) -> Option<usize> {
    parent
        .get(key)
        .and_then(|slot| slot.get("index"))
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
}

fn classify_image_roles(doc: &Value, images_len: usize) -> Vec<ImageRoleUsage> {
    let mut usage = vec![ImageRoleUsage::default(); images_len];
    let Some(textures) = doc.get("textures").and_then(Value::as_array) else {
        return usage;
    };
    let Some(materials) = doc.get("materials").and_then(Value::as_array) else {
        return usage;
    };

    let mut mark = |tex_idx: Option<usize>, kind: RoleKind| {
        if let Some(ti) = tex_idx
            && let Some(tex) = textures.get(ti)
            && let Some(img_idx) = texture_image_index(tex)
            && let Some(slot) = usage.get_mut(img_idx)
        {
            match kind {
                RoleKind::Srgb => slot.used_as_srgb = true,
                RoleKind::Normal => slot.used_as_normal = true,
                RoleKind::OtherLinear => slot.used_as_other_linear = true,
            }
        }
    };

    for material in materials {
        if let Some(pbr) = material.get("pbrMetallicRoughness") {
            mark(slot_texture_index(pbr, "baseColorTexture"), RoleKind::Srgb);
            mark(
                slot_texture_index(pbr, "metallicRoughnessTexture"),
                RoleKind::OtherLinear,
            );
        }
        mark(
            slot_texture_index(material, "emissiveTexture"),
            RoleKind::Srgb,
        );
        mark(
            slot_texture_index(material, "normalTexture"),
            RoleKind::Normal,
        );
        mark(
            slot_texture_index(material, "occlusionTexture"),
            RoleKind::OtherLinear,
        );

        if let Some(ext) = material.get("extensions") {
            if let Some(sg) = ext.get("KHR_materials_pbrSpecularGlossiness") {
                mark(slot_texture_index(sg, "diffuseTexture"), RoleKind::Srgb);
                mark(
                    slot_texture_index(sg, "specularGlossinessTexture"),
                    RoleKind::Srgb,
                );
            }
            if let Some(cc) = ext.get("KHR_materials_clearcoat") {
                mark(
                    slot_texture_index(cc, "clearcoatTexture"),
                    RoleKind::OtherLinear,
                );
                mark(
                    slot_texture_index(cc, "clearcoatRoughnessTexture"),
                    RoleKind::OtherLinear,
                );
                mark(
                    slot_texture_index(cc, "clearcoatNormalTexture"),
                    RoleKind::Normal,
                );
            }
            if let Some(sheen) = ext.get("KHR_materials_sheen") {
                mark(
                    slot_texture_index(sheen, "sheenColorTexture"),
                    RoleKind::Srgb,
                );
                mark(
                    slot_texture_index(sheen, "sheenRoughnessTexture"),
                    RoleKind::OtherLinear,
                );
            }
            if let Some(trans) = ext.get("KHR_materials_transmission") {
                mark(
                    slot_texture_index(trans, "transmissionTexture"),
                    RoleKind::OtherLinear,
                );
            }
        }
    }

    usage
}

#[derive(Clone, Copy)]
enum RoleKind {
    Srgb,
    Normal,
    OtherLinear,
}

struct RebuiltGlbParts {
    doc: Value,
    bin: Vec<u8>,
}

fn collect_non_replaced_buffer_views(
    doc: &Value,
    replacements: &BTreeMap<usize, ReplacedImage>,
) -> BTreeSet<usize> {
    let mut kept = BTreeSet::new();

    if let Some(accessors) = doc.get("accessors").and_then(Value::as_array) {
        for accessor in accessors {
            if let Some(bv) = accessor
                .get("bufferView")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
            {
                kept.insert(bv);
            }
            if let Some(sparse) = accessor.get("sparse") {
                if let Some(bv) = sparse
                    .get("indices")
                    .and_then(|i| i.get("bufferView"))
                    .and_then(Value::as_u64)
                    .and_then(|v| usize::try_from(v).ok())
                {
                    kept.insert(bv);
                }
                if let Some(bv) = sparse
                    .get("values")
                    .and_then(|i| i.get("bufferView"))
                    .and_then(Value::as_u64)
                    .and_then(|v| usize::try_from(v).ok())
                {
                    kept.insert(bv);
                }
            }
        }
    }

    if let Some(images) = doc.get("images").and_then(Value::as_array) {
        for (idx, image) in images.iter().enumerate() {
            if !replacements.contains_key(&idx)
                && let Some(bv) = image
                    .get("bufferView")
                    .and_then(Value::as_u64)
                    .and_then(|v| usize::try_from(v).ok())
            {
                kept.insert(bv);
            }
        }
    }

    kept
}

fn rebuild_glb_document_and_bin(
    mut doc: Value,
    orig_bin: &[u8],
    orig_views: &[BufferViewSpan],
    replacements: &BTreeMap<usize, ReplacedImage>,
    emit_khr_texture_basisu: bool,
) -> Result<RebuiltGlbParts, String> {
    let non_replaced_bvs = collect_non_replaced_buffer_views(&doc, replacements);

    // Count how many replaced images point to each original bufferView.
    let mut bv_replacement_owners: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (&img_idx, repl) in replacements {
        bv_replacement_owners
            .entry(repl.orig_buffer_view)
            .or_default()
            .push(img_idx);
    }

    // A bufferView can be overwritten in place for the first replaced image when
    // nothing outside replaced images references it; any additional replaced images
    // sharing that bufferView receive dedicated appended bufferViews.
    let mut in_place_bv_to_img: BTreeMap<usize, usize> = BTreeMap::new();
    let mut append_new_bv_imgs: Vec<usize> = Vec::new();
    for (&bv_idx, owners) in &bv_replacement_owners {
        if !non_replaced_bvs.contains(&bv_idx) {
            if let Some((&first, rest)) = owners.split_first() {
                in_place_bv_to_img.insert(bv_idx, first);
                append_new_bv_imgs.extend(rest.iter().copied());
            }
        } else {
            append_new_bv_imgs.extend(owners.iter().copied());
        }
    }
    append_new_bv_imgs.sort_unstable();

    let mut new_bin = Vec::with_capacity(orig_bin.len());

    let views_array = doc
        .get_mut("bufferViews")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| "GLB missing bufferViews array during repack".to_owned())?;

    for (bv_idx, view_val) in views_array.iter_mut().enumerate() {
        let span = orig_views[bv_idx];
        if span.buffer != 0 {
            continue;
        }
        pad_to_4(&mut new_bin, 0);
        let new_offset = new_bin.len();

        let view_obj = view_val
            .as_object_mut()
            .ok_or_else(|| format!("GLB /bufferViews/{bv_idx} must be a JSON object"))?;

        if let Some(&img_idx) = in_place_bv_to_img.get(&bv_idx) {
            let ktx2 = &replacements[&img_idx].ktx2_bytes;
            new_bin.extend_from_slice(ktx2);
            view_obj.insert("byteOffset".to_owned(), json!(new_offset));
            view_obj.insert("byteLength".to_owned(), json!(ktx2.len()));
            view_obj.remove("byteStride");
        } else {
            let slice = &orig_bin[span.offset..span.offset + span.length];
            new_bin.extend_from_slice(slice);
            view_obj.insert("byteOffset".to_owned(), json!(new_offset));
        }
    }

    // Handle any replaced image whose original bufferView was shared with another
    // image or accessor by appending a fresh dedicated bufferView.
    let mut reassigned_image_bv: BTreeMap<usize, usize> = BTreeMap::new();
    for img_idx in append_new_bv_imgs {
        pad_to_4(&mut new_bin, 0);
        let new_offset = new_bin.len();
        let ktx2 = &replacements[&img_idx].ktx2_bytes;
        new_bin.extend_from_slice(ktx2);
        let new_bv_idx = views_array.len();
        views_array.push(json!({
            "buffer": 0,
            "byteOffset": new_offset,
            "byteLength": ktx2.len(),
        }));
        reassigned_image_bv.insert(img_idx, new_bv_idx);
    }

    pad_to_4(&mut new_bin, 0);

    // Update buffers[0].byteLength to match the rebuilt BIN chunk.
    let buffers_array = doc
        .get_mut("buffers")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| "GLB missing buffers array during repack".to_owned())?;
    let first_buffer = buffers_array
        .first_mut()
        .and_then(Value::as_object_mut)
        .ok_or_else(|| "GLB /buffers/0 must be a JSON object".to_owned())?;
    first_buffer.insert("byteLength".to_owned(), json!(new_bin.len()));

    // Update mimeType (and bufferView if reassigned) on every replaced image.
    let images_array = doc
        .get_mut("images")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| "GLB missing images array during repack".to_owned())?;
    for &img_idx in replacements.keys() {
        let image_obj = images_array
            .get_mut(img_idx)
            .and_then(Value::as_object_mut)
            .ok_or_else(|| format!("GLB /images/{img_idx} must be a JSON object"))?;
        image_obj.insert(
            "mimeType".to_owned(),
            Value::String("image/ktx2".to_owned()),
        );
        if let Some(&new_bv) = reassigned_image_bv.get(&img_idx) {
            image_obj.insert("bufferView".to_owned(), json!(new_bv));
        }
    }

    if emit_khr_texture_basisu {
        add_extension_used(&mut doc, KHR_TEXTURE_BASISU)?;
    }

    Ok(RebuiltGlbParts { doc, bin: new_bin })
}

fn add_extension_used(doc: &mut Value, extension: &str) -> Result<(), String> {
    let root = doc
        .as_object_mut()
        .ok_or_else(|| "GLB JSON root must be an object".to_owned())?;
    match root.get_mut("extensionsUsed") {
        Some(Value::Array(arr)) => {
            if !arr.iter().any(|v| v.as_str() == Some(extension)) {
                arr.push(Value::String(extension.to_owned()));
            }
        }
        Some(_) => {
            return Err("GLB /extensionsUsed must be a JSON array".to_owned());
        }
        None => {
            root.insert(
                "extensionsUsed".to_owned(),
                Value::Array(vec![Value::String(extension.to_owned())]),
            );
        }
    }
    Ok(())
}

fn remove_extension_used(doc: &Value, extension: &str) -> Value {
    let mut cloned = doc.clone();
    if let Some(root) = cloned.as_object_mut() {
        let empty = if let Some(Value::Array(arr)) = root.get_mut("extensionsUsed") {
            arr.retain(|v| v.as_str() != Some(extension));
            arr.is_empty()
        } else {
            false
        };
        if empty {
            root.remove("extensionsUsed");
        }
    }
    cloned
}

fn pad_to_4(buf: &mut Vec<u8>, pad_byte: u8) {
    let rem = buf.len() % 4;
    if rem != 0 {
        buf.resize(buf.len() + (4 - rem), pad_byte);
    }
}

fn assemble_glb(doc: &Value, bin: &[u8], extra_chunks: &[(u32, &[u8])]) -> Result<Vec<u8>, String> {
    let mut json_bytes =
        serde_json::to_vec(doc).map_err(|err| format!("Failed to serialize GLB JSON: {err}"))?;
    pad_to_4(&mut json_bytes, b' ');
    if json_bytes.len() > MAX_JSON_BYTES {
        return Err(format!(
            "Repacked GLB JSON chunk ({} bytes) exceeds maximum {MAX_JSON_BYTES}",
            json_bytes.len()
        ));
    }

    let mut bin_padded_len = bin.len();
    let bin_rem = bin_padded_len % 4;
    if bin_rem != 0 {
        bin_padded_len = bin_padded_len
            .checked_add(4 - bin_rem)
            .ok_or_else(|| "Repacked GLB BIN chunk length overflow".to_owned())?;
    }

    let mut total_len = GLB_HEADER_BYTES
        .checked_add(GLB_CHUNK_HEADER_BYTES)
        .and_then(|n| n.checked_add(json_bytes.len()))
        .and_then(|n| n.checked_add(GLB_CHUNK_HEADER_BYTES))
        .and_then(|n| n.checked_add(bin_padded_len))
        .ok_or_else(|| "Repacked GLB total length overflow".to_owned())?;

    for &(_, data) in extra_chunks {
        let padded = data.len().next_multiple_of(4);
        total_len = total_len
            .checked_add(GLB_CHUNK_HEADER_BYTES)
            .and_then(|n| n.checked_add(padded))
            .ok_or_else(|| "Repacked GLB total length overflow".to_owned())?;
    }

    if total_len > MAX_GLB_BYTES {
        return Err(format!(
            "Repacked GLB size ({total_len} bytes) exceeds maximum {MAX_GLB_BYTES}"
        ));
    }
    let total_len_u32 =
        u32::try_from(total_len).map_err(|_| "Repacked GLB exceeds 4 GiB GLB v2 limit")?;
    let json_len_u32 = u32::try_from(json_bytes.len())
        .map_err(|_| "Repacked GLB JSON chunk exceeds u32 length")?;
    let bin_len_u32 =
        u32::try_from(bin_padded_len).map_err(|_| "Repacked GLB BIN chunk exceeds u32 length")?;

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
    out.extend_from_slice(&GLB_VERSION.to_le_bytes());
    out.extend_from_slice(&total_len_u32.to_le_bytes());

    out.extend_from_slice(&json_len_u32.to_le_bytes());
    out.extend_from_slice(&GLB_CHUNK_TYPE_JSON.to_le_bytes());
    out.extend_from_slice(&json_bytes);

    out.extend_from_slice(&bin_len_u32.to_le_bytes());
    out.extend_from_slice(&GLB_CHUNK_TYPE_BIN.to_le_bytes());
    out.extend_from_slice(bin);
    if bin_rem != 0 {
        out.resize(out.len() + (4 - bin_rem), 0);
    }

    for &(chunk_type, data) in extra_chunks {
        let padded = data.len().next_multiple_of(4);
        let chunk_len_u32 = u32::try_from(padded)
            .map_err(|_| "Repacked GLB extra chunk exceeds u32 length".to_owned())?;
        out.extend_from_slice(&chunk_len_u32.to_le_bytes());
        out.extend_from_slice(&chunk_type.to_le_bytes());
        out.extend_from_slice(data);
        if padded > data.len() {
            out.resize(out.len() + (padded - data.len()), 0);
        }
    }

    debug_assert_eq!(out.len(), total_len);
    Ok(out)
}

fn validate_repacked_glb(
    repacked_glb: &[u8],
    doc: &Value,
    bin: &[u8],
    extra_chunks: &[(u32, &[u8])],
    emit_khr_texture_basisu: bool,
) -> Result<(), String> {
    match CharacterAsset::parse(repacked_glb) {
        Ok(_) => Ok(()),
        Err(diagnostics) => {
            if emit_khr_texture_basisu
                && diagnostics.len() == 1
                && diagnostics[0].code == "unsupported_extension"
                && diagnostics[0].message.contains(KHR_TEXTURE_BASISU)
            {
                let without_ext = remove_extension_used(doc, KHR_TEXTURE_BASISU);
                let validation_glb = assemble_glb(&without_ext, bin, extra_chunks)?;
                CharacterAsset::parse(&validation_glb)
                    .map(|_| ())
                    .map_err(|errs| {
                        format_diagnostics("Repacked GLB failed engine_assets validation", &errs)
                    })
            } else {
                Err(format_diagnostics(
                    "Repacked GLB failed engine_assets validation",
                    &diagnostics,
                ))
            }
        }
    }
}

fn format_diagnostics(prefix: &str, diagnostics: &[engine_assets::Diagnostic]) -> String {
    let summary = diagnostics
        .iter()
        .map(|d| format!("{} ({}): {}", d.code, d.path, d.message))
        .collect::<Vec<_>>()
        .join("; ");
    format!("{prefix}: {summary}")
}

/// Inspect raw GLB JSON root object (useful for unit tests and diagnostics).
pub(crate) fn extract_glb_json(glb_bytes: &[u8]) -> Result<Map<String, Value>, String> {
    let parsed = parse_glb_container(glb_bytes)?;
    match parsed.doc {
        Value::Object(map) => Ok(map),
        _ => Err("GLB JSON root is not an object".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_diff::encode_png_rgba;
    use engine_assets::moldpack::CompressedTextureFormat;
    use engine_assets::texture_encode::encode_bc1_ktx2;

    fn make_noisy_png(width: u32, height: u32, seed: u32, alpha: u8) -> Vec<u8> {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        let mut state = seed.wrapping_mul(0x9E37_79B9) ^ 0xA5A5_5A5A;
        for y in 0..height {
            for x in 0..width {
                // High-entropy deterministic pattern so PNG is larger than BC1 KTX2
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let r = ((state >> 24) as u8).wrapping_add((x & 0xFF) as u8);
                let g = ((state >> 16) as u8).wrapping_add((y & 0xFF) as u8);
                let b = (state >> 8) as u8;
                rgba.extend_from_slice(&[r, g, b, alpha]);
            }
        }
        encode_png_rgba(width, height, &rgba).expect("encode synthetic PNG")
    }

    fn make_normal_map_png(width: u32, height: u32) -> Vec<u8> {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        let mut state = 0x1357_9BDFu32;
        for y in 0..height {
            for x in 0..width {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let nx = 112u8
                    .wrapping_add(((state >> 24) as u8) % 32)
                    .wrapping_add((x % 7) as u8);
                let ny = 112u8
                    .wrapping_add(((state >> 16) as u8) % 32)
                    .wrapping_add((y % 7) as u8);
                let nz = 240u8.saturating_add(((state >> 8) as u8) % 15);
                rgba.extend_from_slice(&[nx, ny, nz, 255]);
            }
        }
        encode_png_rgba(width, height, &rgba).expect("encode normal map PNG")
    }

    struct SyntheticImageSpec<'a> {
        bytes: &'a [u8],
        mime_type: &'a str,
    }

    /// Build a complete, valid glTF 2.0 `.glb` containing a textured triangle mesh
    /// (POSITION, NORMAL, TEXCOORD_0, uint16 indices) plus arbitrary embedded images
    /// and a caller-provided material JSON object.
    fn build_textured_triangle_glb(
        images: &[SyntheticImageSpec<'_>],
        material: Value,
        extensions_used: Option<Value>,
    ) -> Vec<u8> {
        let positions: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let normals: [[f32; 3]; 3] = [[0.0, 0.0, 1.0]; 3];
        let uvs: [[f32; 2]; 3] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        let indices: [u16; 3] = [0, 1, 2];

        let mut bin = Vec::new();
        let mut buffer_views = Vec::new();

        let mut push_view = |data: &[u8]| -> usize {
            pad_to_4(&mut bin, 0);
            let offset = bin.len();
            bin.extend_from_slice(data);
            let idx = buffer_views.len();
            buffer_views.push(json!({
                "buffer": 0,
                "byteOffset": offset,
                "byteLength": data.len(),
            }));
            idx
        };

        let pos_bytes: Vec<u8> = positions
            .iter()
            .flat_map(|p| p.iter().flat_map(|v| v.to_le_bytes()))
            .collect();
        let pos_bv = push_view(&pos_bytes);

        let norm_bytes: Vec<u8> = normals
            .iter()
            .flat_map(|n| n.iter().flat_map(|v| v.to_le_bytes()))
            .collect();
        let norm_bv = push_view(&norm_bytes);

        let uv_bytes: Vec<u8> = uvs
            .iter()
            .flat_map(|u| u.iter().flat_map(|v| v.to_le_bytes()))
            .collect();
        let uv_bv = push_view(&uv_bytes);

        let idx_bytes: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
        let idx_bv = push_view(&idx_bytes);

        let mut images_json = Vec::with_capacity(images.len());
        let mut textures_json = Vec::with_capacity(images.len());
        for (i, img) in images.iter().enumerate() {
            let bv = push_view(img.bytes);
            images_json.push(json!({
                "bufferView": bv,
                "mimeType": img.mime_type,
            }));
            textures_json.push(json!({
                "source": i,
            }));
        }

        pad_to_4(&mut bin, 0);

        let mut doc = json!({
            "asset": { "version": "2.0", "generator": "kiln-glb-repacker-test" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "name": "triangle_node", "mesh": 0 }],
            "meshes": [{
                "name": "triangle_mesh",
                "primitives": [{
                    "attributes": {
                        "POSITION": 0,
                        "NORMAL": 1,
                        "TEXCOORD_0": 2,
                    },
                    "indices": 3,
                    "material": 0,
                    "mode": 4,
                }]
            }],
            "materials": [material],
            "textures": textures_json,
            "images": images_json,
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": buffer_views,
            "accessors": [
                {
                    "bufferView": pos_bv,
                    "componentType": 5126,
                    "count": 3,
                    "type": "VEC3",
                    "min": [0.0, 0.0, 0.0],
                    "max": [1.0, 1.0, 0.0],
                },
                {
                    "bufferView": norm_bv,
                    "componentType": 5126,
                    "count": 3,
                    "type": "VEC3",
                },
                {
                    "bufferView": uv_bv,
                    "componentType": 5126,
                    "count": 3,
                    "type": "VEC2",
                },
                {
                    "bufferView": idx_bv,
                    "componentType": 5123,
                    "count": 3,
                    "type": "SCALAR",
                }
            ]
        });

        if let Some(ext) = extensions_used {
            doc["extensionsUsed"] = ext;
        }

        assemble_glb(&doc, &bin, &[]).expect("assemble test GLB")
    }

    fn bc1_test_encoder(input: &GlbImageInput<'_>) -> Result<Option<GlbEncodedImage>, String> {
        if input.has_alpha || !input.width.is_multiple_of(4) || !input.height.is_multiple_of(4) {
            return Ok(None);
        }
        let ktx2_bytes = encode_bc1_ktx2(input.width, input.height, input.rgba, input.srgb)?;
        let format_label = if input.srgb {
            "bc1_rgb_srgb"
        } else {
            "bc1_rgb_unorm"
        };
        Ok(Some(GlbEncodedImage {
            ktx2_bytes,
            format_label: format_label.to_owned(),
        }))
    }

    #[test]
    fn repacks_srgb_albedo_and_linear_normal_while_skipping_small_icon_and_preserving_mesh() {
        let albedo_png = make_noisy_png(128, 128, 1, 255);
        let normal_png = make_normal_map_png(128, 128);
        let small_emissive_png = make_noisy_png(16, 16, 3, 255);

        let material = json!({
            "name": "hero_mat",
            "pbrMetallicRoughness": {
                "baseColorTexture": { "index": 0 },
                "metallicFactor": 0.1,
                "roughnessFactor": 0.7,
            },
            "normalTexture": { "index": 1 },
            "emissiveTexture": { "index": 2 },
            "emissiveFactor": [1.0, 1.0, 1.0],
        });

        let original_glb = build_textured_triangle_glb(
            &[
                SyntheticImageSpec {
                    bytes: &albedo_png,
                    mime_type: "image/png",
                },
                SyntheticImageSpec {
                    bytes: &normal_png,
                    mime_type: "image/png",
                },
                SyntheticImageSpec {
                    bytes: &small_emissive_png,
                    mime_type: "image/png",
                },
            ],
            material,
            None,
        );

        let before_asset =
            CharacterAsset::parse(&original_glb).expect("original synthetic GLB must parse");
        assert_eq!(before_asset.images.len(), 3);
        assert!(before_asset.compressed_images.is_empty());

        let options = GlbRepackOptions {
            min_dim_threshold: 32,
            emit_khr_texture_basisu: false,
        };
        let outcome =
            repack_glb_textures(&original_glb, &options, bc1_test_encoder).expect("repack GLB");

        assert_eq!(outcome.images_scanned, 3);
        assert_eq!(outcome.images_compressed, 2);
        assert_eq!(outcome.images_skipped, 1);
        assert_eq!(outcome.original_glb_bytes, original_glb.len());
        assert!(
            outcome.repacked_glb_bytes < outcome.original_glb_bytes,
            "expected noisy 128x128 PNGs repacked to BC1 KTX2 to shrink GLB ({} -> {})",
            outcome.original_glb_bytes,
            outcome.repacked_glb_bytes
        );

        // Verify per-image reports
        assert_eq!(outcome.compressed.len(), 2);
        assert_eq!(outcome.compressed[0].image_index, 0);
        assert!(outcome.compressed[0].srgb);
        assert!(!outcome.compressed[0].is_normal_map);
        assert_eq!(outcome.compressed[0].format, "bc1_rgb_srgb");
        assert_eq!(outcome.compressed[0].mip_levels, 8); // 128 -> 1

        assert_eq!(outcome.compressed[1].image_index, 1);
        assert!(!outcome.compressed[1].srgb);
        assert!(outcome.compressed[1].is_normal_map);
        assert_eq!(outcome.compressed[1].format, "bc1_rgb_unorm");
        assert_eq!(outcome.compressed[1].mip_levels, 8);

        assert_eq!(outcome.skipped.len(), 1);
        assert_eq!(outcome.skipped[0].image_index, 2);
        assert_eq!(outcome.skipped[0].reason, "below_size_threshold");
        assert_eq!(outcome.skipped[0].width, Some(16));
        assert_eq!(outcome.skipped[0].height, Some(16));

        let repacked_bytes = outcome
            .repacked_glb
            .as_ref()
            .expect("repacked_glb must be Some");

        // Verify GLB header & JSON metadata
        assert_eq!(&repacked_bytes[0..4], b"glTF");
        assert_eq!(read_u32_le(repacked_bytes, 4).unwrap(), 2);
        assert_eq!(
            read_u32_le(repacked_bytes, 8).unwrap() as usize,
            repacked_bytes.len()
        );
        let json_root = extract_glb_json(repacked_bytes).expect("extract repacked JSON");
        let imgs = json_root["images"].as_array().unwrap();
        assert_eq!(imgs[0]["mimeType"], "image/ktx2");
        assert_eq!(imgs[1]["mimeType"], "image/ktx2");
        assert_eq!(imgs[2]["mimeType"], "image/png");
        assert!(
            json_root.get("extensionsUsed").is_none(),
            "default emit_khr_texture_basisu=false must not emit KHR_texture_basisu"
        );

        // Verify all bufferViews are 4-byte aligned
        for bv in json_root["bufferViews"].as_array().unwrap() {
            let off = bv["byteOffset"].as_u64().unwrap();
            assert_eq!(
                off % 4,
                0,
                "bufferView byteOffset {off} must be 4-byte aligned"
            );
        }

        // Verify repacked GLB loads cleanly through engine_assets with zero diagnostics
        // and preserves exact mesh geometry + both KTX2 textures with exact color spaces!
        let after_asset =
            CharacterAsset::parse(repacked_bytes).expect("repacked GLB must parse cleanly");
        assert!(after_asset.warnings.is_empty());
        assert_eq!(after_asset.primitives.len(), before_asset.primitives.len());
        assert_eq!(
            after_asset.primitives[0].vertices,
            before_asset.primitives[0].vertices
        );
        assert_eq!(
            after_asset.primitives[0].indices,
            before_asset.primitives[0].indices
        );
        assert_eq!(after_asset.compressed_images.len(), 2);
        assert_eq!(after_asset.images.len(), 1);
        assert!(after_asset.images.contains_key(&2));

        assert_eq!(
            after_asset.compressed_images[&0].format,
            CompressedTextureFormat::Bc1RgbaUnormSrgb
        );
        assert!(after_asset.compressed_images[&0].format.is_srgb());
        assert_eq!(
            after_asset.compressed_images[&1].format,
            CompressedTextureFormat::Bc1RgbaUnorm
        );
        assert!(!after_asset.compressed_images[&1].format.is_srgb());

        // Verify determinism: running repack twice produces byte-for-byte identical GLB
        let outcome2 =
            repack_glb_textures(&original_glb, &options, bc1_test_encoder).expect("repack 2");
        assert_eq!(outcome.repacked_glb, outcome2.repacked_glb);
    }

    #[test]
    fn emit_khr_texture_basisu_flag_adds_extension_without_duplicating() {
        let albedo_png = make_noisy_png(64, 64, 11, 255);
        let material = json!({
            "pbrMetallicRoughness": {
                "baseColorTexture": { "index": 0 }
            }
        });

        let glb_without_ext = build_textured_triangle_glb(
            &[SyntheticImageSpec {
                bytes: &albedo_png,
                mime_type: "image/png",
            }],
            material.clone(),
            None,
        );

        let opts = GlbRepackOptions {
            min_dim_threshold: 0,
            emit_khr_texture_basisu: true,
        };
        let out = repack_glb_textures(&glb_without_ext, &opts, bc1_test_encoder)
            .expect("repack with emit_khr_texture_basisu=true");
        let repacked = out.repacked_glb.expect("repacked bytes");
        let root = extract_glb_json(&repacked).unwrap();
        assert_eq!(root["extensionsUsed"], json!(["KHR_texture_basisu"]));

        // Also test when KHR_texture_transform is already present: preserves it and appends KHR_texture_basisu once.
        let glb_with_transform = build_textured_triangle_glb(
            &[SyntheticImageSpec {
                bytes: &albedo_png,
                mime_type: "image/png",
            }],
            material,
            Some(json!(["KHR_texture_transform"])),
        );
        let out2 = repack_glb_textures(&glb_with_transform, &opts, bc1_test_encoder)
            .expect("repack preserving KHR_texture_transform");
        let root2 = extract_glb_json(out2.repacked_glb.as_ref().unwrap()).unwrap();
        assert_eq!(
            root2["extensionsUsed"],
            json!(["KHR_texture_transform", "KHR_texture_basisu"])
        );

        // Ensure add_extension_used never duplicates an existing entry.
        let mut doc = Value::Object(root2);
        add_extension_used(&mut doc, KHR_TEXTURE_BASISU).unwrap();
        assert_eq!(
            doc["extensionsUsed"],
            json!(["KHR_texture_transform", "KHR_texture_basisu"])
        );
    }

    #[test]
    fn mixed_color_space_image_is_skipped_safely_without_error() {
        let shared_png = make_noisy_png(64, 64, 42, 255);
        let material = json!({
            "pbrMetallicRoughness": {
                "baseColorTexture": { "index": 0 },
            },
            "normalTexture": { "index": 0 },
        });
        let glb = build_textured_triangle_glb(
            &[SyntheticImageSpec {
                bytes: &shared_png,
                mime_type: "image/png",
            }],
            material,
            None,
        );

        let options = GlbRepackOptions {
            min_dim_threshold: 0,
            emit_khr_texture_basisu: false,
        };
        let outcome =
            repack_glb_textures(&glb, &options, bc1_test_encoder).expect("mixed role must not err");
        assert!(outcome.repacked_glb.is_none());
        assert_eq!(outcome.images_scanned, 1);
        assert_eq!(outcome.images_compressed, 0);
        assert_eq!(outcome.images_skipped, 1);
        assert_eq!(outcome.skipped[0].reason, "mixed_color_space");
    }

    #[test]
    fn already_ktx2_glb_is_a_clean_noop() {
        let albedo_rgba = vec![200u8; 32 * 32 * 4];
        let normal_rgba = vec![128u8; 32 * 32 * 4];
        let albedo_ktx2 = encode_bc1_ktx2(32, 32, &albedo_rgba, true).unwrap();
        let normal_ktx2 = encode_bc1_ktx2(32, 32, &normal_rgba, false).unwrap();

        let material = json!({
            "pbrMetallicRoughness": {
                "baseColorTexture": { "index": 0 },
            },
            "normalTexture": { "index": 1 },
        });
        let glb = build_textured_triangle_glb(
            &[
                SyntheticImageSpec {
                    bytes: &albedo_ktx2,
                    mime_type: "image/ktx2",
                },
                SyntheticImageSpec {
                    bytes: &normal_ktx2,
                    mime_type: "image/ktx2",
                },
            ],
            material,
            None,
        );

        CharacterAsset::parse(&glb).expect("already-KTX2 GLB parses cleanly");

        let mut callback_calls = 0usize;
        let outcome = repack_glb_textures(
            &glb,
            &GlbRepackOptions {
                min_dim_threshold: 0,
                emit_khr_texture_basisu: false,
            },
            |_| {
                callback_calls += 1;
                unreachable!("encoder callback must not be invoked for already-KTX2 images");
            },
        )
        .expect("already-KTX2 GLB should succeed as no-op");

        assert_eq!(callback_calls, 0);
        assert!(outcome.repacked_glb.is_none());
        assert_eq!(outcome.images_scanned, 2);
        assert_eq!(outcome.images_compressed, 0);
        assert_eq!(outcome.images_skipped, 2);
        assert!(outcome.skipped.iter().all(|s| s.reason == "already_ktx2"));
    }

    #[test]
    fn corrupt_and_truncated_glbs_return_clean_errors_without_panicking() {
        let opts = GlbRepackOptions::default();

        // Empty and truncated headers
        assert!(repack_glb_textures(&[], &opts, bc1_test_encoder).is_err());
        assert!(repack_glb_textures(b"glTF\x02\x00\x00\x00", &opts, bc1_test_encoder).is_err());

        // Bad magic
        let mut bad_magic = vec![0u8; 32];
        bad_magic[0..4].copy_from_slice(b"NOPE");
        assert!(repack_glb_textures(&bad_magic, &opts, bc1_test_encoder).is_err());

        // Unsupported version (v1)
        let mut bad_version = vec![0u8; 24];
        bad_version[0..4].copy_from_slice(b"glTF");
        bad_version[4..8].copy_from_slice(&1u32.to_le_bytes());
        bad_version[8..12].copy_from_slice(&24u32.to_le_bytes());
        assert!(repack_glb_textures(&bad_version, &opts, bc1_test_encoder).is_err());

        // Declared total length mismatch
        let mut bad_len = vec![0u8; 24];
        bad_len[0..4].copy_from_slice(b"glTF");
        bad_len[4..8].copy_from_slice(&2u32.to_le_bytes());
        bad_len[8..12].copy_from_slice(&999u32.to_le_bytes());
        bad_len[12..16].copy_from_slice(&4u32.to_le_bytes());
        bad_len[16..20].copy_from_slice(&GLB_CHUNK_TYPE_JSON.to_le_bytes());
        assert!(repack_glb_textures(&bad_len, &opts, bc1_test_encoder).is_err());

        // Truncated valid GLB at multiple cut points
        let albedo_png = make_noisy_png(32, 32, 7, 255);
        let valid_glb = build_textured_triangle_glb(
            &[SyntheticImageSpec {
                bytes: &albedo_png,
                mime_type: "image/png",
            }],
            json!({ "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } }),
            None,
        );
        for cut in [1, 12, 19, 24, valid_glb.len() / 2, valid_glb.len() - 1] {
            assert!(
                repack_glb_textures(&valid_glb[..cut], &opts, bc1_test_encoder).is_err(),
                "expected error for GLB truncated to {cut} bytes"
            );
        }

        // Out-of-bounds bufferView inside otherwise valid JSON chunk
        let bad_bv_doc = json!({
            "asset": { "version": "2.0" },
            "buffers": [{ "byteLength": 4 }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 9999 }],
            "images": [{ "bufferView": 0, "mimeType": "image/png" }]
        });
        let bad_bv_glb = assemble_glb(&bad_bv_doc, &[0u8; 4], &[]).unwrap();
        let err = repack_glb_textures(&bad_bv_glb, &opts, bc1_test_encoder).unwrap_err();
        assert!(
            err.contains("exceeds BIN chunk size"),
            "unexpected err: {err}"
        );
    }

    #[test]
    fn metallic_roughness_and_occlusion_classify_as_non_normal_linear() {
        let orm_png = make_noisy_png(64, 64, 99, 255);
        let material = json!({
            "pbrMetallicRoughness": {
                "metallicRoughnessTexture": { "index": 0 },
            },
            "occlusionTexture": { "index": 0 },
        });
        let glb = build_textured_triangle_glb(
            &[SyntheticImageSpec {
                bytes: &orm_png,
                mime_type: "image/png",
            }],
            material,
            None,
        );

        let mut observed = None;
        let outcome = repack_glb_textures(
            &glb,
            &GlbRepackOptions {
                min_dim_threshold: 0,
                emit_khr_texture_basisu: false,
            },
            |input| {
                observed = Some((input.srgb, input.is_normal_map, input.has_alpha));
                bc1_test_encoder(input)
            },
        )
        .expect("ORM repack");

        assert_eq!(observed, Some((false, false, false)));
        assert_eq!(outcome.images_compressed, 1);
        let repacked = outcome.repacked_glb.unwrap();
        let parsed = CharacterAsset::parse(&repacked).unwrap();
        assert!(!parsed.compressed_images[&0].format.is_srgb());
    }

    #[test]
    fn preserves_subsequent_non_image_buffer_views_and_handles_alpha_and_unreferenced_images() {
        let opaque_albedo = make_noisy_png(64, 64, 21, 255);
        let alpha_emissive = make_noisy_png(64, 64, 22, 128);
        let unreferenced_png = make_noisy_png(64, 64, 23, 255);

        // Place embedded images BEFORE vertex color data in the BIN chunk so repacking
        // shifts the trailing non-image bufferView and proves exact byte preservation.
        let positions: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]];
        let normals: [[f32; 3]; 3] = [[0.0, 0.0, 1.0]; 3];
        let uvs: [[f32; 2]; 3] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        let colors: [[f32; 4]; 3] = [
            [1.0, 0.25, 0.5, 1.0],
            [0.25, 1.0, 0.5, 1.0],
            [0.25, 0.5, 1.0, 1.0],
        ];
        let indices: [u16; 3] = [0, 1, 2];

        let mut bin = Vec::new();
        let mut views = Vec::new();
        let mut push = |data: &[u8]| -> usize {
            pad_to_4(&mut bin, 0);
            let off = bin.len();
            bin.extend_from_slice(data);
            let idx = views.len();
            views.push(json!({ "buffer": 0, "byteOffset": off, "byteLength": data.len() }));
            idx
        };

        let img0_bv = push(&opaque_albedo);
        let img1_bv = push(&alpha_emissive);
        let img2_bv = push(&unreferenced_png);
        let pos_bv = push(
            &positions
                .iter()
                .flat_map(|p| p.iter().flat_map(|v| v.to_le_bytes()))
                .collect::<Vec<_>>(),
        );
        let norm_bv = push(
            &normals
                .iter()
                .flat_map(|n| n.iter().flat_map(|v| v.to_le_bytes()))
                .collect::<Vec<_>>(),
        );
        let uv_bv = push(
            &uvs.iter()
                .flat_map(|u| u.iter().flat_map(|v| v.to_le_bytes()))
                .collect::<Vec<_>>(),
        );
        let color_bv = push(
            &colors
                .iter()
                .flat_map(|c| c.iter().flat_map(|v| v.to_le_bytes()))
                .collect::<Vec<_>>(),
        );
        let idx_bv = push(
            &indices
                .iter()
                .flat_map(|i| i.to_le_bytes())
                .collect::<Vec<_>>(),
        );
        pad_to_4(&mut bin, 0);

        let doc = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{
                "primitives": [{
                    "attributes": {
                        "POSITION": 0,
                        "NORMAL": 1,
                        "TEXCOORD_0": 2,
                        "COLOR_0": 3,
                    },
                    "indices": 4,
                    "material": 0,
                    "mode": 4,
                }]
            }],
            "materials": [{
                "pbrMetallicRoughness": {
                    "baseColorTexture": { "index": 0 },
                },
                "emissiveTexture": { "index": 1 },
                "emissiveFactor": [1.0, 1.0, 1.0],
            }],
            "textures": [{ "source": 0 }, { "source": 1 }],
            "images": [
                { "bufferView": img0_bv, "mimeType": "image/png" },
                { "bufferView": img1_bv, "mimeType": "image/png" },
                { "bufferView": img2_bv, "mimeType": "image/png" },
            ],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": views,
            "accessors": [
                {
                    "bufferView": pos_bv,
                    "componentType": 5126,
                    "count": 3,
                    "type": "VEC3",
                    "min": [0.0, 0.0, 0.0],
                    "max": [2.0, 2.0, 0.0],
                },
                { "bufferView": norm_bv, "componentType": 5126, "count": 3, "type": "VEC3" },
                { "bufferView": uv_bv, "componentType": 5126, "count": 3, "type": "VEC2" },
                { "bufferView": color_bv, "componentType": 5126, "count": 3, "type": "VEC4" },
                { "bufferView": idx_bv, "componentType": 5123, "count": 3, "type": "SCALAR" },
            ]
        });

        let glb = assemble_glb(&doc, &bin, &[]).unwrap();
        let before = CharacterAsset::parse(&glb).unwrap();

        let mut saw_alpha = false;
        let outcome = repack_glb_textures(
            &glb,
            &GlbRepackOptions {
                min_dim_threshold: 0,
                emit_khr_texture_basisu: false,
            },
            |input| {
                if input.image_index == 1 {
                    saw_alpha = input.has_alpha;
                }
                bc1_test_encoder(input)
            },
        )
        .expect("repack with trailing geometry bufferViews");

        assert!(saw_alpha);
        assert_eq!(outcome.images_scanned, 3);
        assert_eq!(outcome.images_compressed, 1);
        assert_eq!(outcome.images_skipped, 2);
        assert_eq!(outcome.skipped[0].image_index, 1);
        assert_eq!(outcome.skipped[0].reason, "encoder_skipped");
        assert_eq!(outcome.skipped[1].image_index, 2);
        assert_eq!(outcome.skipped[1].reason, "unreferenced_image");

        let repacked = outcome.repacked_glb.unwrap();
        let after = CharacterAsset::parse(&repacked).unwrap();
        assert_eq!(after.primitives[0].vertices, before.primitives[0].vertices);
        assert_eq!(after.primitives[0].indices, before.primitives[0].indices);
        assert_eq!(after.compressed_images.len(), 1);
        assert!(after.compressed_images.contains_key(&0));
        assert_eq!(after.images.len(), 1);
        assert!(after.images.contains_key(&1));
    }

    #[test]
    fn skips_external_uri_and_rejects_mismatched_encoder_color_space() {
        // External URI-only GLB is cleanly skipped as a no-op
        let uri_doc = json!({
            "asset": { "version": "2.0" },
            "images": [{ "uri": "textures/albedo.png" }]
        });
        let uri_glb = assemble_glb(&uri_doc, &[], &[]).unwrap();
        let uri_out = repack_glb_textures(&uri_glb, &GlbRepackOptions::default(), bc1_test_encoder)
            .expect("external URI should skip cleanly");
        assert!(uri_out.repacked_glb.is_none());
        assert_eq!(uri_out.images_skipped, 1);
        assert_eq!(uri_out.skipped[0].reason, "external_uri");

        // Encoder returning wrong color space (linear KTX2 for sRGB baseColor) must error
        let albedo_png = make_noisy_png(32, 32, 55, 255);
        let glb = build_textured_triangle_glb(
            &[SyntheticImageSpec {
                bytes: &albedo_png,
                mime_type: "image/png",
            }],
            json!({ "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } }),
            None,
        );
        let err = repack_glb_textures(
            &glb,
            &GlbRepackOptions {
                min_dim_threshold: 0,
                emit_khr_texture_basisu: false,
            },
            |input| {
                // Intentionally invert srgb flag
                let ktx2_bytes =
                    encode_bc1_ktx2(input.width, input.height, input.rgba, !input.srgb)?;
                Ok(Some(GlbEncodedImage {
                    ktx2_bytes,
                    format_label: "wrong_colorspace".to_owned(),
                }))
            },
        )
        .unwrap_err();
        assert!(
            err.contains("color space mismatch"),
            "unexpected err: {err}"
        );
    }
}
