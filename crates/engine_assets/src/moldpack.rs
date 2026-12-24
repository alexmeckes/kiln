//! Bounded `MOLDPAK1` binary asset loader, HTTP-Range cache `PackSource`,
//! and `#![forbid(unsafe_code)]` KTX2 BC1/BC4/BC5/BC7/ETC2 parser + CPU fallback decoder.
//!
//! All math in this module avoids host `std` float transcendentals so native and
//! `wasm32-unknown-unknown` builds stay deterministic under Kiln's math policy.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub use crate::moldpack_skin::{
    BoneLocalTransform, BoneSocketAttachment, ClipBlendLayer, EvaluatedPose, MoldPackAnimBlender,
    MoldPackBoneSockets, MoldPackPoseEvaluator, ResolvedSocketTransform, slerp_quat,
};
pub use mold_runtime::{
    AlphaMode, BoneCapsule, CapsuleSweepHit, CharacterAnimator, ClearcoatSpec, Clip, ClipEvent,
    ClipEventKind, Frame, Frustum, InstanceBatch, JointLimit, MOLDPAK_FLAG_CLIP_EVENTS,
    MOLDPAK_FLAG_COMPRESSED_TEXTURES, MOLDPAK_FLAG_EXTENDED_MATERIALS, MOLDPAK_FLAG_EXTENDED_SKIN,
    MOLDPAK_FLAG_INDEXED, MOLDPAK_FLAG_WORLD_PHYSICS_NAV, MOLDPAK_HEADER_BYTES, MOLDPAK_MAGIC,
    MOLDPAK_VERSION, MemoryPackSource, MoldPack, MoldPackHeader, MoldPackIndex, NO_NEIGHBOR,
    NavMesh, NavPathScratch, NavPoly, NavPortal, OffMeshLink, PackAsset, PackBone, PackClip,
    PackCollider, PackCompressedTexture, PackEntryRef, PackMaterial, PackMesh, PackMorphTarget,
    PackRagdollCapsule, PackScene, PackSceneInstance, PackSkin, PackSocket, PackSource,
    PackSubMesh, PackTexture, PackTextureFormat, Pose, PoseKey, RayHit, RuntimeError,
    SphereCastHit, StreamedInstance, StreamingDelta, TerrainSample, TerrainSampleRef,
    TextureReference, TrimeshBvh, UvTransform, WorldPhysicsNav, WorldStreamer, WorldStreamerConfig,
    animator_from_moldpack_asset,
};
#[cfg(feature = "native-fs")]
pub use mold_runtime::{
    FilePackSource, inspect_moldpack, inspect_moldpack_index, load_moldpack_asset,
    load_moldpack_scene, read_moldpack, world_streamer_from_moldpack_file,
};

/// Upper bound on an in-memory `.moldpack` archive decoded in one shot.
pub const MAX_MOLDPACK_BYTES: usize = 256 * 1024 * 1024;
/// Default byte budget for cached ranges inside [`RangeCachePackSource`].
pub const DEFAULT_RANGE_CACHE_BUDGET_BYTES: usize = 128 * 1024 * 1024;
/// Upper bound on a single KTX2 texture payload.
pub const MAX_KTX2_BYTES: usize = 32 * 1024 * 1024;
/// Upper bound on KTX2 base texture width or height.
pub const MAX_KTX2_DIMENSION: u32 = 4096;
/// Upper bound on KTX2 mip levels (`log2(4096) + 1 = 13`, capped at 16 for safety).
pub const MAX_KTX2_MIP_LEVELS: usize = 16;

/// Khronos KTX2 12-byte magic identifier (`\xABKTX 20\xBB\r\n\x1A\n`).
pub const KTX2_IDENTIFIER: [u8; 12] = [
    0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A,
];

/// Vulkan format constants supported by `MOLDPAK1` compressed textures.
pub const VK_FORMAT_BC1_RGB_UNORM_BLOCK: u32 = 131;
pub const VK_FORMAT_BC1_RGB_SRGB_BLOCK: u32 = 132;
pub const VK_FORMAT_BC1_RGBA_UNORM_BLOCK: u32 = 133;
pub const VK_FORMAT_BC1_RGBA_SRGB_BLOCK: u32 = 134;
pub const VK_FORMAT_BC4_UNORM_BLOCK: u32 = 139;
pub const VK_FORMAT_BC5_UNORM_BLOCK: u32 = 141;
pub const VK_FORMAT_BC7_UNORM_BLOCK: u32 = 145;
pub const VK_FORMAT_BC7_SRGB_BLOCK: u32 = 146;
pub const VK_FORMAT_ETC2_R8G8B8_UNORM_BLOCK: u32 = 147;
pub const VK_FORMAT_ETC2_R8G8B8_SRGB_BLOCK: u32 = 148;

/// Fully decoded `MOLDPAK1` archive including optional world physics/nav and KTX2 sections.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedMoldPack {
    pub pack: MoldPack,
    pub world: WorldPhysicsNav,
    pub compressed_textures: Vec<PackCompressedTexture>,
}

/// Verify checksum and decode a bounded `MOLDPAK1` byte slice with all extension sections.
pub fn load_moldpack_bytes(bytes: &[u8]) -> Result<LoadedMoldPack, String> {
    if bytes.len() > MAX_MOLDPACK_BYTES {
        return Err(format!(
            "MOLDPAK1 archive ({} bytes) exceeds {} byte limit",
            bytes.len(),
            MAX_MOLDPACK_BYTES
        ));
    }
    let (pack, world, compressed_textures) =
        MoldPack::from_bytes_with_extensions(bytes).map_err(|e| e.to_string())?;
    Ok(LoadedMoldPack {
        pack,
        world,
        compressed_textures,
    })
}

/// Inspect a `MOLDPAK1` header from the first 32 bytes.
pub fn inspect_header_bytes(header_bytes: &[u8]) -> Result<MoldPackHeader, String> {
    MoldPack::inspect_header(header_bytes).map_err(|e| e.to_string())
}

/// Read only the `MOLDPAK1` directory index from any [`PackSource`].
pub fn inspect_index_from_source<S: PackSource + ?Sized>(
    source: &mut S,
) -> Result<MoldPackIndex, String> {
    MoldPack::inspect_index_from_source(source).map_err(|e| e.to_string())
}

/// Lazily decode only the `WorldPhysicsNav` trailing section from a [`PackSource`].
pub fn load_world_data_from_source<S: PackSource + ?Sized>(
    source: &mut S,
) -> Result<WorldPhysicsNav, String> {
    MoldPack::load_world_data_from_source(source).map_err(|e| e.to_string())
}

/// Lazily decode only the `PackCompressedTexture` trailing section from a [`PackSource`].
pub fn load_compressed_textures_from_source<S: PackSource + ?Sized>(
    source: &mut S,
) -> Result<Vec<PackCompressedTexture>, String> {
    MoldPack::load_compressed_textures_from_source(source).map_err(|e| e.to_string())
}

/// Half-open byte range `[offset, offset + len)` within a `MOLDPAK1` archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ByteRange {
    pub offset: u64,
    pub len: usize,
}

impl ByteRange {
    /// Inclusive end byte offset for HTTP `Range: bytes=start-end` headers, or `None` if empty.
    pub fn http_inclusive_end(self) -> Option<u64> {
        if self.len == 0 {
            return None;
        }
        self.offset.checked_add((self.len - 1) as u64)
    }
}

/// In-memory byte-range cache implementing [`PackSource`] for async HTTP `Range` hosts.
///
/// Web/async callers fetch exact byte ranges (planned via [`plan_asset_ranges`] or
/// [`plan_scene_ranges`]), insert them via [`Self::insert_range`], and then pass this source
/// into synchronous `mold_runtime` loaders or [`WorldStreamer`].
#[derive(Clone, Debug)]
pub struct RangeCachePackSource {
    total_len: u64,
    max_cached_bytes: usize,
    cached_bytes: usize,
    bytes_read: u64,
    /// Disjoint, sorted byte spans keyed by start offset.
    spans: BTreeMap<u64, Vec<u8>>,
}

impl RangeCachePackSource {
    /// Create a range cache for an archive of `total_len` bytes with the default 128 MiB budget.
    pub fn new(total_len: u64) -> Self {
        Self::with_budget(total_len, DEFAULT_RANGE_CACHE_BUDGET_BYTES)
    }

    /// Create a range cache with an explicit maximum resident byte budget.
    pub fn with_budget(total_len: u64, max_cached_bytes: usize) -> Self {
        Self {
            total_len,
            max_cached_bytes,
            cached_bytes: 0,
            bytes_read: 0,
            spans: BTreeMap::new(),
        }
    }

    /// Total cached payload bytes across all stored spans.
    pub fn cached_bytes(&self) -> usize {
        self.cached_bytes
    }

    /// Maximum cached byte budget configured for this source.
    pub fn max_cached_bytes(&self) -> usize {
        self.max_cached_bytes
    }

    /// Number of coalesced disjoint spans currently stored.
    pub fn span_count(&self) -> usize {
        self.spans.len()
    }

    /// Insert a fetched byte span at `offset`, coalescing overlapping or adjacent spans.
    pub fn insert_range(&mut self, offset: u64, data: Vec<u8>) -> Result<(), String> {
        if data.is_empty() {
            return Ok(());
        }
        let end = offset
            .checked_add(data.len() as u64)
            .ok_or_else(|| "RangeCachePackSource offset + len overflow".to_owned())?;
        if end > self.total_len {
            return Err(format!(
                "RangeCachePackSource span {offset}..{end} exceeds total length {}",
                self.total_len
            ));
        }

        // Collect all existing spans that overlap or touch `[offset, end]`.
        let mut merge_start = offset;
        let mut merge_end = end;
        let mut keys_to_merge = Vec::new();

        for (&span_start, span_bytes) in &self.spans {
            let span_end = span_start + span_bytes.len() as u64;
            if span_end < offset {
                continue;
            }
            if span_start > end {
                break;
            }
            merge_start = merge_start.min(span_start);
            merge_end = merge_end.max(span_end);
            keys_to_merge.push(span_start);
        }

        let merged_len = usize::try_from(merge_end - merge_start)
            .map_err(|_| "RangeCachePackSource merged span exceeds usize".to_owned())?;
        let removed_bytes: usize = keys_to_merge.iter().map(|k| self.spans[k].len()).sum();
        let next_cached = self
            .cached_bytes
            .saturating_sub(removed_bytes)
            .checked_add(merged_len)
            .ok_or_else(|| "RangeCachePackSource cached byte counter overflow".to_owned())?;
        if next_cached > self.max_cached_bytes {
            return Err(format!(
                "RangeCachePackSource cache ({next_cached} bytes) exceeds budget ({} bytes)",
                self.max_cached_bytes
            ));
        }

        let mut merged = vec![0u8; merged_len];
        for key in keys_to_merge {
            if let Some(existing) = self.spans.remove(&key) {
                let rel = (key - merge_start) as usize;
                merged[rel..rel + existing.len()].copy_from_slice(&existing);
            }
        }
        let rel_new = (offset - merge_start) as usize;
        merged[rel_new..rel_new + data.len()].copy_from_slice(&data);

        self.spans.insert(merge_start, merged);
        self.cached_bytes = next_cached;
        Ok(())
    }

    /// Returns `true` when the entire `[offset, offset + len)` range is cached locally.
    pub fn has_range(&self, offset: u64, len: usize) -> bool {
        if len == 0 {
            return offset <= self.total_len;
        }
        let Some(end) = offset.checked_add(len as u64) else {
            return false;
        };
        if end > self.total_len {
            return false;
        }
        let Some((&span_start, span_bytes)) = self.spans.range(..=offset).next_back() else {
            return false;
        };
        let span_end = span_start + span_bytes.len() as u64;
        span_end >= end
    }

    /// Evict cached bytes overlapping `[offset, offset + len)` to reclaim budget.
    pub fn evict_range(&mut self, offset: u64, len: usize) {
        if len == 0 {
            return;
        }
        let end = offset.saturating_add(len as u64);
        let keys: Vec<u64> = self
            .spans
            .iter()
            .filter_map(|(&start, bytes)| {
                let span_end = start + bytes.len() as u64;
                if span_end > offset && start < end {
                    Some(start)
                } else {
                    None
                }
            })
            .collect();
        for key in keys {
            if let Some(span) = self.spans.remove(&key) {
                self.cached_bytes = self.cached_bytes.saturating_sub(span.len());
                let span_end = key + span.len() as u64;
                if key < offset {
                    let prefix_len = (offset - key) as usize;
                    let prefix = span[..prefix_len].to_vec();
                    self.cached_bytes += prefix.len();
                    self.spans.insert(key, prefix);
                }
                if span_end > end {
                    let suffix_off = (end - key) as usize;
                    let suffix = span[suffix_off..].to_vec();
                    self.cached_bytes += suffix.len();
                    self.spans.insert(end, suffix);
                }
            }
        }
    }
}

impl PackSource for RangeCachePackSource {
    fn total_len(&self) -> u64 {
        self.total_len
    }

    fn read_range(&mut self, offset: u64, len: usize) -> Result<Vec<u8>, RuntimeError> {
        let len_u64 = len as u64;
        let end = offset
            .checked_add(len_u64)
            .ok_or_else(|| RuntimeError::Invalid("RangeCachePackSource offset overflow".into()))?;
        if end > self.total_len {
            return Err(RuntimeError::Invalid(format!(
                "RangeCachePackSource read {offset}..{end} exceeds total length {}",
                self.total_len
            )));
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        let Some((&span_start, span_bytes)) = self.spans.range(..=offset).next_back() else {
            return Err(RuntimeError::Invalid(format!(
                "RangeCachePackSource missing cached byte range {offset}..{end}"
            )));
        };
        let span_end = span_start + span_bytes.len() as u64;
        if span_end < end {
            return Err(RuntimeError::Invalid(format!(
                "RangeCachePackSource incomplete cached byte range {offset}..{end}"
            )));
        }
        let rel = (offset - span_start) as usize;
        self.bytes_read = self.bytes_read.saturating_add(len_u64);
        Ok(span_bytes[rel..rel + len].to_vec())
    }

    fn bytes_read(&self) -> Option<u64> {
        Some(self.bytes_read)
    }
}

/// Plan sorted, deduplicated `(offset, len)` byte spans for a batch of named assets in an index.
pub fn plan_asset_ranges(
    index: &MoldPackIndex,
    asset_names: &[&str],
) -> Result<Vec<(u64, usize)>, String> {
    let mut ranges = BTreeSet::new();
    for &name in asset_names {
        let entry = index
            .find_asset(name)
            .ok_or_else(|| format!("MOLDPAK1 asset '{name}' not found in index"))?;
        let len = usize::try_from(entry.byte_len)
            .map_err(|_| format!("MOLDPAK1 asset '{name}' byte length exceeds usize"))?;
        ranges.insert((entry.byte_offset, len));
    }
    Ok(ranges.into_iter().collect())
}

/// Plan only the `(offset, len)` asset spans not yet present in `cache`.
pub fn plan_missing_asset_ranges(
    index: &MoldPackIndex,
    asset_names: &[&str],
    cache: &RangeCachePackSource,
) -> Result<Vec<(u64, usize)>, String> {
    let all = plan_asset_ranges(index, asset_names)?;
    Ok(all
        .into_iter()
        .filter(|&(offset, len)| !cache.has_range(offset, len))
        .collect())
}

/// Plan sorted, deduplicated `(offset, len)` byte spans for a batch of named scenes in an index.
pub fn plan_scene_ranges(
    index: &MoldPackIndex,
    scene_names: &[&str],
) -> Result<Vec<(u64, usize)>, String> {
    let mut ranges = BTreeSet::new();
    for &name in scene_names {
        let entry = index
            .find_scene(name)
            .ok_or_else(|| format!("MOLDPAK1 scene '{name}' not found in index"))?;
        let len = usize::try_from(entry.byte_len)
            .map_err(|_| format!("MOLDPAK1 scene '{name}' byte length exceeds usize"))?;
        ranges.insert((entry.byte_offset, len));
    }
    Ok(ranges.into_iter().collect())
}

/// Default initial HTTP `Range` prefix size for 1-RTT header + directory discovery.
pub const DEFAULT_INDEX_PREFETCH_BYTES: usize = 8192;

/// Plan the initial prefix byte range `[0, min(total_len, prefetch_bytes))` for header + index bootstrap.
pub fn plan_index_prefetch_range(total_len: u64, prefetch_bytes: usize) -> ByteRange {
    let len = total_len.min(prefetch_bytes.max(MOLDPAK_HEADER_BYTES) as u64) as usize;
    ByteRange { offset: 0, len }
}

/// Given an initial prefix starting at byte `0` of an indexed `MOLDPAK1` archive, return the
/// exact remaining directory byte range needed before [`inspect_index_from_source`] can parse
/// without touching payload bytes, or `Ok(None)` if the prefix already covers the full directory.
pub fn plan_directory_range(prefix_bytes: &[u8]) -> Result<Option<ByteRange>, String> {
    if prefix_bytes.len() < MOLDPAK_HEADER_BYTES {
        return Err("Prefix too short for 32-byte MOLDPAK1 header".into());
    }
    let header = inspect_header_bytes(&prefix_bytes[..MOLDPAK_HEADER_BYTES])?;
    if (header.flags & MOLDPAK_FLAG_INDEXED) == 0 {
        return Err("MOLDPAK1 archive is not indexed (missing MOLDPAK_FLAG_INDEXED)".into());
    }
    if prefix_bytes.len() < MOLDPAK_HEADER_BYTES + 8 {
        return Ok(Some(ByteRange {
            offset: prefix_bytes.len() as u64,
            len: DEFAULT_INDEX_PREFETCH_BYTES,
        }));
    }
    let asset_count = read_u32_le(prefix_bytes, MOLDPAK_HEADER_BYTES)?;
    if asset_count == 0 {
        // No assets; scene-only directory starts right after offset 36.
        return Ok(None);
    }
    let first_name_len = read_u32_le(prefix_bytes, MOLDPAK_HEADER_BYTES + 4)? as usize;
    let first_offset_pos = MOLDPAK_HEADER_BYTES
        .checked_add(8)
        .and_then(|p| p.checked_add(first_name_len))
        .ok_or_else(|| "MOLDPAK1 first directory entry offset overflow".to_owned())?;
    let first_offset_end = first_offset_pos
        .checked_add(8)
        .ok_or_else(|| "MOLDPAK1 first directory entry end overflow".to_owned())?;
    if prefix_bytes.len() < first_offset_end {
        return Ok(Some(ByteRange {
            offset: prefix_bytes.len() as u64,
            len: first_offset_end - prefix_bytes.len(),
        }));
    }
    let data_start = read_u64_le(prefix_bytes, first_offset_pos)?;
    if data_start <= prefix_bytes.len() as u64 {
        return Ok(None);
    }
    let remaining = usize::try_from(data_start - prefix_bytes.len() as u64)
        .map_err(|_| "MOLDPAK1 remaining directory exceeds usize".to_owned())?;
    if remaining > 16 * 1024 * 1024 {
        return Err(format!(
            "MOLDPAK1 remaining directory byte length {remaining} exceeds 16 MiB bound"
        ));
    }
    Ok(Some(ByteRange {
        offset: prefix_bytes.len() as u64,
        len: remaining,
    }))
}

/// Block-compressed GPU texture format parsed from a KTX2 container.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompressedTextureFormat {
    Bc1RgbaUnormSrgb,
    Bc1RgbaUnorm,
    Bc4RUnorm,
    Bc5RgUnorm,
    Bc7RgbaUnormSrgb,
    Bc7RgbaUnorm,
    Etc2Rgb8UnormSrgb,
    Etc2Rgb8Unorm,
}

impl CompressedTextureFormat {
    /// Bytes per 4x4 texel block (`8` for BC1/BC4/ETC2, `16` for BC5/BC7).
    pub const fn block_bytes(self) -> u32 {
        match self {
            Self::Bc1RgbaUnormSrgb
            | Self::Bc1RgbaUnorm
            | Self::Bc4RUnorm
            | Self::Etc2Rgb8UnormSrgb
            | Self::Etc2Rgb8Unorm => 8,
            Self::Bc5RgUnorm | Self::Bc7RgbaUnormSrgb | Self::Bc7RgbaUnorm => 16,
        }
    }

    /// `true` when texels are sRGB-encoded color rather than linear data.
    pub const fn is_srgb(self) -> bool {
        matches!(
            self,
            Self::Bc1RgbaUnormSrgb | Self::Bc7RgbaUnormSrgb | Self::Etc2Rgb8UnormSrgb
        )
    }

    /// `true` when the format requires `wgpu::Features::TEXTURE_COMPRESSION_ETC2`.
    pub const fn is_etc2(self) -> bool {
        matches!(self, Self::Etc2Rgb8UnormSrgb | Self::Etc2Rgb8Unorm)
    }

    /// `true` when the format requires `wgpu::Features::TEXTURE_COMPRESSION_BC`.
    pub const fn is_bc(self) -> bool {
        !self.is_etc2()
    }

    /// `true` when the active GPU device advertises native support for this format family.
    pub const fn supported_by_gpu(
        self,
        bc_textures_supported: bool,
        etc2_textures_supported: bool,
    ) -> bool {
        if self.is_etc2() {
            etc2_textures_supported
        } else {
            bc_textures_supported
        }
    }

    /// Corresponding Vulkan format constant.
    pub const fn vk_format(self) -> u32 {
        match self {
            Self::Bc1RgbaUnormSrgb => VK_FORMAT_BC1_RGB_SRGB_BLOCK,
            Self::Bc1RgbaUnorm => VK_FORMAT_BC1_RGB_UNORM_BLOCK,
            Self::Bc4RUnorm => VK_FORMAT_BC4_UNORM_BLOCK,
            Self::Bc5RgUnorm => VK_FORMAT_BC5_UNORM_BLOCK,
            Self::Bc7RgbaUnormSrgb => VK_FORMAT_BC7_SRGB_BLOCK,
            Self::Bc7RgbaUnorm => VK_FORMAT_BC7_UNORM_BLOCK,
            Self::Etc2Rgb8UnormSrgb => VK_FORMAT_ETC2_R8G8B8_SRGB_BLOCK,
            Self::Etc2Rgb8Unorm => VK_FORMAT_ETC2_R8G8B8_UNORM_BLOCK,
        }
    }

    /// Parse a supported Vulkan BC1/BC4/BC5/BC7/ETC2 format code.
    pub fn from_vk_format(vk_format: u32) -> Result<Self, String> {
        match vk_format {
            VK_FORMAT_BC1_RGB_SRGB_BLOCK | VK_FORMAT_BC1_RGBA_SRGB_BLOCK => {
                Ok(Self::Bc1RgbaUnormSrgb)
            }
            VK_FORMAT_BC1_RGB_UNORM_BLOCK | VK_FORMAT_BC1_RGBA_UNORM_BLOCK => {
                Ok(Self::Bc1RgbaUnorm)
            }
            VK_FORMAT_BC4_UNORM_BLOCK => Ok(Self::Bc4RUnorm),
            VK_FORMAT_BC5_UNORM_BLOCK => Ok(Self::Bc5RgUnorm),
            VK_FORMAT_BC7_SRGB_BLOCK => Ok(Self::Bc7RgbaUnormSrgb),
            VK_FORMAT_BC7_UNORM_BLOCK => Ok(Self::Bc7RgbaUnorm),
            VK_FORMAT_ETC2_R8G8B8_SRGB_BLOCK => Ok(Self::Etc2Rgb8UnormSrgb),
            VK_FORMAT_ETC2_R8G8B8_UNORM_BLOCK => Ok(Self::Etc2Rgb8Unorm),
            other => Err(format!("Unsupported KTX2 vkFormat {other}")),
        }
    }
}

/// One parsed block-compressed mip level inside a [`Ktx2Texture`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ktx2MipLevel {
    pub width: u32,
    pub height: u32,
    pub blocks_x: u32,
    pub blocks_y: u32,
    pub bytes_per_row: u32,
    pub data: Vec<u8>,
}

/// Parsed, validated KTX2 container carrying BC1/BC4/BC5/BC7 mip levels (largest to smallest).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ktx2Texture {
    pub format: CompressedTextureFormat,
    pub width: u32,
    pub height: u32,
    pub levels: Vec<Ktx2MipLevel>,
}

impl Ktx2Texture {
    /// Total GPU block-compressed byte footprint across all mip levels.
    pub fn gpu_bytes(&self) -> usize {
        self.levels.iter().map(|level| level.data.len()).sum()
    }

    /// `true` when base dimensions are multiples of 4 as required by WebGPU/wgpu BC textures.
    pub fn is_block_aligned(&self) -> bool {
        self.width.is_multiple_of(4) && self.height.is_multiple_of(4)
    }
}

/// Returns `true` when `bytes` begins with the 12-byte Khronos KTX2 signature.
pub fn is_ktx2(bytes: &[u8]) -> bool {
    bytes.len() >= KTX2_IDENTIFIER.len() && bytes[..KTX2_IDENTIFIER.len()] == KTX2_IDENTIFIER
}

#[inline]
fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| "Truncated KTX2 u32 field".to_owned())?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[inline]
fn read_u64_le(bytes: &[u8], offset: usize) -> Result<u64, String> {
    let slice = bytes
        .get(offset..offset + 8)
        .ok_or_else(|| "Truncated KTX2 u64 field".to_owned())?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

/// Parse a bounded, uncompressed (no supercompression) KTX2 BC1/BC4/BC5/BC7 texture container.
pub fn parse_ktx2(bytes: &[u8]) -> Result<Ktx2Texture, String> {
    if bytes.len() > MAX_KTX2_BYTES {
        return Err(format!(
            "KTX2 payload ({} bytes) exceeds {} byte limit",
            bytes.len(),
            MAX_KTX2_BYTES
        ));
    }
    if bytes.len() < 80 || !is_ktx2(bytes) {
        return Err("Invalid or truncated KTX2 header".into());
    }

    let vk_format = read_u32_le(bytes, 12)?;
    let format = CompressedTextureFormat::from_vk_format(vk_format)?;
    let _type_size = read_u32_le(bytes, 16)?;
    let width = read_u32_le(bytes, 20)?;
    let height = read_u32_le(bytes, 24)?;
    let pixel_depth = read_u32_le(bytes, 28)?;
    let layer_count = read_u32_le(bytes, 32)?;
    let face_count = read_u32_le(bytes, 36)?;
    let level_count = read_u32_le(bytes, 40)?.max(1) as usize;
    let supercompression = read_u32_le(bytes, 44)?;

    if width == 0 || height == 0 || width > MAX_KTX2_DIMENSION || height > MAX_KTX2_DIMENSION {
        return Err(format!(
            "KTX2 dimensions {width}x{height} out of supported 1..={MAX_KTX2_DIMENSION} range"
        ));
    }
    if pixel_depth > 1 || layer_count > 1 || face_count != 1 {
        return Err("Only 2D non-array single-face KTX2 textures are supported".into());
    }
    if supercompression != 0 {
        return Err(format!(
            "Unsupported KTX2 supercompression scheme {supercompression} (expected 0)"
        ));
    }
    if level_count > MAX_KTX2_MIP_LEVELS {
        return Err(format!(
            "KTX2 levelCount {level_count} exceeds maximum {MAX_KTX2_MIP_LEVELS}"
        ));
    }

    let level_index_end = 80usize
        .checked_add(level_count * 24)
        .ok_or_else(|| "KTX2 level index overflow".to_owned())?;
    if bytes.len() < level_index_end {
        return Err("Truncated KTX2 mip level index".into());
    }

    let block_bytes = format.block_bytes();
    let mut levels = Vec::with_capacity(level_count);
    let mut mip_w = width;
    let mut mip_h = height;

    for lvl in 0..level_count {
        let entry_off = 80 + lvl * 24;
        let byte_offset = read_u64_le(bytes, entry_off)?;
        let byte_length = read_u64_le(bytes, entry_off + 8)?;
        let uncompressed_length = read_u64_le(bytes, entry_off + 16)?;
        if byte_length != uncompressed_length {
            return Err(format!(
                "KTX2 level {lvl} compressed length {byte_length} != uncompressed length {uncompressed_length}"
            ));
        }

        let blocks_x = mip_w.div_ceil(4);
        let blocks_y = mip_h.div_ceil(4);
        let bytes_per_row = blocks_x
            .checked_mul(block_bytes)
            .ok_or_else(|| "KTX2 bytes_per_row overflow".to_owned())?;
        let expected_bytes = u64::from(bytes_per_row) * u64::from(blocks_y);
        if byte_length != expected_bytes {
            return Err(format!(
                "KTX2 level {lvl} ({mip_w}x{mip_h}) length {byte_length} != expected {expected_bytes}"
            ));
        }

        let start = usize::try_from(byte_offset)
            .map_err(|_| "KTX2 level offset exceeds usize".to_owned())?;
        let len = usize::try_from(byte_length)
            .map_err(|_| "KTX2 level length exceeds usize".to_owned())?;
        let end = start
            .checked_add(len)
            .ok_or_else(|| "KTX2 level range overflow".to_owned())?;
        let data = bytes
            .get(start..end)
            .ok_or_else(|| format!("KTX2 level {lvl} payload {start}..{end} out of bounds"))?
            .to_vec();

        levels.push(Ktx2MipLevel {
            width: mip_w,
            height: mip_h,
            blocks_x,
            blocks_y,
            bytes_per_row,
            data,
        });

        mip_w = (mip_w / 2).max(1);
        mip_h = (mip_h / 2).max(1);
    }

    Ok(Ktx2Texture {
        format,
        width,
        height,
        levels,
    })
}

#[inline]
fn rgb565_to_rgba8(c: u16) -> [u8; 4] {
    let r5 = ((c >> 11) & 0x1F) as u8;
    let g6 = ((c >> 5) & 0x3F) as u8;
    let b5 = (c & 0x1F) as u8;
    [
        (r5 << 3) | (r5 >> 2),
        (g6 << 2) | (g6 >> 4),
        (b5 << 3) | (b5 >> 2),
        255,
    ]
}

fn decode_bc1_block_rgba(block: &[u8; 8]) -> [[u8; 4]; 16] {
    let c0_raw = u16::from_le_bytes([block[0], block[1]]);
    let c1_raw = u16::from_le_bytes([block[2], block[3]]);
    let c0 = rgb565_to_rgba8(c0_raw);
    let c1 = rgb565_to_rgba8(c1_raw);

    let mut palette = [[0u8; 4]; 4];
    palette[0] = c0;
    palette[1] = c1;
    if c0_raw > c1_raw {
        for ch in 0..3 {
            palette[2][ch] = ((2 * u16::from(c0[ch]) + u16::from(c1[ch]) + 1) / 3) as u8;
            palette[3][ch] = ((u16::from(c0[ch]) + 2 * u16::from(c1[ch]) + 1) / 3) as u8;
        }
        palette[2][3] = 255;
        palette[3][3] = 255;
    } else {
        for ch in 0..3 {
            palette[2][ch] = ((u16::from(c0[ch]) + u16::from(c1[ch])) / 2) as u8;
        }
        palette[2][3] = 255;
        palette[3] = [0, 0, 0, 0];
    }

    let indices = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
    let mut out = [[0u8; 4]; 16];
    for (i, pixel) in out.iter_mut().enumerate() {
        let code = ((indices >> (i * 2)) & 0x3) as usize;
        *pixel = palette[code];
    }
    out
}

fn decode_bc4_block(block: &[u8; 8]) -> [u8; 16] {
    let r0 = block[0];
    let r1 = block[1];
    let mut palette = [0u8; 8];
    palette[0] = r0;
    palette[1] = r1;
    if r0 > r1 {
        for k in 1..=6u16 {
            palette[(k + 1) as usize] =
                (((7 - k) * u16::from(r0) + k * u16::from(r1) + 3) / 7) as u8;
        }
    } else {
        for k in 1..=4u16 {
            palette[(k + 1) as usize] =
                (((5 - k) * u16::from(r0) + k * u16::from(r1) + 2) / 5) as u8;
        }
        palette[6] = 0;
        palette[7] = 255;
    }

    let mut bits = 0u64;
    for (i, &b) in block[2..8].iter().enumerate() {
        bits |= u64::from(b) << (i * 8);
    }
    let mut out = [0u8; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        let code = ((bits >> (i * 3)) & 0x7) as usize;
        *slot = palette[code];
    }
    out
}

/// CPU fallback decoder: BC1 (`8 B / 4x4 block`) -> tightly packed RGBA8 pixels.
pub fn decode_bc1_to_rgba8(width: u32, height: u32, blocks: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("BC1 decode requires nonzero dimensions".into());
    }
    let bx_count = width.div_ceil(4) as usize;
    let by_count = height.div_ceil(4) as usize;
    let expected = bx_count * by_count * 8;
    if blocks.len() != expected {
        return Err(format!(
            "BC1 block buffer length {} != expected {expected} for {width}x{height}",
            blocks.len()
        ));
    }
    let w = width as usize;
    let h = height as usize;
    let mut out = vec![0u8; w * h * 4];
    for by in 0..by_count {
        for bx in 0..bx_count {
            let off = (by * bx_count + bx) * 8;
            let mut blk = [0u8; 8];
            blk.copy_from_slice(&blocks[off..off + 8]);
            let pixels = decode_bc1_block_rgba(&blk);
            for py in 0..4 {
                let dy = by * 4 + py;
                if dy >= h {
                    continue;
                }
                for px in 0..4 {
                    let dx = bx * 4 + px;
                    if dx >= w {
                        continue;
                    }
                    let dst = (dy * w + dx) * 4;
                    out[dst..dst + 4].copy_from_slice(&pixels[py * 4 + px]);
                }
            }
        }
    }
    Ok(out)
}

/// CPU fallback decoder: BC4 (`8 B / 4x4 block`) -> RGBA8 grayscale `[r, r, r, 255]`.
pub fn decode_bc4_to_rgba8(width: u32, height: u32, blocks: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("BC4 decode requires nonzero dimensions".into());
    }
    let bx_count = width.div_ceil(4) as usize;
    let by_count = height.div_ceil(4) as usize;
    let expected = bx_count * by_count * 8;
    if blocks.len() != expected {
        return Err(format!(
            "BC4 block buffer length {} != expected {expected} for {width}x{height}",
            blocks.len()
        ));
    }
    let w = width as usize;
    let h = height as usize;
    let mut out = vec![0u8; w * h * 4];
    for by in 0..by_count {
        for bx in 0..bx_count {
            let off = (by * bx_count + bx) * 8;
            let mut blk = [0u8; 8];
            blk.copy_from_slice(&blocks[off..off + 8]);
            let values = decode_bc4_block(&blk);
            for py in 0..4 {
                let dy = by * 4 + py;
                if dy >= h {
                    continue;
                }
                for px in 0..4 {
                    let dx = bx * 4 + px;
                    if dx >= w {
                        continue;
                    }
                    let v = values[py * 4 + px];
                    let dst = (dy * w + dx) * 4;
                    out[dst..dst + 4].copy_from_slice(&[v, v, v, 255]);
                }
            }
        }
    }
    Ok(out)
}

/// CPU fallback decoder: BC5 (`16 B / 4x4 block`) -> tangent-space normal RGBA8 `[r, g, b, 255]`,
/// reconstructing unit normal `Z = sqrt(max(0, 1 - nx^2 - ny^2))` using `libm::sqrtf`.
pub fn decode_bc5_to_rgba8(width: u32, height: u32, blocks: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("BC5 decode requires nonzero dimensions".into());
    }
    let bx_count = width.div_ceil(4) as usize;
    let by_count = height.div_ceil(4) as usize;
    let expected = bx_count * by_count * 16;
    if blocks.len() != expected {
        return Err(format!(
            "BC5 block buffer length {} != expected {expected} for {width}x{height}",
            blocks.len()
        ));
    }
    let w = width as usize;
    let h = height as usize;
    let mut out = vec![0u8; w * h * 4];
    for by in 0..by_count {
        for bx in 0..bx_count {
            let off = (by * bx_count + bx) * 16;
            let mut blk_r = [0u8; 8];
            let mut blk_g = [0u8; 8];
            blk_r.copy_from_slice(&blocks[off..off + 8]);
            blk_g.copy_from_slice(&blocks[off + 8..off + 16]);
            let reds = decode_bc4_block(&blk_r);
            let greens = decode_bc4_block(&blk_g);
            for py in 0..4 {
                let dy = by * 4 + py;
                if dy >= h {
                    continue;
                }
                for px in 0..4 {
                    let dx = bx * 4 + px;
                    if dx >= w {
                        continue;
                    }
                    let idx = py * 4 + px;
                    let r = reds[idx];
                    let g = greens[idx];
                    let nx = (f32::from(r) / 255.0) * 2.0 - 1.0;
                    let ny = (f32::from(g) / 255.0) * 2.0 - 1.0;
                    let nz = libm::sqrtf((1.0 - nx * nx - ny * ny).max(0.0));
                    let b = ((nz * 0.5 + 0.5) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    let dst = (dy * w + dx) * 4;
                    out[dst..dst + 4].copy_from_slice(&[r, g, b, 255]);
                }
            }
        }
    }
    Ok(out)
}

const BC7_WEIGHTS_2: [u16; 4] = [0, 21, 43, 64];
const BC7_WEIGHTS_3: [u16; 8] = [0, 9, 18, 27, 37, 46, 55, 64];
const BC7_WEIGHTS_4: [u16; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

/// Canonical Khronos / Direct3D11 BC7 2-subset 4x4 partition table (64 partitions).
#[rustfmt::skip]
const BC7_PARTITION_TABLE_2: [u16; 64] = [
    0xCCCC, 0x8888, 0xEEEE, 0xECC8, 0xC880, 0xFEEC, 0xFEC8, 0xEC80,
    0xC800, 0xFFEC, 0xFE80, 0xE800, 0xFFE8, 0xFF00, 0xFFF0, 0xF000,
    0xF710, 0x008E, 0x7100, 0x08CE, 0x008C, 0x7310, 0x3100, 0x8CCE,
    0x088C, 0x3110, 0x6666, 0x366C, 0x17E8, 0x0FF0, 0x718E, 0x399C,
    0xAAAA, 0xF0F0, 0x5A5A, 0x33CC, 0x3C3C, 0x55AA, 0x9696, 0xA55A,
    0x73CE, 0x13C8, 0x324C, 0x3BDC, 0x6996, 0xC33C, 0x9966, 0x0660,
    0x0272, 0x04E4, 0x4E40, 0x2720, 0xC936, 0x936C, 0x39C6, 0x639C,
    0x9336, 0x9CC6, 0x817E, 0xE718, 0xCCF0, 0x0FCC, 0x7744, 0xEE22,
];

/// Canonical Khronos / Direct3D11 BC7 subset-1 anchor index for each 2-subset partition.
#[rustfmt::skip]
const BC7_ANCHOR_INDEX_2: [u8; 64] = [
    15, 15, 15, 15, 15, 15, 15, 15,
    15, 15, 15, 15, 15, 15, 15, 15,
    15,  2,  8,  2,  2,  8,  8, 15,
     2,  8,  2,  2,  8,  8,  2,  2,
    15, 15,  6,  8,  2,  8, 15, 15,
     2,  8,  2,  2,  2, 15, 15,  6,
     6,  2,  6,  8, 15, 15,  2,  2,
    15, 15, 15, 15, 15,  2,  2, 15,
];

struct Bc7BitReader {
    bits: u128,
    pos: u32,
}

impl Bc7BitReader {
    #[inline]
    fn new(block: &[u8; 16]) -> Self {
        Self {
            bits: u128::from_le_bytes(*block),
            pos: 0,
        }
    }

    #[inline]
    fn read(&mut self, count: u32) -> u32 {
        let mask = if count == 32 {
            u32::MAX
        } else {
            (1u32 << count) - 1
        };
        let v = ((self.bits >> self.pos) as u32) & mask;
        self.pos += count;
        v
    }
}

#[inline]
fn bc7_interp(e0: u8, e1: u8, weight: u16) -> u8 {
    (((64 - weight) * u16::from(e0) + weight * u16::from(e1) + 32) >> 6) as u8
}

#[inline]
fn bc7_unquant_bits(val: u8, bits: u32) -> u8 {
    match bits {
        5 => ((val & 0x1F) << 3) | ((val & 0x1F) >> 2),
        6 => ((val & 0x3F) << 2) | ((val & 0x3F) >> 4),
        7 => ((val & 0x7F) << 1) | ((val & 0x7F) >> 6),
        8 => val,
        _ => val,
    }
}

#[inline]
fn bc7_apply_rotation(mut px: [u8; 4], rotation: u32) -> [u8; 4] {
    match rotation {
        1 => px.swap(0, 3),
        2 => px.swap(1, 3),
        3 => px.swap(2, 3),
        _ => {}
    }
    px
}

fn decode_bc7_block_rgba(block: &[u8; 16]) -> [[u8; 4]; 16] {
    let low = block[0];
    if low == 0 {
        // Reserved BC7 block -> transparent black per Khronos Data Format Specification.
        return [[0, 0, 0, 0]; 16];
    }
    let mode = low.trailing_zeros();
    let mut r = Bc7BitReader::new(block);
    let _mode_bits = r.read(mode + 1);

    match mode {
        // Mode 6: 1 subset, 7-bit RGBA + unique P-bits (full 8-bit endpoints), 4-bit indices.
        6 => {
            let mut e0 = [0u8; 4];
            let mut e1 = [0u8; 4];
            for c in 0..4 {
                e0[c] = r.read(7) as u8;
                e1[c] = r.read(7) as u8;
            }
            let p0 = r.read(1) as u8;
            let p1 = r.read(1) as u8;
            let ep0 = [
                (e0[0] << 1) | p0,
                (e0[1] << 1) | p0,
                (e0[2] << 1) | p0,
                (e0[3] << 1) | p0,
            ];
            let ep1 = [
                (e1[0] << 1) | p1,
                (e1[1] << 1) | p1,
                (e1[2] << 1) | p1,
                (e1[3] << 1) | p1,
            ];
            let mut out = [[0u8; 4]; 16];
            for (i, dst) in out.iter_mut().enumerate() {
                let idx = r.read(if i == 0 { 3 } else { 4 }) as usize;
                let w = BC7_WEIGHTS_4[idx];
                *dst = [
                    bc7_interp(ep0[0], ep1[0], w),
                    bc7_interp(ep0[1], ep1[1], w),
                    bc7_interp(ep0[2], ep1[2], w),
                    bc7_interp(ep0[3], ep1[3], w),
                ];
            }
            out
        }
        // Mode 1: 2 subsets, 6-bit RGB + shared P-bits, 3-bit indices.
        1 => {
            let partition = r.read(6) as usize;
            let mut raw = [[0u8; 3]; 4];
            for c in 0..3 {
                for ep in &mut raw {
                    ep[c] = r.read(6) as u8;
                }
            }
            let p0 = r.read(1) as u8;
            let p1 = r.read(1) as u8;
            let p_for = [p0, p0, p1, p1];
            let mut eps = [[0u8; 3]; 4];
            for k in 0..4 {
                for c in 0..3 {
                    eps[k][c] = bc7_unquant_bits((raw[k][c] << 1) | p_for[k], 7);
                }
            }
            let anchor1 = BC7_ANCHOR_INDEX_2[partition] as usize;
            let mask = BC7_PARTITION_TABLE_2[partition];
            let mut out = [[0u8; 4]; 16];
            for (i, dst) in out.iter_mut().enumerate() {
                let idx = r.read(if i == 0 || i == anchor1 { 2 } else { 3 }) as usize;
                let w = BC7_WEIGHTS_3[idx];
                let s = usize::from((mask >> i) & 1);
                let ep0 = eps[s * 2];
                let ep1 = eps[s * 2 + 1];
                *dst = [
                    bc7_interp(ep0[0], ep1[0], w),
                    bc7_interp(ep0[1], ep1[1], w),
                    bc7_interp(ep0[2], ep1[2], w),
                    255,
                ];
            }
            out
        }
        // Mode 3: 2 subsets, 7-bit RGB + unique P-bits, 2-bit indices.
        3 => {
            let partition = r.read(6) as usize;
            let mut raw = [[0u8; 3]; 4];
            for c in 0..3 {
                for ep in &mut raw {
                    ep[c] = r.read(7) as u8;
                }
            }
            let p = [
                r.read(1) as u8,
                r.read(1) as u8,
                r.read(1) as u8,
                r.read(1) as u8,
            ];
            let mut eps = [[0u8; 3]; 4];
            for k in 0..4 {
                for c in 0..3 {
                    eps[k][c] = (raw[k][c] << 1) | p[k];
                }
            }
            let anchor1 = BC7_ANCHOR_INDEX_2[partition] as usize;
            let mask = BC7_PARTITION_TABLE_2[partition];
            let mut out = [[0u8; 4]; 16];
            for (i, dst) in out.iter_mut().enumerate() {
                let idx = r.read(if i == 0 || i == anchor1 { 1 } else { 2 }) as usize;
                let w = BC7_WEIGHTS_2[idx];
                let s = usize::from((mask >> i) & 1);
                let ep0 = eps[s * 2];
                let ep1 = eps[s * 2 + 1];
                *dst = [
                    bc7_interp(ep0[0], ep1[0], w),
                    bc7_interp(ep0[1], ep1[1], w),
                    bc7_interp(ep0[2], ep1[2], w),
                    255,
                ];
            }
            out
        }
        // Mode 4: 1 subset, 2-bit rotation, 1-bit index selection, 5-bit RGB, 6-bit A,
        // 2-bit + 3-bit separate index planes.
        4 => {
            let rotation = r.read(2);
            let idx_mode = r.read(1);
            let mut ep0 = [0u8; 3];
            let mut ep1 = [0u8; 3];
            for (c0, c1) in ep0.iter_mut().zip(&mut ep1) {
                *c0 = bc7_unquant_bits(r.read(5) as u8, 5);
                *c1 = bc7_unquant_bits(r.read(5) as u8, 5);
            }
            let a0 = bc7_unquant_bits(r.read(6) as u8, 6);
            let a1 = bc7_unquant_bits(r.read(6) as u8, 6);
            let mut idx2 = [0usize; 16];
            let mut idx3 = [0usize; 16];
            for (i, slot) in idx2.iter_mut().enumerate() {
                *slot = r.read(if i == 0 { 1 } else { 2 }) as usize;
            }
            for (i, slot) in idx3.iter_mut().enumerate() {
                *slot = r.read(if i == 0 { 2 } else { 3 }) as usize;
            }
            let mut out = [[0u8; 4]; 16];
            for (i, dst) in out.iter_mut().enumerate() {
                let (cw, aw) = if idx_mode == 0 {
                    (BC7_WEIGHTS_2[idx2[i]], BC7_WEIGHTS_3[idx3[i]])
                } else {
                    (BC7_WEIGHTS_3[idx3[i]], BC7_WEIGHTS_2[idx2[i]])
                };
                *dst = bc7_apply_rotation(
                    [
                        bc7_interp(ep0[0], ep1[0], cw),
                        bc7_interp(ep0[1], ep1[1], cw),
                        bc7_interp(ep0[2], ep1[2], cw),
                        bc7_interp(a0, a1, aw),
                    ],
                    rotation,
                );
            }
            out
        }
        // Mode 5: 1 subset, 2-bit rotation, 7-bit RGB, 8-bit A, 2-bit color & 2-bit alpha indices.
        5 => {
            let rotation = r.read(2);
            let mut ep0 = [0u8; 3];
            let mut ep1 = [0u8; 3];
            for (c0, c1) in ep0.iter_mut().zip(&mut ep1) {
                *c0 = bc7_unquant_bits(r.read(7) as u8, 7);
                *c1 = bc7_unquant_bits(r.read(7) as u8, 7);
            }
            let a0 = r.read(8) as u8;
            let a1 = r.read(8) as u8;
            let mut c_idx = [0usize; 16];
            let mut a_idx = [0usize; 16];
            for (i, slot) in c_idx.iter_mut().enumerate() {
                *slot = r.read(if i == 0 { 1 } else { 2 }) as usize;
            }
            for (i, slot) in a_idx.iter_mut().enumerate() {
                *slot = r.read(if i == 0 { 1 } else { 2 }) as usize;
            }
            let mut out = [[0u8; 4]; 16];
            for (i, dst) in out.iter_mut().enumerate() {
                let cw = BC7_WEIGHTS_2[c_idx[i]];
                let aw = BC7_WEIGHTS_2[a_idx[i]];
                *dst = bc7_apply_rotation(
                    [
                        bc7_interp(ep0[0], ep1[0], cw),
                        bc7_interp(ep0[1], ep1[1], cw),
                        bc7_interp(ep0[2], ep1[2], cw),
                        bc7_interp(a0, a1, aw),
                    ],
                    rotation,
                );
            }
            out
        }
        // Mode 7: 2 subsets, 5-bit RGBA + unique P-bits, 2-bit indices.
        7 => {
            let partition = r.read(6) as usize;
            let mut raw = [[0u8; 4]; 4];
            for c in 0..4 {
                for ep in &mut raw {
                    ep[c] = r.read(5) as u8;
                }
            }
            let p = [
                r.read(1) as u8,
                r.read(1) as u8,
                r.read(1) as u8,
                r.read(1) as u8,
            ];
            let mut eps = [[0u8; 4]; 4];
            for k in 0..4 {
                for c in 0..4 {
                    eps[k][c] = bc7_unquant_bits((raw[k][c] << 1) | p[k], 6);
                }
            }
            let anchor1 = BC7_ANCHOR_INDEX_2[partition] as usize;
            let mask = BC7_PARTITION_TABLE_2[partition];
            let mut out = [[0u8; 4]; 16];
            for (i, dst) in out.iter_mut().enumerate() {
                let idx = r.read(if i == 0 || i == anchor1 { 1 } else { 2 }) as usize;
                let w = BC7_WEIGHTS_2[idx];
                let s = usize::from((mask >> i) & 1);
                let ep0 = eps[s * 2];
                let ep1 = eps[s * 2 + 1];
                *dst = [
                    bc7_interp(ep0[0], ep1[0], w),
                    bc7_interp(ep0[1], ep1[1], w),
                    bc7_interp(ep0[2], ep1[2], w),
                    bc7_interp(ep0[3], ep1[3], w),
                ];
            }
            out
        }
        // Modes 0 and 2 (3-subset opaque RGB): unpack all 6 endpoints cleanly and fall back to
        // subset-0 midpoint color so external 3-subset BC7 blocks decode safely without blacking out.
        0 => {
            let _partition = r.read(4);
            let mut raw = [[0u8; 3]; 6];
            for c in 0..3 {
                for ep in &mut raw {
                    ep[c] = r.read(4) as u8;
                }
            }
            let p0 = r.read(1) as u8;
            let p1 = r.read(1) as u8;
            let ep0 = [
                bc7_unquant_bits((raw[0][0] << 1) | p0, 5),
                bc7_unquant_bits((raw[0][1] << 1) | p0, 5),
                bc7_unquant_bits((raw[0][2] << 1) | p0, 5),
            ];
            let ep1 = [
                bc7_unquant_bits((raw[1][0] << 1) | p1, 5),
                bc7_unquant_bits((raw[1][1] << 1) | p1, 5),
                bc7_unquant_bits((raw[1][2] << 1) | p1, 5),
            ];
            [[
                bc7_interp(ep0[0], ep1[0], 32),
                bc7_interp(ep0[1], ep1[1], 32),
                bc7_interp(ep0[2], ep1[2], 32),
                255,
            ]; 16]
        }
        2 => {
            let _partition = r.read(6);
            let mut raw = [[0u8; 3]; 6];
            for c in 0..3 {
                for ep in &mut raw {
                    ep[c] = r.read(5) as u8;
                }
            }
            let ep0 = [
                bc7_unquant_bits(raw[0][0], 5),
                bc7_unquant_bits(raw[0][1], 5),
                bc7_unquant_bits(raw[0][2], 5),
            ];
            let ep1 = [
                bc7_unquant_bits(raw[1][0], 5),
                bc7_unquant_bits(raw[1][1], 5),
                bc7_unquant_bits(raw[1][2], 5),
            ];
            [[
                bc7_interp(ep0[0], ep1[0], 32),
                bc7_interp(ep0[1], ep1[1], 32),
                bc7_interp(ep0[2], ep1[2], 32),
                255,
            ]; 16]
        }
        _ => [[0, 0, 0, 0]; 16],
    }
}

/// CPU fallback decoder: BC7 (`16 B / 4x4 block`) -> tightly packed RGBA8 pixels.
///
/// Decodes Khronos BC7 Modes 1, 3, 4, 5, 6, and 7 bit-accurately (plus safe fallback for Modes
/// 0 and 2 and reserved blocks) using purely integer arithmetic (`#![forbid(unsafe_code)]`).
pub fn decode_bc7_to_rgba8(width: u32, height: u32, blocks: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("BC7 decode requires nonzero dimensions".into());
    }
    let bx_count = width.div_ceil(4) as usize;
    let by_count = height.div_ceil(4) as usize;
    let expected = bx_count * by_count * 16;
    if blocks.len() != expected {
        return Err(format!(
            "BC7 block buffer length {} != expected {expected} for {width}x{height}",
            blocks.len()
        ));
    }
    let w = width as usize;
    let h = height as usize;
    let mut out = vec![0u8; w * h * 4];
    for by in 0..by_count {
        for bx in 0..bx_count {
            let off = (by * bx_count + bx) * 16;
            let mut blk = [0u8; 16];
            blk.copy_from_slice(&blocks[off..off + 16]);
            let pixels = decode_bc7_block_rgba(&blk);
            for py in 0..4 {
                let dy = by * 4 + py;
                if dy >= h {
                    continue;
                }
                for px in 0..4 {
                    let dx = bx * 4 + px;
                    if dx >= w {
                        continue;
                    }
                    let dst = (dy * w + dx) * 4;
                    out[dst..dst + 4].copy_from_slice(&pixels[py * 4 + px]);
                }
            }
        }
    }
    Ok(out)
}

/// Khronos ETC1/ETC2 modifier tables indexed by `[table_idx][selector]` where
/// `selector = (msb << 1) | lsb` (`0 => +small, 1 => +large, 2 => -small, 3 => -large`).
const ETC2_MODIFIER_TABLE: [[i32; 4]; 8] = [
    [2, 8, -2, -8],
    [5, 17, -5, -17],
    [9, 29, -9, -29],
    [13, 42, -13, -42],
    [18, 60, -18, -60],
    [24, 80, -24, -80],
    [33, 106, -33, -106],
    [47, 183, -47, -183],
];

/// Khronos ETC2 T-mode and H-mode distance table.
const ETC2_TH_DISTANCES: [i32; 8] = [3, 6, 11, 16, 23, 32, 41, 64];

#[inline]
fn etc2_sign_extend_3(v: u32) -> i32 {
    let v = (v & 0x7) as i32;
    if v >= 4 { v - 8 } else { v }
}

#[inline]
fn etc2_extend_4_to_8(v: u8) -> u8 {
    let v = v & 0xF;
    (v << 4) | v
}

#[inline]
fn etc2_extend_5_to_8(v: u8) -> u8 {
    let v = v & 0x1F;
    (v << 3) | (v >> 2)
}

#[inline]
fn etc2_extend_6_to_8(v: u8) -> u8 {
    let v = v & 0x3F;
    (v << 2) | (v >> 4)
}

#[inline]
fn etc2_extend_7_to_8(v: u8) -> u8 {
    let v = v & 0x7F;
    (v << 1) | (v >> 6)
}

#[inline]
fn etc2_clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

#[inline]
fn etc2_pixel_selector(lo: u32, x: usize, y: usize) -> usize {
    let col_idx = x * 4 + y;
    let lsb = (lo >> col_idx) & 1;
    let msb = (lo >> (col_idx + 16)) & 1;
    ((msb << 1) | lsb) as usize
}

/// Pure-integer Khronos ETC2 RGB8 block decoder covering all 5 hardware modes:
/// Individual, Differential, T-mode, H-mode, and Planar (alpha = 255).
fn decode_etc2_block_rgba(block: &[u8; 8]) -> [[u8; 4]; 16] {
    let word = u64::from_be_bytes(*block);
    let hi = (word >> 32) as u32;
    let lo = word as u32;
    let diff = (hi >> 1) & 1;

    let mut out = [[0, 0, 0, 255]; 16];

    if diff == 0 {
        // Individual mode (4:4:4 per subblock)
        let c1 = [
            etc2_extend_4_to_8(((hi >> 28) & 0xF) as u8),
            etc2_extend_4_to_8(((hi >> 20) & 0xF) as u8),
            etc2_extend_4_to_8(((hi >> 12) & 0xF) as u8),
        ];
        let c2 = [
            etc2_extend_4_to_8(((hi >> 24) & 0xF) as u8),
            etc2_extend_4_to_8(((hi >> 16) & 0xF) as u8),
            etc2_extend_4_to_8(((hi >> 8) & 0xF) as u8),
        ];
        let t1 = ((hi >> 5) & 0x7) as usize;
        let t2 = ((hi >> 2) & 0x7) as usize;
        let flip = (hi & 1) != 0;
        for y in 0..4usize {
            for x in 0..4usize {
                let sel = etc2_pixel_selector(lo, x, y);
                let in_second = if flip { y >= 2 } else { x >= 2 };
                let (base, tab) = if in_second { (c2, t2) } else { (c1, t1) };
                let m = ETC2_MODIFIER_TABLE[tab][sel];
                out[y * 4 + x] = [
                    etc2_clamp_u8(i32::from(base[0]) + m),
                    etc2_clamp_u8(i32::from(base[1]) + m),
                    etc2_clamp_u8(i32::from(base[2]) + m),
                    255,
                ];
            }
        }
        return out;
    }

    let r1 = ((hi >> 27) & 0x1F) as i32;
    let dr = etc2_sign_extend_3((hi >> 24) & 0x7);
    if !(0..=31).contains(&(r1 + dr)) {
        // T-mode (red overflow)
        let r1a = ((word >> 59) & 0x3) as u8;
        let r1b = ((word >> 56) & 0x3) as u8;
        let c0 = [
            etc2_extend_4_to_8((r1a << 2) | r1b),
            etc2_extend_4_to_8(((word >> 52) & 0xF) as u8),
            etc2_extend_4_to_8(((word >> 48) & 0xF) as u8),
        ];
        let c1 = [
            etc2_extend_4_to_8(((word >> 44) & 0xF) as u8),
            etc2_extend_4_to_8(((word >> 40) & 0xF) as u8),
            etc2_extend_4_to_8(((word >> 36) & 0xF) as u8),
        ];
        let da = ((word >> 34) & 0x3) as usize;
        let db = ((word >> 32) & 0x1) as usize;
        let d = ETC2_TH_DISTANCES[(da << 1) | db];
        let pal = [
            [c0[0], c0[1], c0[2], 255],
            [
                etc2_clamp_u8(i32::from(c1[0]) + d),
                etc2_clamp_u8(i32::from(c1[1]) + d),
                etc2_clamp_u8(i32::from(c1[2]) + d),
                255,
            ],
            [c1[0], c1[1], c1[2], 255],
            [
                etc2_clamp_u8(i32::from(c1[0]) - d),
                etc2_clamp_u8(i32::from(c1[1]) - d),
                etc2_clamp_u8(i32::from(c1[2]) - d),
                255,
            ],
        ];
        for y in 0..4usize {
            for x in 0..4usize {
                out[y * 4 + x] = pal[etc2_pixel_selector(lo, x, y)];
            }
        }
        return out;
    }

    let g1 = ((hi >> 19) & 0x1F) as i32;
    let dg = etc2_sign_extend_3((hi >> 16) & 0x7);
    if !(0..=31).contains(&(g1 + dg)) {
        // H-mode (green overflow)
        let r1_4 = ((word >> 59) & 0xF) as u8;
        let g1a = ((word >> 56) & 0x7) as u8;
        let g1b = ((word >> 52) & 0x1) as u8;
        let g1_4 = (g1a << 1) | g1b;
        let b1a = ((word >> 51) & 0x1) as u8;
        let b1b = ((word >> 47) & 0x7) as u8;
        let b1_4 = (b1a << 3) | b1b;
        let r2_4 = ((word >> 43) & 0xF) as u8;
        let g2_4 = ((word >> 39) & 0xF) as u8;
        let b2_4 = ((word >> 35) & 0xF) as u8;
        let da = ((word >> 34) & 0x1) as usize;
        let db = ((word >> 32) & 0x1) as usize;
        let val1 = (u16::from(r1_4) << 8) | (u16::from(g1_4) << 4) | u16::from(b1_4);
        let val2 = (u16::from(r2_4) << 8) | (u16::from(g2_4) << 4) | u16::from(b2_4);
        let dc = usize::from(val1 >= val2);
        let d = ETC2_TH_DISTANCES[(da << 2) | (db << 1) | dc];

        let c0 = [
            etc2_extend_4_to_8(r1_4),
            etc2_extend_4_to_8(g1_4),
            etc2_extend_4_to_8(b1_4),
        ];
        let c1 = [
            etc2_extend_4_to_8(r2_4),
            etc2_extend_4_to_8(g2_4),
            etc2_extend_4_to_8(b2_4),
        ];
        let pal = [
            [
                etc2_clamp_u8(i32::from(c0[0]) + d),
                etc2_clamp_u8(i32::from(c0[1]) + d),
                etc2_clamp_u8(i32::from(c0[2]) + d),
                255,
            ],
            [
                etc2_clamp_u8(i32::from(c0[0]) - d),
                etc2_clamp_u8(i32::from(c0[1]) - d),
                etc2_clamp_u8(i32::from(c0[2]) - d),
                255,
            ],
            [
                etc2_clamp_u8(i32::from(c1[0]) + d),
                etc2_clamp_u8(i32::from(c1[1]) + d),
                etc2_clamp_u8(i32::from(c1[2]) + d),
                255,
            ],
            [
                etc2_clamp_u8(i32::from(c1[0]) - d),
                etc2_clamp_u8(i32::from(c1[1]) - d),
                etc2_clamp_u8(i32::from(c1[2]) - d),
                255,
            ],
        ];
        for y in 0..4usize {
            for x in 0..4usize {
                out[y * 4 + x] = pal[etc2_pixel_selector(lo, x, y)];
            }
        }
        return out;
    }

    let b1 = ((hi >> 11) & 0x1F) as i32;
    let db = etc2_sign_extend_3((hi >> 8) & 0x7);
    if !(0..=31).contains(&(b1 + db)) {
        // Planar mode (blue overflow)
        let ro = i32::from(etc2_extend_6_to_8(((word >> 57) & 0x3F) as u8));
        let go1 = ((word >> 56) & 0x1) as u8;
        let go2 = ((word >> 49) & 0x3F) as u8;
        let go = i32::from(etc2_extend_7_to_8((go1 << 6) | go2));
        let bo1 = ((word >> 48) & 0x1) as u8;
        let bo2 = ((word >> 43) & 0x3) as u8;
        let bo3 = ((word >> 39) & 0x7) as u8;
        let bo = i32::from(etc2_extend_6_to_8((bo1 << 5) | (bo2 << 3) | bo3));
        let rh1 = ((word >> 34) & 0x1F) as u8;
        let rh2 = ((word >> 32) & 0x1) as u8;
        let rh = i32::from(etc2_extend_6_to_8((rh1 << 1) | rh2));
        let gh = i32::from(etc2_extend_7_to_8(((word >> 25) & 0x7F) as u8));
        let bh = i32::from(etc2_extend_6_to_8(((word >> 19) & 0x3F) as u8));
        let rv = i32::from(etc2_extend_6_to_8(((word >> 13) & 0x3F) as u8));
        let gv = i32::from(etc2_extend_7_to_8(((word >> 6) & 0x7F) as u8));
        let bv = i32::from(etc2_extend_6_to_8((word & 0x3F) as u8));
        for y in 0..4i32 {
            for x in 0..4i32 {
                let r = (x * (rh - ro) + y * (rv - ro) + 4 * ro + 2) >> 2;
                let g = (x * (gh - go) + y * (gv - go) + 4 * go + 2) >> 2;
                let b = (x * (bh - bo) + y * (bv - bo) + 4 * bo + 2) >> 2;
                out[(y * 4 + x) as usize] =
                    [etc2_clamp_u8(r), etc2_clamp_u8(g), etc2_clamp_u8(b), 255];
            }
        }
        return out;
    }

    // Differential mode (5:5:5 base + signed 3-bit delta)
    let c1 = [
        etc2_extend_5_to_8(r1 as u8),
        etc2_extend_5_to_8(g1 as u8),
        etc2_extend_5_to_8(b1 as u8),
    ];
    let c2 = [
        etc2_extend_5_to_8((r1 + dr) as u8),
        etc2_extend_5_to_8((g1 + dg) as u8),
        etc2_extend_5_to_8((b1 + db) as u8),
    ];
    let t1 = ((hi >> 5) & 0x7) as usize;
    let t2 = ((hi >> 2) & 0x7) as usize;
    let flip = (hi & 1) != 0;
    for y in 0..4usize {
        for x in 0..4usize {
            let sel = etc2_pixel_selector(lo, x, y);
            let in_second = if flip { y >= 2 } else { x >= 2 };
            let (base, tab) = if in_second { (c2, t2) } else { (c1, t1) };
            let m = ETC2_MODIFIER_TABLE[tab][sel];
            out[y * 4 + x] = [
                etc2_clamp_u8(i32::from(base[0]) + m),
                etc2_clamp_u8(i32::from(base[1]) + m),
                etc2_clamp_u8(i32::from(base[2]) + m),
                255,
            ];
        }
    }
    out
}

/// CPU fallback decoder: Khronos ETC2 RGB8 (`8 B / 4x4 block`) -> tightly packed RGBA8 pixels.
///
/// Decodes all 5 Khronos ETC2 RGB8 hardware modes (Individual, Differential, T-mode, H-mode, and
/// Planar) using purely integer arithmetic (`#![forbid(unsafe_code)]`, alpha = 255).
pub fn decode_etc2_to_rgba8(width: u32, height: u32, blocks: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("ETC2 decode requires nonzero dimensions".into());
    }
    let bx_count = width.div_ceil(4) as usize;
    let by_count = height.div_ceil(4) as usize;
    let expected = bx_count * by_count * 8;
    if blocks.len() != expected {
        return Err(format!(
            "ETC2 block buffer length {} != expected {expected} for {width}x{height}",
            blocks.len()
        ));
    }
    let w = width as usize;
    let h = height as usize;
    let mut out = vec![0u8; w * h * 4];
    for by in 0..by_count {
        for bx in 0..bx_count {
            let off = (by * bx_count + bx) * 8;
            let mut blk = [0u8; 8];
            blk.copy_from_slice(&blocks[off..off + 8]);
            let pixels = decode_etc2_block_rgba(&blk);
            for py in 0..4 {
                let dy = by * 4 + py;
                if dy >= h {
                    continue;
                }
                for px in 0..4 {
                    let dx = bx * 4 + px;
                    if dx >= w {
                        continue;
                    }
                    let dst = (dy * w + dx) * 4;
                    out[dst..dst + 4].copy_from_slice(&pixels[py * 4 + px]);
                }
            }
        }
    }
    Ok(out)
}

/// Decode one [`Ktx2MipLevel`] to tightly packed RGBA8 pixels for GPUs without native BC/ETC2 support.
pub fn decode_ktx2_mip_to_rgba8(
    format: CompressedTextureFormat,
    level: &Ktx2MipLevel,
) -> Result<Vec<u8>, String> {
    match format {
        CompressedTextureFormat::Bc1RgbaUnormSrgb | CompressedTextureFormat::Bc1RgbaUnorm => {
            decode_bc1_to_rgba8(level.width, level.height, &level.data)
        }
        CompressedTextureFormat::Bc4RUnorm => {
            decode_bc4_to_rgba8(level.width, level.height, &level.data)
        }
        CompressedTextureFormat::Bc5RgUnorm => {
            decode_bc5_to_rgba8(level.width, level.height, &level.data)
        }
        CompressedTextureFormat::Bc7RgbaUnormSrgb | CompressedTextureFormat::Bc7RgbaUnorm => {
            decode_bc7_to_rgba8(level.width, level.height, &level.data)
        }
        CompressedTextureFormat::Etc2Rgb8UnormSrgb | CompressedTextureFormat::Etc2Rgb8Unorm => {
            decode_etc2_to_rgba8(level.width, level.height, &level.data)
        }
    }
}

/// Deterministic GPU foliage wind parameters for `MOLDPAK1` assets carrying `COLOR_0` wind weights
/// (`R = trunk_sway`, `G = branch_flutter`, `B = leaf_phase`, `A = canopy_ao`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MoldPackWindParams {
    /// Monotonic simulation or presentation time in seconds.
    pub time_sec: f32,
    /// Wind displacement amplitude (`0.0` disables sway; `1.0` = brisk breeze).
    pub strength: f32,
    /// Horizontal XZ wind direction vector (normalized on upload; defaults to `[1.0, 0.0]`).
    pub direction_xz: [f32; 2],
}

impl Default for MoldPackWindParams {
    fn default() -> Self {
        Self {
            time_sec: 0.0,
            strength: 0.0,
            direction_xz: [1.0, 0.0],
        }
    }
}

impl MoldPackWindParams {
    /// Pack into `[time_sec, strength, dir_x, dir_z]` suitable for GPU camera uniforms.
    pub fn to_uniform_vec4(self) -> [f32; 4] {
        let time = if self.time_sec.is_finite() {
            self.time_sec
        } else {
            0.0
        };
        let strength = if self.strength.is_finite() {
            self.strength.clamp(0.0, 8.0)
        } else {
            0.0
        };
        let dx = if self.direction_xz[0].is_finite() {
            self.direction_xz[0]
        } else {
            1.0
        };
        let dz = if self.direction_xz[1].is_finite() {
            self.direction_xz[1]
        } else {
            0.0
        };
        let len_sq = dx * dx + dz * dz;
        let (nx, nz) = if len_sq > 1e-10 {
            let inv = 1.0 / len_sq.sqrt();
            (dx * inv, dz * inv)
        } else {
            (1.0, 0.0)
        };
        [time, strength, nx, nz]
    }
}

/// Deterministic screen-space ratio LOD selector (`LOD0 -> LOD1 -> LOD2 Impostor`) for
/// multi-LOD `MOLDPAK1` botanical foliage and world prop assets.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MoldPackLodSelector {
    /// Minimum `bounding_radius / distance` ratio required to keep `LOD0` (default `0.18`).
    pub lod1_screen_ratio: f32,
    /// Minimum `bounding_radius / distance` ratio required to stay above the coarsest impostor LOD
    /// (default `0.06`).
    pub impostor_screen_ratio: f32,
    /// Band half-width for [`Self::select_lod_index_with_hysteresis`] preventing rapid popping.
    pub hysteresis: f32,
}

impl Default for MoldPackLodSelector {
    fn default() -> Self {
        Self {
            lod1_screen_ratio: 0.18,
            impostor_screen_ratio: 0.06,
            hysteresis: 0.015,
        }
    }
}

impl MoldPackLodSelector {
    /// Select a deterministic LOD index in `0..lod_count` from camera `distance` and
    /// `bounding_radius`. Monotonically coarsens as `distance` increases.
    pub fn select_lod_index(&self, distance: f32, bounding_radius: f32, lod_count: usize) -> usize {
        if lod_count <= 1 {
            return 0;
        }
        let dist = if distance.is_finite() && distance > 1e-3 {
            distance
        } else {
            1e-3
        };
        let radius = if bounding_radius.is_finite() && bounding_radius > 0.0 {
            bounding_radius
        } else {
            1.0
        };
        let ratio = radius / dist;
        let lod1 = self.lod1_screen_ratio.max(1e-4);
        let imp = self.impostor_screen_ratio.clamp(1e-5, lod1);

        if ratio >= lod1 {
            return 0;
        }
        if lod_count == 2 {
            return 1;
        }
        if ratio < imp {
            return lod_count - 1;
        }
        if lod_count == 3 {
            return 1;
        }
        // Spread intermediate LODs `1..=(lod_count - 2)` linearly across `[imp, lod1)`.
        let span = (lod1 - imp).max(1e-5);
        let t = ((lod1 - ratio) / span).clamp(0.0, 0.9999);
        let mid_levels = lod_count - 2;
        1 + ((t * mid_levels as f32) as usize).min(mid_levels - 1)
    }

    /// Hysteresis-guarded variant of [`Self::select_lod_index`] that preserves `current_lod`
    /// when `bounding_radius / distance` sits inside the hysteresis deadband.
    pub fn select_lod_index_with_hysteresis(
        &self,
        distance: f32,
        bounding_radius: f32,
        lod_count: usize,
        current_lod: usize,
    ) -> usize {
        if lod_count <= 1 {
            return 0;
        }
        let cur = current_lod.min(lod_count - 1);
        let candidate = self.select_lod_index(distance, bounding_radius, lod_count);
        if candidate == cur {
            return cur;
        }
        let hyst = self.hysteresis.clamp(0.0, 0.1);
        let adjusted = if candidate > cur {
            // Require crossing slightly further before coarsening.
            Self {
                lod1_screen_ratio: (self.lod1_screen_ratio - hyst).max(1e-4),
                impostor_screen_ratio: (self.impostor_screen_ratio - hyst).max(1e-5),
                hysteresis: 0.0,
            }
        } else {
            // Require coming slightly closer before refining.
            Self {
                lod1_screen_ratio: self.lod1_screen_ratio + hyst,
                impostor_screen_ratio: self.impostor_screen_ratio + hyst,
                hysteresis: 0.0,
            }
        };
        let confirmed = adjusted.select_lod_index(distance, bounding_radius, lod_count);
        if (candidate > cur && confirmed > cur) || (candidate < cur && confirmed < cur) {
            confirmed
        } else {
            cur
        }
    }
}

/// Returns `true` when a `MOLDPAK1` asset's `COLOR_0` vertex attribute encodes botanical wind
/// weights (`R=trunk_sway`, `G=branch_flutter`, `B=leaf_phase`, `A=canopy_ao`) rather than a
/// static flat RGB vertex tint.
pub fn pack_asset_is_foliage_wind(
    asset_name: &str,
    material_name: Option<&str>,
    alpha_mode: Option<&AlphaMode>,
    colors: &[[f32; 4]],
    has_skin: bool,
) -> bool {
    if has_skin || colors.is_empty() {
        return false;
    }
    let has_keyword = |s: &str| {
        let lower = s.to_ascii_lowercase();
        lower.contains("foliage")
            || lower.contains("pine")
            || lower.contains("oak")
            || lower.contains("tree")
            || lower.contains("deadwood")
            || lower.contains("shrub")
            || lower.contains("grass")
            || lower.contains("leaf")
            || lower.contains("canopy")
            || lower.contains("bark")
            || lower.contains("wind")
            || lower.contains("impostor")
    };
    if has_keyword(asset_name) || material_name.is_some_and(has_keyword) {
        return true;
    }
    if matches!(alpha_mode, Some(AlphaMode::Mask)) {
        return true;
    }
    let mut has_pinned_root = false;
    let mut has_swaying_crown = false;
    for c in colors {
        if c[0] <= 0.02 {
            has_pinned_root = true;
        }
        if c[0] >= 0.25 {
            has_swaying_crown = true;
        }
        if has_pinned_root && has_swaying_crown {
            return true;
        }
    }
    false
}

/// Returns `true` when a `MOLDPAK1` material's base color texture URI carries a 4-channel
/// terrain splatmap (`R=grass, G=dirt, B=cliff_rock, A=road_cobble`).
pub fn pack_material_is_splatmap(base_color_uri: Option<&str>) -> bool {
    base_color_uri.is_some_and(|uri| {
        let lower = uri.to_ascii_lowercase();
        lower.contains("terrain_splatmap") || lower.contains("splatmap")
    })
}
