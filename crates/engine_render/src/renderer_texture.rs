//! Bounded, host-independent texture decoding. Color images and mip levels stay in sRGB.
use image::{ImageDecoder, ImageFormat, ImageReader};
use std::{io::Cursor, sync::OnceLock};

pub(super) const MAX_SOURCE_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_DECODED_BYTES: usize = 64 * 1024 * 1024;
#[cfg(target_pointer_width = "32")]
pub(super) const MAX_TEXTURE_CACHE_BYTES: usize = 2048 * 1024 * 1024;
#[cfg(not(target_pointer_width = "32"))]
pub(super) const MAX_TEXTURE_CACHE_BYTES: usize =
    (engine_model::HARD_MAX_TEXTURE_CACHE_MB as usize) * 1024 * 1024;
pub(super) const MAX_DIMENSION: u32 = 4096;

pub(super) struct Mip {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}
pub(super) struct Image {
    pub levels: Vec<Mip>,
    pub has_alpha: bool,
    pub mip_count: u32,
}
impl Image {
    #[inline]
    pub fn needs_gpu_mipmaps(&self) -> bool {
        self.levels.len() == 1 && self.mip_count > 1
    }

    pub fn bytes(&self) -> usize {
        if self.needs_gpu_mipmaps() {
            let base = &self.levels[0];
            crate::gpu_mipmaps::mip_chain_rgba8_bytes(base.width, base.height, self.mip_count)
        } else {
            self.levels.iter().map(|level| level.rgba.len()).sum()
        }
    }
}

pub(super) enum DecodedTexture {
    Rgba(Image),
    Compressed(engine_assets::moldpack::Ktx2Texture),
}

impl DecodedTexture {
    pub fn is_compressed(&self) -> bool {
        matches!(self, Self::Compressed(_))
    }

    pub fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Rgba(img) => (img.levels[0].width, img.levels[0].height),
            Self::Compressed(ktx) => (ktx.width, ktx.height),
        }
    }

    pub fn mip_levels(&self) -> usize {
        match self {
            Self::Rgba(img) => img.mip_count as usize,
            Self::Compressed(ktx) => ktx.levels.len(),
        }
    }

    pub fn has_alpha(&self) -> bool {
        use engine_assets::moldpack::CompressedTextureFormat;
        match self {
            Self::Rgba(img) => img.has_alpha,
            Self::Compressed(ktx) => match ktx.format {
                CompressedTextureFormat::Bc1RgbaUnormSrgb
                | CompressedTextureFormat::Bc1RgbaUnorm
                | CompressedTextureFormat::Bc7RgbaUnormSrgb
                | CompressedTextureFormat::Bc7RgbaUnorm => true,
                CompressedTextureFormat::Bc4RUnorm
                | CompressedTextureFormat::Bc5RgUnorm
                | CompressedTextureFormat::Etc2Rgb8UnormSrgb
                | CompressedTextureFormat::Etc2Rgb8Unorm => false,
            },
        }
    }

    pub fn decode_any(bytes: &[u8]) -> Result<Self, String> {
        if engine_assets::moldpack::is_ktx2(bytes) {
            let ktx = engine_assets::moldpack::parse_ktx2(bytes)?;
            if ktx.gpu_bytes() > MAX_TEXTURE_CACHE_BYTES {
                return Err("KTX2 texture exceeds remaining texture budget".into());
            }
            return Ok(Self::Compressed(ktx));
        }
        decode(bytes).map(Self::Rgba)
    }

    pub fn decode_any_base_only(bytes: &[u8]) -> Result<Self, String> {
        if engine_assets::moldpack::is_ktx2(bytes) {
            let ktx = engine_assets::moldpack::parse_ktx2(bytes)?;
            if ktx.gpu_bytes() > MAX_TEXTURE_CACHE_BYTES {
                return Err("KTX2 texture exceeds remaining texture budget".into());
            }
            return Ok(Self::Compressed(ktx));
        }
        decode_base_only(bytes).map(Self::Rgba)
    }
}

pub(super) fn ktx2_to_rgba_image(
    ktx: &engine_assets::moldpack::Ktx2Texture,
) -> Result<Image, String> {
    let mut levels = Vec::with_capacity(ktx.levels.len());
    let mut has_alpha = false;
    for mip in &ktx.levels {
        let rgba = engine_assets::moldpack::decode_ktx2_mip_to_rgba8(ktx.format, mip)?;
        if !has_alpha && rgba.as_chunks::<4>().0.iter().any(|px| px[3] < 255) {
            has_alpha = true;
        }
        levels.push(Mip {
            width: mip.width,
            height: mip.height,
            rgba,
        });
    }
    let mip_count = levels.len() as u32;
    Ok(Image {
        levels,
        has_alpha,
        mip_count,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Wrap {
    Repeat,
    #[cfg_attr(not(feature = "gltf-3d"), allow(dead_code))]
    Mirror,
    Clamp,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Sampler {
    pub u: Wrap,
    pub v: Wrap,
    pub mag_linear: bool,
    pub min_linear: bool,
    pub mip_linear: bool,
    pub mipmaps: bool,
}
impl Default for Sampler {
    fn default() -> Self {
        Self {
            u: Wrap::Repeat,
            v: Wrap::Repeat,
            mag_linear: true,
            min_linear: true,
            mip_linear: true,
            mipmaps: true,
        }
    }
}
impl Sampler {
    pub fn sprite(linear: bool) -> Self {
        Self {
            u: Wrap::Clamp,
            v: Wrap::Clamp,
            mag_linear: linear,
            min_linear: linear,
            mip_linear: linear,
            mipmaps: linear,
        }
    }
    #[cfg(feature = "gltf-3d")]
    pub fn from_gltf(s: gltf::texture::Sampler<'_>) -> Self {
        use gltf::texture::{MagFilter, MinFilter, WrappingMode};
        let wrap = |v| match v {
            WrappingMode::Repeat => Wrap::Repeat,
            WrappingMode::MirroredRepeat => Wrap::Mirror,
            WrappingMode::ClampToEdge => Wrap::Clamp,
        };
        let min = s.min_filter().unwrap_or(MinFilter::LinearMipmapLinear);
        Self {
            u: wrap(s.wrap_s()),
            v: wrap(s.wrap_t()),
            mag_linear: s.mag_filter() != Some(MagFilter::Nearest),
            min_linear: matches!(
                min,
                MinFilter::Linear | MinFilter::LinearMipmapNearest | MinFilter::LinearMipmapLinear
            ),
            mip_linear: matches!(
                min,
                MinFilter::NearestMipmapLinear | MinFilter::LinearMipmapLinear
            ),
            mipmaps: !matches!(min, MinFilter::Nearest | MinFilter::Linear),
        }
    }
}

#[cold]
#[inline(never)]
fn image_err(prefix: &str, error: image::ImageError) -> String {
    format!("{prefix}: {error}")
}

pub(super) fn decode(bytes: &[u8]) -> Result<Image, String> {
    decode_with_budget(bytes, MAX_TEXTURE_CACHE_BYTES)
}
pub(super) fn decode_base_only(bytes: &[u8]) -> Result<Image, String> {
    decode_base_only_with_budget(bytes, MAX_TEXTURE_CACHE_BYTES)
}
fn decode_rgba_base_with_budget(
    bytes: &[u8],
    budget: usize,
) -> Result<(u32, u32, Vec<u8>), String> {
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err("Texture exceeds 32 MiB encoded limit".into());
    }
    let format = image::guess_format(bytes).map_err(|e| image_err("Invalid texture", e))?;
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
        return Err("Textures must be PNG or JPEG".into());
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader
        .into_decoder()
        .map_err(|e| image_err("Invalid texture header", e))?;
    let (width, height) = decoder.dimensions();
    let rgba_bytes = u64::from(width) * u64::from(height) * 4;
    if width == 0
        || height == 0
        || width > MAX_DIMENSION
        || height > MAX_DIMENSION
        || rgba_bytes > MAX_DECODED_BYTES as u64
    {
        return Err(
            "Texture exceeds 4096 dimension or 16,777,216 pixel (64 MiB RGBA8) limit".into(),
        );
    }
    let mip_count = crate::gpu_mipmaps::mip_level_count(width, height);
    let mip_bytes = crate::gpu_mipmaps::mip_chain_rgba8_bytes(width, height, mip_count);
    if mip_bytes > budget {
        return Err("Decoded texture mip chain exceeds remaining texture budget".into());
    }
    if !matches!(
        decoder.color_type(),
        image::ColorType::L8
            | image::ColorType::La8
            | image::ColorType::Rgb8
            | image::ColorType::Rgba8
    ) {
        return Err("Only 8-bit PNG/JPEG textures are supported".into());
    }
    let rgba = image::DynamicImage::from_decoder(decoder)
        .map_err(|e| image_err("Texture decode failed", e))?
        .into_rgba8()
        .into_raw();
    Ok((width, height, rgba))
}
pub(super) fn decode_with_budget(bytes: &[u8], budget: usize) -> Result<Image, String> {
    let (width, height, rgba) = decode_rgba_base_with_budget(bytes, budget)?;
    Ok(from_rgba(width, height, rgba))
}
pub(super) fn decode_base_only_with_budget(bytes: &[u8], budget: usize) -> Result<Image, String> {
    let (width, height, rgba) = decode_rgba_base_with_budget(bytes, budget)?;
    Ok(from_rgba_base_only(width, height, rgba))
}

pub(super) fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Image {
    from_rgba_with_encoding(width, height, rgba, true, None)
}

/// Build a base-level-only image (`levels.len() == 1`) with full `mip_count` recorded for GPU mipmap generation.
pub(super) fn from_rgba_base_only(width: u32, height: u32, rgba: Vec<u8>) -> Image {
    let has_alpha = rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 255);
    let mip_count = crate::gpu_mipmaps::mip_level_count(width, height);
    Image {
        levels: vec![Mip {
            width,
            height,
            rgba,
        }],
        has_alpha,
        mip_count,
    }
}

/// Data maps must be averaged as linear channel values, not decoded as sRGB.
pub(super) fn linear_image(image: &Image) -> Image {
    let base = &image.levels[0];
    if image.needs_gpu_mipmaps() {
        return Image {
            levels: vec![Mip {
                width: base.width,
                height: base.height,
                rgba: base.rgba.clone(),
            }],
            has_alpha: image.has_alpha,
            mip_count: image.mip_count,
        };
    }
    from_rgba_with_encoding(
        base.width,
        base.height,
        base.rgba.clone(),
        false,
        Some(image.has_alpha),
    )
}

#[inline]
fn encode_srgb_reference(value: f32) -> u8 {
    let encoded = if value <= 0.0031308 {
        value * 12.92
    } else {
        1.055 * value.powf(1. / 2.4) - 0.055
    };
    (encoded * 255.).round().clamp(0., 255.) as u8
}

const SRGB_BASE_BITS: u32 = 0x3900_0000; // 2^-13 (0.0001220703125), strictly below thresholds[1]
const SRGB_ONE_BITS: u32 = 0x3f80_0000; // 1.0f32
const SRGB_SHIFT: u32 = 16; // 7 mantissa bits => 128 log-spaced buckets per octave
const SRGB_BUCKETS: usize = ((SRGB_ONE_BITS - SRGB_BASE_BITS) >> SRGB_SHIFT) as usize + 1;

struct SrgbTables {
    to_linear: [f32; 256],
    /// Exact IEEE-754 `f32` transition thresholds: `encode_srgb_reference(v) >= k` iff `v >= thresholds[k]`.
    /// Entry 256 is `+inf` so `thresholds[lo + 1]` is always in bounds without clamping.
    thresholds: [f32; 257],
    /// Log-spaced IEEE-754 float bucket floor: every bucket spans at most 2 adjacent u8 sRGB values,
    /// so `encode_srgb_u8` resolves in 1 byte lookup + 1 float compare with 100% bit-exact parity.
    fast_lo: [u8; SRGB_BUCKETS],
}

fn srgb_tables() -> &'static SrgbTables {
    static TABLES: OnceLock<SrgbTables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let to_linear: [f32; 256] = std::array::from_fn(|v| {
            let x = v as f32 / 255.;
            if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        });
        let mut thresholds = [0f32; 257];
        thresholds[0] = f32::NEG_INFINITY;
        thresholds[256] = f32::INFINITY;
        for (k, slot) in thresholds.iter_mut().enumerate().skip(1).take(255) {
            let y = (k as f64 - 0.5) / 255.0;
            let mut t = if y <= 0.04045 {
                (y / 12.92) as f32
            } else {
                ((y + 0.055) / 1.055).powf(2.4) as f32
            };
            while encode_srgb_reference(t) < k as u8 {
                t = t.next_up();
            }
            while t > 0.0 && encode_srgb_reference(t.next_down()) >= k as u8 {
                t = t.next_down();
            }
            *slot = t;
        }
        debug_assert!(f32::from_bits(SRGB_BASE_BITS) < thresholds[1]);
        let mut fast_lo = [0u8; SRGB_BUCKETS];
        for (bucket, slot) in fast_lo.iter_mut().enumerate() {
            let lo_bits = SRGB_BASE_BITS + ((bucket as u32) << SRGB_SHIFT);
            let hi_bits = lo_bits | ((1u32 << SRGB_SHIFT) - 1);
            let lo_srgb = encode_srgb_reference(f32::from_bits(lo_bits));
            let hi_srgb = encode_srgb_reference(f32::from_bits(hi_bits.min(SRGB_ONE_BITS)));
            debug_assert!(
                hi_srgb - lo_srgb <= 1,
                "sRGB bucket {bucket} spans > 1 step ({lo_srgb}..={hi_srgb})"
            );
            *slot = lo_srgb;
        }
        SrgbTables {
            to_linear,
            thresholds,
            fast_lo,
        }
    })
}

/// Bit-exact 256-entry `sRGB u8 -> linear f32` lookup shared across texture and environment paths.
#[inline(always)]
pub(super) fn srgb_to_linear(channel: u8) -> f32 {
    srgb_tables().to_linear[usize::from(channel)]
}

#[inline(always)]
fn encode_srgb_u8(value: f32, tables: &SrgbTables) -> u8 {
    // O(1) IEEE-754 log-bucket lookup + single exact threshold compare: 100% bit-exact to
    // `encode_srgb_reference` for every `f32` (including NaN, -0.0, subnormals, >= 1.0).
    if value.is_nan() || value <= f32::from_bits(SRGB_BASE_BITS) {
        return 0;
    }
    if value >= 1.0 {
        return 255;
    }
    let bucket = ((value.to_bits() - SRGB_BASE_BITS) >> SRGB_SHIFT) as usize;
    let lo = tables.fast_lo[bucket];
    lo + u8::from(value >= tables.thresholds[usize::from(lo) + 1])
}

const PARALLEL_MIP_PIXELS: usize = 65_536;

fn mip_2x2_srgb_rows(
    parent_rgba: &[u8],
    pw: usize,
    w: usize,
    start_y: usize,
    dst_band: &mut [u8],
    tables: &SrgbTables,
) {
    let row_bytes = pw * 4;
    let dst_row_bytes = w * 4;
    let band_rows = dst_band.len() / dst_row_bytes;
    let to_linear = &tables.to_linear;
    for row_offset in 0..band_rows {
        let y = start_y + row_offset;
        let src0 = &parent_rgba[(y * 2) * row_bytes..(y * 2 + 1) * row_bytes];
        let src1 = &parent_rgba[(y * 2 + 1) * row_bytes..(y * 2 + 2) * row_bytes];
        let dst_row = &mut dst_band[row_offset * dst_row_bytes..(row_offset + 1) * dst_row_bytes];
        for ((pair0, pair1), dst_px) in src0
            .as_chunks::<8>()
            .0
            .iter()
            .zip(src1.as_chunks::<8>().0.iter())
            .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
        {
            let r = (to_linear[usize::from(pair0[0])]
                + to_linear[usize::from(pair0[4])]
                + to_linear[usize::from(pair1[0])]
                + to_linear[usize::from(pair1[4])])
                * 0.25;
            let g = (to_linear[usize::from(pair0[1])]
                + to_linear[usize::from(pair0[5])]
                + to_linear[usize::from(pair1[1])]
                + to_linear[usize::from(pair1[5])])
                * 0.25;
            let b = (to_linear[usize::from(pair0[2])]
                + to_linear[usize::from(pair0[6])]
                + to_linear[usize::from(pair1[2])]
                + to_linear[usize::from(pair1[6])])
                * 0.25;
            dst_px[0] = encode_srgb_u8(r, tables);
            dst_px[1] = encode_srgb_u8(g, tables);
            dst_px[2] = encode_srgb_u8(b, tables);
            dst_px[3] = ((u32::from(pair0[3])
                + u32::from(pair0[7])
                + u32::from(pair1[3])
                + u32::from(pair1[7])
                + 2)
                >> 2) as u8;
        }
    }
}

fn mip_2x2_linear_rows(
    parent_rgba: &[u8],
    pw: usize,
    w: usize,
    start_y: usize,
    dst_band: &mut [u8],
) {
    let row_bytes = pw * 4;
    let dst_row_bytes = w * 4;
    let band_rows = dst_band.len() / dst_row_bytes;
    for row_offset in 0..band_rows {
        let y = start_y + row_offset;
        let src0 = &parent_rgba[(y * 2) * row_bytes..(y * 2 + 1) * row_bytes];
        let src1 = &parent_rgba[(y * 2 + 1) * row_bytes..(y * 2 + 2) * row_bytes];
        let dst_row = &mut dst_band[row_offset * dst_row_bytes..(row_offset + 1) * dst_row_bytes];
        for ((pair0, pair1), dst_px) in src0
            .as_chunks::<8>()
            .0
            .iter()
            .zip(src1.as_chunks::<8>().0.iter())
            .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
        {
            dst_px[0] = ((u32::from(pair0[0])
                + u32::from(pair0[4])
                + u32::from(pair1[0])
                + u32::from(pair1[4])
                + 2)
                >> 2) as u8;
            dst_px[1] = ((u32::from(pair0[1])
                + u32::from(pair0[5])
                + u32::from(pair1[1])
                + u32::from(pair1[5])
                + 2)
                >> 2) as u8;
            dst_px[2] = ((u32::from(pair0[2])
                + u32::from(pair0[6])
                + u32::from(pair1[2])
                + u32::from(pair1[6])
                + 2)
                >> 2) as u8;
            dst_px[3] = ((u32::from(pair0[3])
                + u32::from(pair0[7])
                + u32::from(pair1[3])
                + u32::from(pair1[7])
                + 2)
                >> 2) as u8;
        }
    }
}

fn mip_general_srgb_rows(
    parent_rgba: &[u8],
    [pw, ph]: [usize; 2],
    [w, h]: [usize; 2],
    start_y: usize,
    dst_band: &mut [u8],
    tables: &SrgbTables,
) {
    let dst_row_bytes = w * 4;
    let band_rows = dst_band.len() / dst_row_bytes;
    let to_linear = &tables.to_linear;
    for row_offset in 0..band_rows {
        let y = start_y + row_offset;
        let py0 = y * ph / h;
        let py1 = (y + 1) * ph / h;
        let dst_row = &mut dst_band[row_offset * dst_row_bytes..(row_offset + 1) * dst_row_bytes];
        for x in 0..w {
            let px0 = x * pw / w;
            let px1 = (x + 1) * pw / w;
            let mut sum = [0f32; 3];
            let mut alpha = 0u32;
            let mut count = 0u32;
            for py in py0..py1 {
                let row_off = py * pw;
                for px in px0..px1 {
                    let idx = (row_off + px) * 4;
                    let pixel = &parent_rgba[idx..idx + 4];
                    sum[0] += to_linear[pixel[0] as usize];
                    sum[1] += to_linear[pixel[1] as usize];
                    sum[2] += to_linear[pixel[2] as usize];
                    alpha += u32::from(pixel[3]);
                    count += 1;
                }
            }
            let inv_count = 1. / count as f32;
            let offset = x * 4;
            dst_row[offset] = encode_srgb_u8(sum[0] * inv_count, tables);
            dst_row[offset + 1] = encode_srgb_u8(sum[1] * inv_count, tables);
            dst_row[offset + 2] = encode_srgb_u8(sum[2] * inv_count, tables);
            dst_row[offset + 3] = ((alpha + count / 2) / count) as u8;
        }
    }
}

fn mip_general_linear_rows(
    parent_rgba: &[u8],
    pw: usize,
    ph: usize,
    w: usize,
    h: usize,
    start_y: usize,
    dst_band: &mut [u8],
) {
    let dst_row_bytes = w * 4;
    let band_rows = dst_band.len() / dst_row_bytes;
    for row_offset in 0..band_rows {
        let y = start_y + row_offset;
        let py0 = y * ph / h;
        let py1 = (y + 1) * ph / h;
        let dst_row = &mut dst_band[row_offset * dst_row_bytes..(row_offset + 1) * dst_row_bytes];
        for x in 0..w {
            let px0 = x * pw / w;
            let px1 = (x + 1) * pw / w;
            let mut sum = [0u32; 4];
            let mut count = 0u32;
            for py in py0..py1 {
                let row_off = py * pw;
                for px in px0..px1 {
                    let idx = (row_off + px) * 4;
                    let pixel = &parent_rgba[idx..idx + 4];
                    sum[0] += u32::from(pixel[0]);
                    sum[1] += u32::from(pixel[1]);
                    sum[2] += u32::from(pixel[2]);
                    sum[3] += u32::from(pixel[3]);
                    count += 1;
                }
            }
            let half = count / 2;
            let offset = x * 4;
            for c in 0..4 {
                dst_row[offset + c] = ((sum[c] + half) / count) as u8;
            }
        }
    }
}

fn from_rgba_with_encoding(
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    srgb: bool,
    known_has_alpha: Option<bool>,
) -> Image {
    from_rgba_with_encoding_impl(width, height, rgba, srgb, known_has_alpha, true)
}

fn from_rgba_with_encoding_impl(
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    srgb: bool,
    known_has_alpha: Option<bool>,
    allow_parallel: bool,
) -> Image {
    let has_alpha = known_has_alpha
        .unwrap_or_else(|| rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 255));
    let max_dim = width.max(height).max(1);
    let mut levels = Vec::with_capacity(max_dim.ilog2() as usize + 1);
    levels.push(Mip {
        width,
        height,
        rgba,
    });
    let tables = srgb.then(srgb_tables);
    let use_pool = allow_parallel && crate::parallel::worker_count() > 1;
    while levels.last().unwrap().width > 1 || levels.last().unwrap().height > 1 {
        let parent = levels.last().unwrap();
        let pw = parent.width as usize;
        let ph = parent.height as usize;
        let width = (parent.width / 2).max(1);
        let height = (parent.height / 2).max(1);
        let w = width as usize;
        let h = height as usize;
        let mut rgba = vec![0u8; w * h * 4];
        let parallel_level = use_pool && w.saturating_mul(h) >= PARALLEL_MIP_PIXELS && h >= 16;
        let min_rows = (16_384 / w.max(1)).clamp(4, 64);
        if pw == w * 2 && ph == h * 2 {
            // Exact 2x2 box-filter fast path: zero inner-loop divisions and zero powf().
            if let Some(tables) = tables {
                if parallel_level {
                    crate::parallel::for_each_row_band_mut(
                        &mut rgba,
                        h,
                        w * 4,
                        min_rows,
                        |start_y, band| {
                            mip_2x2_srgb_rows(&parent.rgba, pw, w, start_y, band, tables);
                        },
                    );
                } else {
                    mip_2x2_srgb_rows(&parent.rgba, pw, w, 0, &mut rgba, tables);
                }
            } else if parallel_level {
                crate::parallel::for_each_row_band_mut(
                    &mut rgba,
                    h,
                    w * 4,
                    min_rows,
                    |start_y, band| {
                        mip_2x2_linear_rows(&parent.rgba, pw, w, start_y, band);
                    },
                );
            } else {
                mip_2x2_linear_rows(&parent.rgba, pw, w, 0, &mut rgba);
            }
        } else if let Some(tables) = tables {
            if parallel_level {
                crate::parallel::for_each_row_band_mut(
                    &mut rgba,
                    h,
                    w * 4,
                    min_rows,
                    |start_y, band| {
                        mip_general_srgb_rows(
                            &parent.rgba,
                            [pw, ph],
                            [w, h],
                            start_y,
                            band,
                            tables,
                        );
                    },
                );
            } else {
                mip_general_srgb_rows(&parent.rgba, [pw, ph], [w, h], 0, &mut rgba, tables);
            }
        } else if parallel_level {
            crate::parallel::for_each_row_band_mut(
                &mut rgba,
                h,
                w * 4,
                min_rows,
                |start_y, band| {
                    mip_general_linear_rows(&parent.rgba, pw, ph, w, h, start_y, band);
                },
            );
        } else {
            mip_general_linear_rows(&parent.rgba, pw, ph, w, h, 0, &mut rgba);
        }
        levels.push(Mip {
            width,
            height,
            rgba,
        });
    }
    let mip_count = levels.len() as u32;
    Image {
        levels,
        has_alpha,
        mip_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sprite_sampler_enables_mipmaps_only_for_linear_filter() {
        let linear = Sampler::sprite(true);
        assert_eq!(linear.u, Wrap::Clamp);
        assert_eq!(linear.v, Wrap::Clamp);
        assert!(linear.mag_linear);
        assert!(linear.min_linear);
        assert!(linear.mip_linear);
        assert!(linear.mipmaps);

        let nearest = Sampler::sprite(false);
        assert_eq!(nearest.u, Wrap::Clamp);
        assert_eq!(nearest.v, Wrap::Clamp);
        assert!(!nearest.mag_linear);
        assert!(!nearest.min_linear);
        assert!(!nearest.mip_linear);
        assert!(!nearest.mipmaps);
    }

    #[test]
    fn decoded_sprite_image_generates_full_srgb_mip_chain() {
        let rgba = vec![255u8; 8 * 8 * 4];
        let image = from_rgba(8, 8, rgba);
        // 8x8 -> 4x4 -> 2x2 -> 1x1
        assert_eq!(image.levels.len(), 4);
        assert_eq!((image.levels[0].width, image.levels[0].height), (8, 8));
        assert_eq!((image.levels[3].width, image.levels[3].height), (1, 1));
    }

    #[test]
    fn srgb_threshold_lut_is_bit_exact_to_powf_reference() {
        let tables = srgb_tables();
        // Verify every exact ULP transition boundary for all 255 steps.
        for k in 1..=255usize {
            let t = tables.thresholds[k];
            assert_eq!(encode_srgb_u8(t, tables), k as u8);
            assert_eq!(encode_srgb_reference(t), k as u8);
            assert_eq!(encode_srgb_u8(t.next_down(), tables), k as u8 - 1);
            assert_eq!(encode_srgb_reference(t.next_down()), k as u8 - 1);
        }
        // Verify edge points, non-unit values, and NaN.
        for v in [
            f32::NAN,
            -1.0,
            -0.0,
            0.0f32,
            f32::from_bits(SRGB_BASE_BITS).next_down(),
            f32::from_bits(SRGB_BASE_BITS),
            f32::from_bits(SRGB_BASE_BITS).next_up(),
            0.0031308f32.next_down(),
            0.0031308,
            0.0031308f32.next_up(),
            0.5,
            1.0f32.next_down(),
            1.0,
            2.5,
        ] {
            assert_eq!(encode_srgb_u8(v, tables), encode_srgb_reference(v));
        }
        for a in 0..=255usize {
            for b in (0..=255usize).step_by(3) {
                let avg2 = (tables.to_linear[a] + tables.to_linear[b]) * 0.5;
                assert_eq!(encode_srgb_u8(avg2, tables), encode_srgb_reference(avg2));
                let c = (a * 3 + b * 7) & 255;
                let d = (a * 11 + b * 5 + 13) & 255;
                let avg4 = (tables.to_linear[a]
                    + tables.to_linear[b]
                    + tables.to_linear[c]
                    + tables.to_linear[d])
                    * 0.25;
                assert_eq!(encode_srgb_u8(avg4, tables), encode_srgb_reference(avg4));
            }
        }
    }

    #[test]
    fn mip_generation_handles_power_of_two_and_odd_dimensions() {
        let mut rgba = Vec::with_capacity(8 * 8 * 4);
        for i in 0..(8 * 8) {
            rgba.extend_from_slice(&[
                ((i * 17) & 255) as u8,
                ((i * 43 + 11) & 255) as u8,
                ((i * 89 + 5) & 255) as u8,
                if i % 5 == 0 { 128 } else { 255 },
            ]);
        }
        let srgb = from_rgba(8, 8, rgba.clone());
        let lin = linear_image(&srgb);
        assert!(srgb.has_alpha);
        assert!(lin.has_alpha);
        assert_eq!(srgb.levels.len(), 4);
        assert_eq!(lin.levels.len(), 4);
        // Verify level 1 (4x4) sRGB matches reference powf formula pixel-for-pixel.
        let tables = srgb_tables();
        for y in 0..4usize {
            for x in 0..4usize {
                let mut sum = [0f32; 3];
                let mut alpha = 0u32;
                for dy in 0..2 {
                    for dx in 0..2 {
                        let idx = ((y * 2 + dy) * 8 + (x * 2 + dx)) * 4;
                        for c in 0..3 {
                            sum[c] += tables.to_linear[rgba[idx + c] as usize];
                        }
                        alpha += u32::from(rgba[idx + 3]);
                    }
                }
                let out = (y * 4 + x) * 4;
                for (c, &channel_sum) in sum.iter().enumerate() {
                    assert_eq!(
                        srgb.levels[1].rgba[out + c],
                        encode_srgb_reference(channel_sum * 0.25)
                    );
                }
                assert_eq!(srgb.levels[1].rgba[out + 3], ((alpha + 2) >> 2) as u8);
            }
        }
        // Odd dimensions exercise the general non-2x2 path cleanly.
        let odd_rgba = vec![123u8; 7 * 5 * 4];
        let odd = from_rgba(7, 5, odd_rgba);
        assert_eq!((odd.levels[1].width, odd.levels[1].height), (3, 2));
        assert_eq!(
            (
                odd.levels.last().unwrap().width,
                odd.levels.last().unwrap().height
            ),
            (1, 1)
        );
    }

    #[test]
    fn parallel_mipmaps_match_sequential_bit_for_bit_for_srgb_linear_and_npot() {
        // Test both power-of-two (512x512 -> 256x256 = 65,536 px) and NPOT (514x514 -> 257x257)
        // in both sRGB and linear encodings.
        for (width, height) in [(512u32, 512u32), (514u32, 514u32)] {
            let mut base = Vec::with_capacity((width * height * 4) as usize);
            for y in 0..height {
                for x in 0..width {
                    base.push(((x.wrapping_mul(17) ^ y.wrapping_mul(31)) & 0xFF) as u8);
                    base.push(((x.wrapping_mul(7) + y.wrapping_mul(13)) & 0xFF) as u8);
                    base.push((((x ^ y).wrapping_mul(29)) & 0xFF) as u8);
                    base.push((((x + y * 3) % 251) as u8).saturating_add(4));
                }
            }
            for srgb in [true, false] {
                let seq =
                    from_rgba_with_encoding_impl(width, height, base.clone(), srgb, None, false);
                let par =
                    from_rgba_with_encoding_impl(width, height, base.clone(), srgb, None, true);
                assert_eq!(par.has_alpha, seq.has_alpha);
                assert_eq!(par.levels.len(), seq.levels.len());
                for (level, (a, b)) in par.levels.iter().zip(&seq.levels).enumerate() {
                    assert_eq!((a.width, a.height), (b.width, b.height), "level {level}");
                    assert_eq!(
                        a.rgba, b.rgba,
                        "mipmap bytes diverged at {width}x{height} srgb={srgb} level={level}"
                    );
                }
            }
        }
    }

    #[test]
    fn decoded_texture_admits_all_eight_ktx2_formats() {
        use engine_assets::moldpack::CompressedTextureFormat;
        use engine_assets::texture_encode::{
            encode_bc1_ktx2, encode_bc4_ktx2, encode_bc5_ktx2, encode_bc7_ktx2, encode_etc2_ktx2,
        };

        let mut rgba = Vec::with_capacity(16 * 16 * 4);
        for y in 0..16u32 {
            for x in 0..16u32 {
                rgba.extend_from_slice(&[
                    (x * 16) as u8,
                    (y * 16) as u8,
                    128,
                    if x < 8 { 64 } else { 255 },
                ]);
            }
        }

        let cases = [
            (
                encode_bc1_ktx2(16, 16, &rgba, true).unwrap(),
                CompressedTextureFormat::Bc1RgbaUnormSrgb,
                true,
            ),
            (
                encode_bc1_ktx2(16, 16, &rgba, false).unwrap(),
                CompressedTextureFormat::Bc1RgbaUnorm,
                true,
            ),
            (
                encode_bc4_ktx2(16, 16, &rgba).unwrap(),
                CompressedTextureFormat::Bc4RUnorm,
                false,
            ),
            (
                encode_bc5_ktx2(16, 16, &rgba).unwrap(),
                CompressedTextureFormat::Bc5RgUnorm,
                false,
            ),
            (
                encode_bc7_ktx2(16, 16, &rgba, true).unwrap(),
                CompressedTextureFormat::Bc7RgbaUnormSrgb,
                true,
            ),
            (
                encode_bc7_ktx2(16, 16, &rgba, false).unwrap(),
                CompressedTextureFormat::Bc7RgbaUnorm,
                true,
            ),
            (
                encode_etc2_ktx2(16, 16, &rgba, true).unwrap(),
                CompressedTextureFormat::Etc2Rgb8UnormSrgb,
                false,
            ),
            (
                encode_etc2_ktx2(16, 16, &rgba, false).unwrap(),
                CompressedTextureFormat::Etc2Rgb8Unorm,
                false,
            ),
        ];

        for (ktx2_bytes, expected_fmt, expected_alpha) in cases {
            let decoded = DecodedTexture::decode_any(&ktx2_bytes).expect("decode KTX2");
            assert!(decoded.is_compressed());
            assert_eq!(decoded.dimensions(), (16, 16));
            assert_eq!(decoded.mip_levels(), 5);
            assert_eq!(decoded.has_alpha(), expected_alpha);
            match decoded {
                DecodedTexture::Compressed(ktx) => {
                    assert_eq!(ktx.format, expected_fmt);
                    let fallback = ktx2_to_rgba_image(&ktx).expect("CPU fallback decode");
                    assert_eq!(fallback.levels.len(), 5);
                    assert_eq!(
                        (fallback.levels[0].width, fallback.levels[0].height),
                        (16, 16)
                    );
                }
                DecodedTexture::Rgba(_) => panic!("expected compressed texture"),
            }
        }
    }

    #[cfg(feature = "native")]
    #[test]
    fn pure_rust_bc7_rgba_alpha_ktx2_uploads_and_renders_on_native_gpu() {
        use crate::{PreparedTexture, SceneRenderer};
        use engine_assets::texture_encode::{
            TextureEncodeFormat, TextureEncodeOptions, encode_rgba_to_ktx2,
        };
        use engine_core::RenderEntity;

        // 64x64 RGBA texture: left half fully transparent (alpha = 0), right half bright emerald opaque (alpha = 255).
        let w = 64u32;
        let h = 64u32;
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _y in 0..h {
            for x in 0..w {
                if x < w / 2 {
                    rgba.extend_from_slice(&[240, 30, 30, 0]);
                } else {
                    rgba.extend_from_slice(&[30, 235, 90, 255]);
                }
            }
        }
        let encoded = encode_rgba_to_ktx2(
            w,
            h,
            &rgba,
            TextureEncodeOptions {
                format: TextureEncodeFormat::Bc7,
                srgb: true,
                ..Default::default()
            },
        )
        .expect("encode BC7 RGBA KTX2");
        assert!(encoded.has_alpha);

        let prepared = PreparedTexture::decode(&encoded.ktx2).expect("decode BC7 KTX2");
        assert!(prepared.is_compressed());

        let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
            .expect("native offscreen renderer");
        renderer.set_grid(false);
        renderer.set_gizmos(false);
        renderer
            .set_camera(
                r#"{"projection":"orthographic","target":[0,0,0],"yaw":0.0,"pitch":0.0,"distance":4.0,"ortho_height":2.4,"fov_y":0.8,"near":0.05,"far":100.0}"#,
            )
            .expect("set front camera");
        let tex_id = "bc70000000000000000000000000000000000000000000000000000000000001";
        let meta_json = renderer
            .import_prepared_texture(tex_id, prepared)
            .expect("upload BC7 KTX2 to native GPU");
        let meta: serde_json::Value = serde_json::from_str(&meta_json).expect("valid meta JSON");
        assert_eq!(meta["compressed"], true);
        assert_eq!(meta["has_alpha"], true);
        assert_eq!(meta["width"], 64);
        assert_eq!(meta["height"], 64);
        assert_eq!(meta["mip_levels"], 7);

        // Place a bright blue solid backdrop behind a foreground alpha-masked BC7 box.
        let backdrop: RenderEntity = serde_json::from_value(serde_json::json!({
            "id": "bc700000-0000-4000-8000-000000000001",
            "label": "backdrop",
            "kind": "box",
            "translation": [0.0, 0.0, -1.2],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [6.0, 6.0, 0.2],
            "color": [0.1, 0.35, 1.0],
            "roughness": 0.9,
            "metallic": 0.0,
            "role": "object",
            "active": true
        }))
        .unwrap();
        let foreground: RenderEntity = serde_json::from_value(serde_json::json!({
            "id": "bc700000-0000-4000-8000-000000000002",
            "label": "bc7_alpha_cutout",
            "kind": "box",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [2.4, 2.4, 0.2],
            "color": [1.0, 1.0, 1.0],
            "color_texture": tex_id,
            "material_features": {
                "alpha_mode": "mask",
                "alpha_cutoff": 0.5
            },
            "roughness": 0.7,
            "metallic": 0.0,
            "role": "object",
            "active": true
        }))
        .unwrap();

        renderer
            .draw_entities(&[backdrop, foreground], &[])
            .expect("render BC7 RGBA alpha texture on native GPU");
        let frame = renderer.capture_rgba().expect("capture rendered frame");

        // Verify both green-dominant (opaque BC7 right half) and blue-dominant (backdrop visible
        // through transparent BC7 left half) pixels exist, and red (alpha=0) pixels were discarded.
        let mut green_pixels = 0usize;
        let mut blue_pixels = 0usize;
        let mut red_pixels = 0usize;
        for px in frame.rgba.as_chunks::<4>().0 {
            if px[1] > px[0].saturating_add(30) && px[1] > px[2].saturating_add(20) {
                green_pixels += 1;
            }
            if px[2] > px[0].saturating_add(30) && px[2] > px[1].saturating_add(15) {
                blue_pixels += 1;
            }
            if px[0] > px[1].saturating_add(40) && px[0] > px[2].saturating_add(40) {
                red_pixels += 1;
            }
        }
        assert!(
            green_pixels > 500,
            "Expected opaque emerald pixels from BC7 RGBA right half, got {green_pixels}"
        );
        assert!(
            blue_pixels > 500,
            "Expected blue backdrop visible through BC7 alpha=0 cutout, got {blue_pixels}"
        );
        assert_eq!(
            red_pixels, 0,
            "Transparent alpha=0 red pixels in BC7 left half must be discarded by GPU alpha-mask"
        );
    }
}
