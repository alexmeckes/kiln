//! Bounded, host-independent texture decoding. Color images and mip levels stay in sRGB.
use image::{ImageDecoder, ImageFormat, ImageReader};
use std::io::Cursor;

pub(super) const MAX_SOURCE_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_DECODED_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_TEXTURE_CACHE_BYTES: usize = 128 * 1024 * 1024;
pub(super) const MAX_DIMENSION: u32 = 4096;

pub(super) struct Mip {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}
pub(super) struct Image {
    pub levels: Vec<Mip>,
    pub has_alpha: bool,
}
impl Image {
    pub fn bytes(&self) -> usize {
        self.levels.iter().map(|level| level.rgba.len()).sum()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Wrap {
    Repeat,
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

pub(super) fn decode(bytes: &[u8]) -> Result<Image, String> {
    decode_with_budget(bytes, MAX_TEXTURE_CACHE_BYTES)
}
pub(super) fn decode_with_budget(bytes: &[u8], budget: usize) -> Result<Image, String> {
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err("Texture exceeds 16 MiB encoded limit".into());
    }
    let format = image::guess_format(bytes).map_err(|e| format!("Invalid texture: {e}"))?;
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
        return Err("Textures must be PNG or JPEG".into());
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader
        .into_decoder()
        .map_err(|e| format!("Invalid texture header: {e}"))?;
    let (width, height) = decoder.dimensions();
    let rgba_bytes = u64::from(width) * u64::from(height) * 4;
    if width == 0
        || height == 0
        || width > MAX_DIMENSION
        || height > MAX_DIMENSION
        || rgba_bytes > MAX_DECODED_BYTES as u64
    {
        return Err("Texture exceeds 4096 dimension or 4,194,304 pixel limit".into());
    }
    let mut mip_bytes = 0usize;
    let (mut w, mut h) = (width, height);
    loop {
        mip_bytes += (w * h * 4) as usize;
        if w == 1 && h == 1 {
            break;
        }
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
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
        .map_err(|e| format!("Texture decode failed: {e}"))?
        .into_rgba8()
        .into_raw();
    Ok(from_rgba(width, height, rgba))
}

pub(super) fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Image {
    from_rgba_with_encoding(width, height, rgba, true)
}

/// Data maps must be averaged as linear channel values, not decoded as sRGB.
pub(super) fn linear_image(image: &Image) -> Image {
    let base = &image.levels[0];
    from_rgba_with_encoding(base.width, base.height, base.rgba.clone(), false)
}

fn from_rgba_with_encoding(width: u32, height: u32, rgba: Vec<u8>, srgb: bool) -> Image {
    let has_alpha = rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 255);
    let mut levels = vec![Mip {
        width,
        height,
        rgba,
    }];
    let linear: [f32; 256] = std::array::from_fn(|v| {
        let x = v as f32 / 255.;
        if !srgb {
            x
        } else if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    });
    while levels.last().unwrap().width > 1 || levels.last().unwrap().height > 1 {
        let parent = levels.last().unwrap();
        let width = (parent.width / 2).max(1);
        let height = (parent.height / 2).max(1);
        let mut rgba = vec![0; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let mut sum = [0.; 4];
                let mut count = 0.;
                for py in y * parent.height / height..(y + 1) * parent.height / height {
                    for px in x * parent.width / width..(x + 1) * parent.width / width {
                        let pixel = &parent.rgba[((py * parent.width + px) * 4) as usize..];
                        for c in 0..3 {
                            sum[c] += linear[pixel[c] as usize];
                        }
                        sum[3] += pixel[3] as f32 / 255.;
                        count += 1.;
                    }
                }
                let offset = ((y * width + x) * 4) as usize;
                for c in 0..3 {
                    let value = sum[c] / count;
                    let encoded = if !srgb {
                        value
                    } else if value <= 0.0031308 {
                        value * 12.92
                    } else {
                        1.055 * value.powf(1. / 2.4) - 0.055
                    };
                    rgba[offset + c] = (encoded * 255.).round().clamp(0., 255.) as u8;
                }
                rgba[offset + 3] = (sum[3] / count * 255.).round() as u8;
            }
        }
        levels.push(Mip {
            width,
            height,
            rgba,
        });
    }
    Image { levels, has_alpha }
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
}
