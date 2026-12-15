use crate::*;
use image::{ImageDecoder, ImageFormat, ImageReader};
use std::{collections::BTreeSet, io::Cursor};

const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_TEXTURE_BYTES: usize = 128 * 1024 * 1024;
const MAX_DIMENSION: u32 = 4096;

#[cold]
#[inline(never)]
fn image_decode_err(index: usize, error: image::ImageError) -> Diagnostic {
    Diagnostic::owned(
        "image_decode",
        format!("/images/{index}"),
        error.to_string(),
    )
}

pub(crate) fn read(
    document: &gltf::Document,
    blob: &[u8],
    asset: &mut CharacterAsset,
) -> ParseResult<()> {
    for image in document.images() {
        if !matches!(image.source(), gltf::image::Source::View { .. }) {
            return Err(Diagnostic::indexed(
                "external_image",
                "images",
                image.index(),
                "Images must be embedded PNG/JPEG buffer views; URIs are unsupported",
            ));
        }
    }
    let required: BTreeSet<_> = asset
        .primitives
        .iter()
        .flat_map(|p| p.material.texture_indices())
        .collect();
    if required.len() > 128 {
        return Err(Diagnostic::new(
            "texture_budget",
            "/textures",
            "At most 128 sampled textures are supported",
        ));
    }
    let mut reserved = 0usize;
    for texture in document
        .textures()
        .filter(|t| required.contains(&t.index()))
    {
        let image = texture.source();
        let index = image.index();
        if !asset.images.contains_key(&index) {
            if asset.images.len() >= 64 {
                return Err(Diagnostic::new(
                    "image_budget",
                    "/images",
                    "At most 64 decoded images are supported",
                ));
            }
            let (view, mime) = match image.source() {
                gltf::image::Source::View { view, mime_type } => (view, mime_type),
                _ => unreachable!("Validated embedded images"),
            };
            let expected = match mime {
                "image/png" => ImageFormat::Png,
                "image/jpeg" => ImageFormat::Jpeg,
                _ => {
                    return Err(Diagnostic::indexed(
                        "image_mime",
                        "images",
                        index,
                        "Only image/png and image/jpeg are supported",
                    ));
                }
            };
            let bytes = &blob[view.offset()..view.offset() + view.length()];
            if bytes.len() > MAX_IMAGE_BYTES || image::guess_format(bytes).ok() != Some(expected) {
                return Err(Diagnostic::indexed(
                    "image_encoding",
                    "images",
                    index,
                    "Image exceeds 16 MiB or bytes do not match declared MIME",
                ));
            }
            let mut reader = ImageReader::with_format(Cursor::new(bytes), expected);
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(MAX_DIMENSION);
            limits.max_image_height = Some(MAX_DIMENSION);
            limits.max_alloc = Some(64 * 1024 * 1024);
            reader.limits(limits);
            let decoder = reader
                .into_decoder()
                .map_err(|e| image_decode_err(index, e))?;
            let (width, height) = decoder.dimensions();
            if width == 0
                || height == 0
                || width > MAX_DIMENSION
                || height > MAX_DIMENSION
                || u64::from(width) * u64::from(height) * 4 > MAX_IMAGE_BYTES as u64
            {
                return Err(Diagnostic::indexed(
                    "image_dimensions",
                    "images",
                    index,
                    "Image exceeds 4096 dimension or 4194304 pixels",
                ));
            }
            // Reserve the entire eventual mip pyramid before decoding even though
            // the shared result contains only its base level. Browser upload can
            // therefore retain the existing 128 MiB texture-cache contract.
            let (mut w, mut h) = (width, height);
            loop {
                reserved += (w * h * 4) as usize;
                if w == 1 && h == 1 {
                    break;
                }
                w = (w / 2).max(1);
                h = (h / 2).max(1);
            }
            if reserved > MAX_TEXTURE_BYTES {
                return Err(Diagnostic::new(
                    "decoded_texture_budget",
                    "/images",
                    "Decoded image mip pyramids exceed 128 MiB",
                ));
            }
            if !matches!(
                decoder.color_type(),
                image::ColorType::L8
                    | image::ColorType::La8
                    | image::ColorType::Rgb8
                    | image::ColorType::Rgba8
            ) {
                return Err(Diagnostic::indexed(
                    "image_channels",
                    "images",
                    index,
                    "Only 8-bit PNG/JPEG channels are supported",
                ));
            }
            let rgba = image::DynamicImage::from_decoder(decoder)
                .map_err(|e| image_decode_err(index, e))?
                .into_rgba8()
                .into_raw();
            asset.images.insert(
                index,
                Image {
                    mime_type: mime.into(),
                    width,
                    height,
                    rgba,
                },
            );
        }
        asset.textures.insert(
            texture.index(),
            Texture {
                image: index,
                sampler: sampler(texture.sampler()),
            },
        );
    }
    Ok(())
}
fn sampler(value: gltf::texture::Sampler<'_>) -> Sampler {
    use gltf::texture::{MagFilter, MinFilter, WrappingMode};
    let wrap = |value| match value {
        WrappingMode::Repeat => Wrap::Repeat,
        WrappingMode::MirroredRepeat => Wrap::Mirror,
        WrappingMode::ClampToEdge => Wrap::Clamp,
    };
    let min = value.min_filter().unwrap_or(MinFilter::LinearMipmapLinear);
    Sampler {
        u: wrap(value.wrap_s()),
        v: wrap(value.wrap_t()),
        mag_linear: value.mag_filter() != Some(MagFilter::Nearest),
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
