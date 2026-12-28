//! Pure-Rust, zero-dependency, deterministic, parallel KTX2 texture encoders
//! (`BC7`, `BC1`, `BC4`, `BC5`, `ETC2`) and block-alignment / `--max-dim` resizer.
//!
//! All transcendentals route through `libm` so native and `wasm32-unknown-unknown` builds
//! produce byte-for-byte identical KTX2 outputs.

mod bc1;
mod bc4_bc5;
mod bc7;
mod etc2;
mod ktx2_write;
mod resize;

#[cfg(test)]
mod tests;

pub use bc1::encode_bc1_ktx2;
pub use bc4_bc5::{encode_bc4_ktx2, encode_bc5_ktx2};
pub use bc7::encode_bc7_ktx2;
pub use etc2::encode_etc2_ktx2;
pub use resize::{ResizedRgba, full_mip_count, resize_rgba_for_compression};

use crate::moldpack::CompressedTextureFormat;
use serde::{Deserialize, Serialize};

/// Target block-compression format for [`encode_rgba_to_ktx2`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextureEncodeFormat {
    /// Automatically pick the optimal compressed format for the texture's role & channels:
    /// - Single-channel linear grayscale mask (`R == G == B`, opaque, linear, not normal) -> `BC4`
    /// - Tangent-space normal map (`is_normal_map = true`) -> `BC7 UNORM` (preserves XYZ directly)
    /// - sRGB color / alpha texture -> `BC7 sRGB`
    /// - Linear multi-channel data (ORM) -> `BC7 UNORM`
    #[default]
    Auto,
    /// High-quality 16 B/block BC7 (full RGBA including alpha, sRGB or UNORM).
    Bc7,
    /// Compact 8 B/block BC1 opaque RGB (sRGB or UNORM).
    Bc1,
    /// Single-channel 8 B/block BC4 R8 UNORM (roughness / AO / metallic / height masks).
    Bc4,
    /// Two-channel 16 B/block BC5 RG8 UNORM (high-precision tangent-space normal maps).
    Bc5,
    /// Mobile-friendly 8 B/block ETC2 RGB8 (sRGB or UNORM).
    Etc2,
}

/// Options controlling resizing, color space, normal-map mip renormalization, and codec selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureEncodeOptions {
    pub format: TextureEncodeFormat,
    pub srgb: bool,
    pub is_normal_map: bool,
    pub max_dim: Option<u32>,
    pub resize_to_block: bool,
    pub power_of_two: bool,
}

impl Default for TextureEncodeOptions {
    fn default() -> Self {
        Self {
            format: TextureEncodeFormat::Auto,
            srgb: true,
            is_normal_map: false,
            max_dim: None,
            resize_to_block: true,
            power_of_two: false,
        }
    }
}

/// Output of [`encode_rgba_to_ktx2`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextureEncodeOutput {
    pub ktx2: Vec<u8>,
    pub format: CompressedTextureFormat,
    pub width: u32,
    pub height: u32,
    pub mip_levels: usize,
    pub resized_from: Option<(u32, u32)>,
    pub has_alpha: bool,
}

/// Unified pure-Rust RGBA8 -> validated KTX2 encoder with optional block-alignment / max-dim resize.
pub fn encode_rgba_to_ktx2(
    width: u32,
    height: u32,
    rgba: &[u8],
    opts: TextureEncodeOptions,
) -> Result<TextureEncodeOutput, String> {
    let use_srgb = opts.srgb && !opts.is_normal_map;
    let resized = resize_rgba_for_compression(
        width,
        height,
        rgba,
        use_srgb,
        opts.is_normal_map,
        opts.max_dim,
        opts.resize_to_block,
        opts.power_of_two,
    )?;

    let has_alpha = resized.rgba.as_chunks::<4>().0.iter().any(|px| px[3] < 255);

    let resolved_format = match opts.format {
        TextureEncodeFormat::Auto => {
            let is_single_channel_mask = !use_srgb
                && !opts.is_normal_map
                && !has_alpha
                && resized
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|px| px[1] == px[0] && px[2] == px[0]);
            if is_single_channel_mask {
                CompressedTextureFormat::Bc4RUnorm
            } else if use_srgb {
                CompressedTextureFormat::Bc7RgbaUnormSrgb
            } else {
                CompressedTextureFormat::Bc7RgbaUnorm
            }
        }
        TextureEncodeFormat::Bc7 => {
            if use_srgb {
                CompressedTextureFormat::Bc7RgbaUnormSrgb
            } else {
                CompressedTextureFormat::Bc7RgbaUnorm
            }
        }
        TextureEncodeFormat::Bc1 => {
            if use_srgb {
                CompressedTextureFormat::Bc1RgbaUnormSrgb
            } else {
                CompressedTextureFormat::Bc1RgbaUnorm
            }
        }
        TextureEncodeFormat::Bc4 => CompressedTextureFormat::Bc4RUnorm,
        TextureEncodeFormat::Bc5 => CompressedTextureFormat::Bc5RgUnorm,
        TextureEncodeFormat::Etc2 => {
            if use_srgb {
                CompressedTextureFormat::Etc2Rgb8UnormSrgb
            } else {
                CompressedTextureFormat::Etc2Rgb8Unorm
            }
        }
    };

    let ktx2 = match resolved_format {
        CompressedTextureFormat::Bc7RgbaUnormSrgb | CompressedTextureFormat::Bc7RgbaUnorm => {
            bc7::encode_bc7_ktx2_internal(
                resized.width,
                resized.height,
                &resized.rgba,
                use_srgb,
                opts.is_normal_map,
            )?
        }
        CompressedTextureFormat::Bc1RgbaUnormSrgb | CompressedTextureFormat::Bc1RgbaUnorm => {
            bc1::encode_bc1_ktx2_internal(
                resized.width,
                resized.height,
                &resized.rgba,
                use_srgb,
                opts.is_normal_map,
            )?
        }
        CompressedTextureFormat::Bc4RUnorm => {
            encode_bc4_ktx2(resized.width, resized.height, &resized.rgba)?
        }
        CompressedTextureFormat::Bc5RgUnorm => bc4_bc5::encode_bc5_ktx2_internal(
            resized.width,
            resized.height,
            &resized.rgba,
            opts.is_normal_map,
        )?,
        CompressedTextureFormat::Etc2Rgb8UnormSrgb | CompressedTextureFormat::Etc2Rgb8Unorm => {
            etc2::encode_etc2_ktx2_internal(
                resized.width,
                resized.height,
                &resized.rgba,
                use_srgb,
                opts.is_normal_map,
            )?
        }
    };

    let mip_levels = full_mip_count(resized.width, resized.height);
    Ok(TextureEncodeOutput {
        ktx2,
        format: resolved_format,
        width: resized.width,
        height: resized.height,
        mip_levels,
        resized_from: resized.resized_from,
        has_alpha,
    })
}

/// Compute deterministic PSNR (in dB) and RMS per-channel error over RGB channels.
pub fn compute_rgb_psnr_and_rms(original_rgba: &[u8], decoded_rgba: &[u8]) -> (f64, f64) {
    assert_eq!(original_rgba.len(), decoded_rgba.len());
    let pixel_count = original_rgba.len() / 4;
    if pixel_count == 0 {
        return (f64::INFINITY, 0.0);
    }
    let mut sq_err = 0.0f64;
    for (a, b) in original_rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(decoded_rgba.as_chunks::<4>().0.iter())
    {
        for ch in 0..3 {
            let d = f64::from(a[ch]) - f64::from(b[ch]);
            sq_err += d * d;
        }
    }
    let mse = sq_err / ((pixel_count * 3) as f64);
    let rms = libm::sqrt(mse);
    let psnr = if mse <= 0.0 {
        f64::INFINITY
    } else {
        10.0 * libm::log10((255.0 * 255.0) / mse)
    };
    (psnr, rms)
}

/// Compute deterministic PSNR (in dB) and RMS per-channel error over all 4 RGBA channels.
pub fn compute_rgba_psnr_and_rms(original_rgba: &[u8], decoded_rgba: &[u8]) -> (f64, f64) {
    assert_eq!(original_rgba.len(), decoded_rgba.len());
    let pixel_count = original_rgba.len() / 4;
    if pixel_count == 0 {
        return (f64::INFINITY, 0.0);
    }
    let mut sq_err = 0.0f64;
    for (a, b) in original_rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(decoded_rgba.as_chunks::<4>().0.iter())
    {
        for ch in 0..4 {
            let d = f64::from(a[ch]) - f64::from(b[ch]);
            sq_err += d * d;
        }
    }
    let mse = sq_err / ((pixel_count * 4) as f64);
    let rms = libm::sqrt(mse);
    let psnr = if mse <= 0.0 {
        f64::INFINITY
    } else {
        10.0 * libm::log10((255.0 * 255.0) / mse)
    };
    (psnr, rms)
}
