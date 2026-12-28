//! Spec-compliant Khronos KTX2 binary container writer with Data Format Descriptor (DFD)
//! for BC1, BC4, BC5, BC7, and ETC2 block-compressed 2D mipmap pyramids.

use crate::moldpack::{CompressedTextureFormat, KTX2_IDENTIFIER, MAX_KTX2_DIMENSION, parse_ktx2};

const KHR_DF_MODEL_BC1A: u8 = 128;
const KHR_DF_MODEL_BC4: u8 = 131;
const KHR_DF_MODEL_BC5: u8 = 132;
const KHR_DF_MODEL_BC7: u8 = 134;
const KHR_DF_MODEL_ETC2: u8 = 161;

const KHR_DF_PRIMARIES_BT709: u8 = 1;
const KHR_DF_TRANSFER_LINEAR: u8 = 1;
const KHR_DF_TRANSFER_SRGB: u8 = 2;
const KHR_DF_FLAG_ALPHA_STRAIGHT: u8 = 0;

const KHR_DF_CHANNEL_BC1A_COLOR: u32 = 0;
const KHR_DF_CHANNEL_BC4_DATA: u32 = 0;
const KHR_DF_CHANNEL_BC5_RED: u32 = 0;
const KHR_DF_CHANNEL_BC5_GREEN: u32 = 1;
const KHR_DF_CHANNEL_BC7_COLOR: u32 = 0;
const KHR_DF_CHANNEL_ETC2_COLOR: u32 = 2;

#[inline]
fn align_up(value: usize, align: usize) -> usize {
    (value + align - 1) & !(align - 1)
}

#[inline]
fn write_u32_le(buf: &mut [u8], offset: usize, val: u32) {
    buf[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
}

/// Validate block-aligned dimensions and RGBA buffer length for direct KTX2 encoding.
pub(crate) fn validate_block_aligned_rgba(
    codec_name: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), String> {
    if width == 0
        || height == 0
        || width > MAX_KTX2_DIMENSION
        || height > MAX_KTX2_DIMENSION
        || !width.is_multiple_of(4)
        || !height.is_multiple_of(4)
    {
        return Err(format!(
            "{codec_name} KTX2 dimensions {width}x{height} must be multiples of 4 in 4..={MAX_KTX2_DIMENSION}"
        ));
    }
    let expected_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| format!("{codec_name} KTX2 pixel buffer size overflow"))?;
    if rgba.len() != expected_len {
        return Err(format!(
            "RGBA buffer length {} does not match {width}x{height}x4 ({expected_len})",
            rgba.len()
        ));
    }
    Ok(())
}

/// Build a spec-compliant Khronos Basic Data Format Descriptor (v1.3) for any supported format.
fn build_dfd(format: CompressedTextureFormat) -> Vec<u8> {
    let transfer = if format.is_srgb() {
        KHR_DF_TRANSFER_SRGB
    } else {
        KHR_DF_TRANSFER_LINEAR
    };
    let block_bytes = format.block_bytes() as u8;

    let (color_model, samples): (u8, &[(u32, u32, u32)]) = match format {
        CompressedTextureFormat::Bc1RgbaUnormSrgb | CompressedTextureFormat::Bc1RgbaUnorm => {
            (KHR_DF_MODEL_BC1A, &[(0, 63, KHR_DF_CHANNEL_BC1A_COLOR)])
        }
        CompressedTextureFormat::Bc4RUnorm => {
            (KHR_DF_MODEL_BC4, &[(0, 63, KHR_DF_CHANNEL_BC4_DATA)])
        }
        CompressedTextureFormat::Bc5RgUnorm => (
            KHR_DF_MODEL_BC5,
            &[
                (0, 63, KHR_DF_CHANNEL_BC5_RED),
                (64, 63, KHR_DF_CHANNEL_BC5_GREEN),
            ],
        ),
        CompressedTextureFormat::Bc7RgbaUnormSrgb | CompressedTextureFormat::Bc7RgbaUnorm => {
            (KHR_DF_MODEL_BC7, &[(0, 127, KHR_DF_CHANNEL_BC7_COLOR)])
        }
        CompressedTextureFormat::Etc2Rgb8UnormSrgb | CompressedTextureFormat::Etc2Rgb8Unorm => {
            (KHR_DF_MODEL_ETC2, &[(0, 63, KHR_DF_CHANNEL_ETC2_COLOR)])
        }
    };

    let descriptor_block_size = 24u32 + (samples.len() as u32) * 16;
    let total_size = 4u32 + descriptor_block_size;
    let mut dfd = vec![0u8; total_size as usize];

    write_u32_le(&mut dfd, 0, total_size);
    write_u32_le(&mut dfd, 4, 0); // vendorId = 0 (Khronos), descriptorType = 0 (basic)
    write_u32_le(&mut dfd, 8, 2 | (descriptor_block_size << 16)); // versionNumber = 2
    dfd[12] = color_model;
    dfd[13] = KHR_DF_PRIMARIES_BT709;
    dfd[14] = transfer;
    dfd[15] = KHR_DF_FLAG_ALPHA_STRAIGHT;
    // texelBlockDimension: 4x4x1x1 stored as (dim - 1).
    dfd[16] = 3;
    dfd[17] = 3;
    dfd[18] = 0;
    dfd[19] = 0;
    dfd[20] = block_bytes;

    for (i, &(bit_offset, bit_length, channel_type)) in samples.iter().enumerate() {
        let base = 28 + i * 16;
        write_u32_le(
            &mut dfd,
            base,
            (bit_offset & 0xFFFF) | ((bit_length & 0xFF) << 16) | ((channel_type & 0xFF) << 24),
        );
        write_u32_le(&mut dfd, base + 4, 0); // samplePosition[0..4] = 0
        write_u32_le(&mut dfd, base + 8, 0); // sampleLower = 0
        write_u32_le(&mut dfd, base + 12, u32::MAX); // sampleUpper = u32::MAX (UNORM)
    }
    dfd
}

/// Package encoded mip payloads (largest-to-smallest) into a validated KTX2 binary buffer.
pub(crate) fn write_ktx2(
    format: CompressedTextureFormat,
    width: u32,
    height: u32,
    encoded_levels: &[Vec<u8>],
) -> Result<Vec<u8>, String> {
    if encoded_levels.is_empty() {
        return Err("KTX2 requires at least one mip level".into());
    }
    let level_count = encoded_levels.len();
    let block_align = (format.block_bytes() as usize).max(4);
    let vk_format = format.vk_format();
    let dfd = build_dfd(format);
    let dfd_offset = 80u32 + (level_count as u32) * 24;
    let dfd_length = dfd.len() as u32;

    let payload_start = align_up(dfd_offset as usize + dfd.len(), block_align);
    let mut level_offsets = vec![0u64; level_count];
    let mut cursor = payload_start;
    // Per KTX2 spec, store mip payloads smallest-to-largest on disk, aligned to texel block size.
    for lvl in (0..level_count).rev() {
        cursor = align_up(cursor, block_align);
        level_offsets[lvl] = cursor as u64;
        cursor += encoded_levels[lvl].len();
    }

    let mut out = Vec::with_capacity(cursor);
    out.extend_from_slice(&KTX2_IDENTIFIER);
    out.extend_from_slice(&vk_format.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // typeSize = 1 for block-compressed formats
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // pixelDepth = 0 (2D)
    out.extend_from_slice(&0u32.to_le_bytes()); // layerCount = 0 (non-array)
    out.extend_from_slice(&1u32.to_le_bytes()); // faceCount = 1
    out.extend_from_slice(&(level_count as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // supercompressionScheme = 0
    out.extend_from_slice(&dfd_offset.to_le_bytes());
    out.extend_from_slice(&dfd_length.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // kvdByteOffset
    out.extend_from_slice(&0u32.to_le_bytes()); // kvdByteLength
    out.extend_from_slice(&0u64.to_le_bytes()); // sgdByteOffset
    out.extend_from_slice(&0u64.to_le_bytes()); // sgdByteLength
    debug_assert_eq!(out.len(), 80);

    // Level index table (largest to smallest).
    for lvl in 0..level_count {
        let len = encoded_levels[lvl].len() as u64;
        out.extend_from_slice(&level_offsets[lvl].to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
    }

    out.extend_from_slice(&dfd);

    // Mip level payloads (smallest to largest).
    for lvl in (0..level_count).rev() {
        let target = level_offsets[lvl] as usize;
        if out.len() < target {
            out.resize(target, 0);
        }
        out.extend_from_slice(&encoded_levels[lvl]);
    }

    let parsed = parse_ktx2(&out)?;
    if parsed.format != format
        || parsed.width != width
        || parsed.height != height
        || parsed.levels.len() != level_count
    {
        return Err("Encoded KTX2 failed post-encode header/mip verification".into());
    }
    Ok(out)
}
