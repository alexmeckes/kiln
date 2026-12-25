//! Bounded, read-only admission of standalone texture bytes.

use crate::Diagnostic;
use image::{ImageDecoder, ImageFormat, ImageReader};
use serde::{Deserialize, Serialize};
use std::io::Cursor;

const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_DIMENSION: u32 = 4096;
const MAX_PIXELS: u64 = 4_194_304;
const MAX_DECODE_ALLOCATION: u64 = 64 * 1024 * 1024;

/// Validated dimensions and encoding of an independently decoded texture.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TextureInspection {
    pub width: u32,
    pub height: u32,
    /// The actual byte encoding: `png` or `jpeg`, independent of a file extension.
    pub format: String,
}

/// Decoded 8-bit RGBA image bytes paired with validated texture metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedTextureRgba {
    pub width: u32,
    pub height: u32,
    /// The actual byte encoding: `png` or `jpeg`, independent of a file extension.
    pub format: String,
    pub rgba: Vec<u8>,
}

/// Fully decode a bounded PNG/JPEG without storing it or creating runtime state.
///
/// Admission follows shared GLB texture bounds: at most 16 MiB encoded, 4096 per
/// axis, 4,194,304 pixels, eight-bit channels and a 64 MiB decoder allocation limit.
/// The returned dimensions are useful for rejecting updates that would change an
/// authored atlas's meaning. Decoded pixels are discarded before returning.
pub fn inspect_texture(bytes: &[u8]) -> Result<TextureInspection, Vec<Diagnostic>> {
    decode_dynamic_image(bytes)
        .map(|(info, _)| info)
        .map_err(|diagnostic| vec![diagnostic])
}

/// Fully decode a bounded PNG or JPEG byte slice into canonical 8-bit RGBA pixels.
pub fn decode_texture_rgba(bytes: &[u8]) -> Result<DecodedTextureRgba, Vec<Diagnostic>> {
    decode_texture(bytes)
        .map(|(info, img)| DecodedTextureRgba {
            width: info.width,
            height: info.height,
            format: info.format,
            rgba: img.into_raw(),
        })
        .map_err(|diagnostic| vec![diagnostic])
}

pub(crate) fn decode_texture(
    bytes: &[u8],
) -> Result<(TextureInspection, image::RgbaImage), Diagnostic> {
    let (info, image) = decode_dynamic_image(bytes)?;
    Ok((info, image.into_rgba8()))
}

fn decode_dynamic_image(
    bytes: &[u8],
) -> Result<(TextureInspection, image::DynamicImage), Diagnostic> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(Diagnostic::new(
            "image_encoding",
            "/image",
            "Encoded texture exceeds 16 MiB",
        ));
    }
    let (format, name) = match image::guess_format(bytes) {
        Ok(ImageFormat::Png) => (ImageFormat::Png, "png"),
        Ok(ImageFormat::Jpeg) => (ImageFormat::Jpeg, "jpeg"),
        _ => {
            return Err(Diagnostic::new(
                "image_encoding",
                "/image",
                "Only PNG and JPEG texture encodings are supported",
            ));
        }
    };
    // Pixel decoding can stop before the container's terminal marker, and JPEG
    // decoding may tolerate a missing EOI. Reject such truncated files explicitly.
    let complete = match format {
        ImageFormat::Png => bytes.ends_with(b"\0\0\0\0IEND\xaeB`\x82"),
        ImageFormat::Jpeg => bytes.ends_with(&[0xff, 0xd9]),
        _ => unreachable!("Only PNG/JPEG were admitted"),
    };
    if !complete {
        return Err(Diagnostic::new(
            "image_decode",
            "/image",
            "Texture is missing its complete terminal PNG/JPEG marker",
        ));
    }

    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOCATION);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(decode_error)?;
    let (width, height) = decoder.dimensions();
    if width == 0
        || height == 0
        || width > MAX_DIMENSION
        || height > MAX_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(Diagnostic::new(
            "image_dimensions",
            "/image",
            "Texture exceeds 4096 per axis or 4194304 pixels, or has an empty dimension",
        ));
    }
    if !matches!(
        decoder.color_type(),
        image::ColorType::L8
            | image::ColorType::La8
            | image::ColorType::Rgb8
            | image::ColorType::Rgba8
    ) {
        return Err(Diagnostic::new(
            "image_channels",
            "/image",
            "Only 8-bit PNG/JPEG channels are supported",
        ));
    }
    // Inspecting headers alone would accept corrupt pixel streams and publish a
    // candidate that only fails later when the player attempts to decode it.
    let decoded = image::DynamicImage::from_decoder(decoder).map_err(decode_error)?;
    Ok((
        TextureInspection {
            width,
            height,
            format: name.into(),
        },
        decoded,
    ))
}

#[cold]
#[inline(never)]
fn decode_error(error: image::ImageError) -> Diagnostic {
    let code = if matches!(error, image::ImageError::Limits(_)) {
        "image_dimensions"
    } else {
        "image_decode"
    };
    Diagnostic::with_message(code, "/image", error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut output = Cursor::new(Vec::new());
        RgbaImage::from_pixel(width, height, Rgba([32, 96, 192, 128]))
            .write_to(&mut output, ImageFormat::Png)
            .unwrap();
        output.into_inner()
    }

    #[test]
    fn valid_png_and_jpeg_are_fully_decoded_and_report_their_actual_format() {
        assert_eq!(
            inspect_texture(&png(3, 2)).unwrap(),
            TextureInspection {
                width: 3,
                height: 2,
                format: "png".into()
            }
        );
        let mut jpeg = Cursor::new(Vec::new());
        RgbImage::from_pixel(2, 3, Rgb([40, 80, 120]))
            .write_to(&mut jpeg, ImageFormat::Jpeg)
            .unwrap();
        let result = inspect_texture(jpeg.get_ref()).unwrap();
        assert_eq!(result.width, 2);
        assert_eq!(result.height, 3);
        assert_eq!(result.format, "jpeg");
        assert_eq!(serde_json::to_value(result).unwrap()["format"], "jpeg");
        let last = jpeg.get_ref().len() - 1;
        assert_eq!(
            inspect_texture(&jpeg.get_ref()[..last]).unwrap_err()[0].code,
            "image_decode"
        );
    }

    #[test]
    fn truncated_and_corrupt_png_data_fail_even_when_dimensions_are_available() {
        let bytes = png(8, 8);
        for removed in [1, 8, 16, bytes.len() / 2] {
            let error = inspect_texture(&bytes[..bytes.len() - removed]).unwrap_err();
            assert_eq!(error[0].code, "image_decode");
            assert_eq!(error[0].path, "/image");
        }
        let mut corrupt = bytes;
        let idat = corrupt
            .windows(4)
            .position(|window| window == b"IDAT")
            .unwrap();
        corrupt[idat + 4] ^= 0xff;
        assert_eq!(
            inspect_texture(&corrupt).unwrap_err()[0].code,
            "image_decode"
        );
    }

    #[test]
    fn encoded_size_and_dimension_budgets_are_enforced() {
        assert_eq!(inspect_texture(&png(4096, 1)).unwrap().width, 4096);
        assert_eq!(
            inspect_texture(&png(4097, 1)).unwrap_err()[0].code,
            "image_dimensions"
        );
        assert_eq!(
            inspect_texture(&png(2049, 2048)).unwrap_err()[0].code,
            "image_dimensions"
        );
        let oversized = vec![0; MAX_IMAGE_BYTES + 1];
        assert_eq!(
            inspect_texture(&oversized).unwrap_err()[0].code,
            "image_encoding"
        );
    }

    #[test]
    fn unsupported_formats_and_sixteen_bit_channels_are_rejected() {
        for bytes in [
            b"GIF89a".as_slice(),
            b"BMnot a supported texture",
            b"not an image",
            &[],
        ] {
            assert_eq!(
                inspect_texture(bytes).unwrap_err()[0].code,
                "image_encoding"
            );
        }
        let mut output = Cursor::new(Vec::new());
        image::ImageBuffer::<image::Luma<u16>, Vec<u16>>::from_pixel(1, 1, image::Luma([1024]))
            .write_to(&mut output, ImageFormat::Png)
            .unwrap();
        assert_eq!(
            inspect_texture(output.get_ref()).unwrap_err()[0].code,
            "image_channels"
        );
    }
}

/// Admit the bounded sRGB toon atlas independently of GPU upload.
pub fn inspect_toon_palette(
    bytes: &[u8],
    threshold_count: usize,
) -> Result<TextureInspection, Vec<Diagnostic>> {
    let info = inspect_texture(bytes)?;
    if !(2..=8).contains(&threshold_count)
        || info.width as usize != threshold_count
        || !(1..=256).contains(&info.height)
    {
        return Err(vec![Diagnostic::new(
            "toon_palette_dimensions",
            "/image",
            "Toon palette width must equal its 2..8 thresholds and height must be 1..256",
        )]);
    }
    Ok(info)
}

#[cfg(test)]
mod toon_tests {
    use super::*;
    use image::ImageEncoder;
    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(
                &vec![255; (width * height * 4) as usize],
                width,
                height,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        bytes
    }
    #[test]
    fn palette_dimensions_are_admitted_on_cpu() {
        assert!(inspect_toon_palette(&png(2, 1), 2).is_ok());
        assert!(inspect_toon_palette(&png(8, 256), 8).is_ok());
        for (w, h, n) in [(3, 1, 2), (2, 257, 2), (1, 1, 1), (9, 1, 9)] {
            assert!(inspect_toon_palette(&png(w, h), n).is_err());
        }
        assert!(inspect_toon_palette(b"missing image", 2).is_err());
    }
}
