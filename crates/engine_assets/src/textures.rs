use crate::*;
use image::{ImageDecoder, ImageFormat, ImageReader};
use std::{collections::BTreeSet, io::Cursor};

const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_DECODED_BYTES: usize = 64 * 1024 * 1024;
const MAX_TEXTURE_BYTES: usize = 512 * 1024 * 1024;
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

fn check_reserved(bytes: usize) -> ParseResult<()> {
    if bytes > MAX_TEXTURE_BYTES {
        return Err(Diagnostic::owned(
            "decoded_texture_budget",
            "/images".to_owned(),
            format!(
                "Decoded image mip pyramids ({:.1} MiB) exceed {} MiB",
                bytes as f64 / (1024.0 * 1024.0),
                MAX_TEXTURE_BYTES / (1024 * 1024)
            ),
        ));
    }
    Ok(())
}

/// Images that some material reads as color, and those one reads as linear data.
fn image_uses(document: &gltf::Document, asset: &CharacterAsset) -> [BTreeSet<usize>; 2] {
    let images: Vec<_> = document.textures().map(|t| t.source().index()).collect();
    let of = |slots: fn(&Material) -> Vec<Option<usize>>| {
        asset
            .primitives
            .iter()
            .flat_map(|p| slots(&p.material))
            .flatten()
            .map(|texture| images[texture])
            .collect()
    };
    [
        of(|m| vec![m.color_texture, m.emissive_texture]),
        of(|m| {
            vec![
                m.normal_texture,
                m.metallic_roughness_texture,
                m.occlusion_texture,
            ]
        }),
    ]
}

/// Admit a block-compressed image exactly as authored: BC1, BC4, BC5, BC7, or ETC2,
/// whole 4x4 blocks, and every mip, since compressed levels are never generated here.
/// The container's color space must be the one its materials read, because the
/// GPU decodes by format and no second copy is kept.
fn compressed(
    index: usize,
    bytes: &[u8],
    [color, data]: &[BTreeSet<usize>; 2],
) -> ParseResult<moldpack::Ktx2Texture> {
    use moldpack::CompressedTextureFormat::{
        Bc1RgbaUnorm, Bc1RgbaUnormSrgb, Bc4RUnorm, Bc5RgUnorm, Bc7RgbaUnorm, Bc7RgbaUnormSrgb,
        Etc2Rgb8Unorm, Etc2Rgb8UnormSrgb,
    };
    let refuse = |code: &str, why: String| Diagnostic::indexed(code, "images", index, &why);
    let ktx = moldpack::parse_ktx2(bytes).map_err(|e| refuse("image_encoding", e))?;
    if !matches!(
        ktx.format,
        Bc1RgbaUnormSrgb
            | Bc1RgbaUnorm
            | Bc4RUnorm
            | Bc5RgUnorm
            | Bc7RgbaUnormSrgb
            | Bc7RgbaUnorm
            | Etc2Rgb8UnormSrgb
            | Etc2Rgb8Unorm
    ) {
        return Err(refuse(
            "image_channels",
            "Embedded KTX2 images must be BC1, BC4, BC5, BC7, or ETC2".into(),
        ));
    }
    let srgb = ktx.format.is_srgb();
    if (color.contains(&index) && !srgb) || (data.contains(&index) && srgb) {
        return Err(refuse(
            "image_color_space",
            "KTX2 base color and emissive images must be sRGB; normal, metallic-roughness and occlusion images must be UNORM".into(),
        ));
    }
    if ktx.width > MAX_DIMENSION || ktx.height > MAX_DIMENSION || !ktx.is_block_aligned() {
        return Err(refuse(
            "image_dimensions",
            "KTX2 dimensions must be multiples of 4, at most 4096".into(),
        ));
    }
    let full = 32 - ktx.width.max(ktx.height).leading_zeros();
    if ktx.levels.len() != full as usize {
        return Err(refuse(
            "image_mips",
            format!("KTX2 image needs its complete {full}-level mip pyramid"),
        ));
    }
    Ok(ktx)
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
                "Images must be embedded PNG/JPEG/KTX2 buffer views; URIs are unsupported",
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
    struct PendingDecode<'a> {
        index: usize,
        mime: &'a str,
        format: ImageFormat,
        width: u32,
        height: u32,
        bytes: &'a [u8],
    }

    let uses = image_uses(document, asset);
    let mut reserved = 0usize;
    let mut queued_images = BTreeSet::new();
    let mut pending = Vec::new();
    for texture in document
        .textures()
        .filter(|t| required.contains(&t.index()))
    {
        let image = texture.source();
        let index = image.index();
        if queued_images.insert(index) {
            if queued_images.len() > 64 {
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
            if mime == "image/ktx2" {
                let bytes = &blob[view.offset()..view.offset() + view.length()];
                let ktx = compressed(index, bytes, &uses)?;
                // The renderer charges the decoded size on adapters without BC support.
                reserved += ktx.gpu_bytes();
                check_reserved(reserved)?;
                asset.compressed_images.insert(index, ktx);
                asset.textures.insert(
                    texture.index(),
                    Texture {
                        image: index,
                        sampler: sampler(texture.sampler()),
                    },
                );
                continue;
            }
            let expected = match mime {
                "image/png" => ImageFormat::Png,
                "image/jpeg" => ImageFormat::Jpeg,
                _ => {
                    return Err(Diagnostic::indexed(
                        "image_mime",
                        "images",
                        index,
                        "Only image/png, image/jpeg and image/ktx2 are supported",
                    ));
                }
            };
            let bytes = &blob[view.offset()..view.offset() + view.length()];
            if bytes.len() > MAX_IMAGE_BYTES || image::guess_format(bytes).ok() != Some(expected) {
                return Err(Diagnostic::indexed(
                    "image_encoding",
                    "images",
                    index,
                    "Image exceeds 32 MiB or bytes do not match declared MIME",
                ));
            }
            let mut reader = ImageReader::with_format(Cursor::new(bytes), expected);
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(MAX_DIMENSION);
            limits.max_image_height = Some(MAX_DIMENSION);
            limits.max_alloc = Some(128 * 1024 * 1024);
            reader.limits(limits);
            let decoder = reader
                .into_decoder()
                .map_err(|e| image_decode_err(index, e))?;
            let (width, height) = decoder.dimensions();
            if width == 0
                || height == 0
                || width > MAX_DIMENSION
                || height > MAX_DIMENSION
                || u64::from(width) * u64::from(height) * 4 > MAX_DECODED_BYTES as u64
            {
                return Err(Diagnostic::indexed(
                    "image_dimensions",
                    "images",
                    index,
                    "Image exceeds 4096 dimension or 16,777,216 pixels (64 MiB RGBA8)",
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
            check_reserved(reserved)?;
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
            pending.push(PendingDecode {
                index,
                mime,
                format: expected,
                width,
                height,
                bytes,
            });
        }
        asset.textures.insert(
            texture.index(),
            Texture {
                image: index,
                sampler: sampler(texture.sampler()),
            },
        );
    }

    let decode_one = |item: &PendingDecode<'_>| -> ParseResult<(usize, Image)> {
        let mut reader = ImageReader::with_format(Cursor::new(item.bytes), item.format);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_DIMENSION);
        limits.max_image_height = Some(MAX_DIMENSION);
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        let decoder = reader
            .into_decoder()
            .map_err(|e| image_decode_err(item.index, e))?;
        let rgba = image::DynamicImage::from_decoder(decoder)
            .map_err(|e| image_decode_err(item.index, e))?
            .into_rgba8()
            .into_raw();
        Ok((
            item.index,
            Image {
                mime_type: item.mime.into(),
                width: item.width,
                height: item.height,
                rgba,
            },
        ))
    };

    if pending.len() >= 2 && crate::parallel::worker_count() > 1 {
        let chunks = crate::parallel::try_map_chunks(
            pending.len(),
            1,
            |start, end| -> ParseResult<Vec<(usize, Image)>> {
                let mut decoded = Vec::with_capacity(end - start);
                for item in &pending[start..end] {
                    decoded.push(decode_one(item)?);
                }
                Ok(decoded)
            },
        )?;
        for chunk in chunks {
            for (index, img) in chunk {
                asset.images.insert(index, img);
            }
        }
    } else {
        for item in &pending {
            let (index, img) = decode_one(item)?;
            asset.images.insert(index, img);
        }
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
