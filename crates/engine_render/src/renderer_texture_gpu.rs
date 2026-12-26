use super::texture::{Image, Sampler, Wrap};
use engine_assets::moldpack::CompressedTextureFormat;

pub(super) fn wgpu_compressed_format(format: CompressedTextureFormat) -> wgpu::TextureFormat {
    match format {
        CompressedTextureFormat::Bc1RgbaUnormSrgb => wgpu::TextureFormat::Bc1RgbaUnormSrgb,
        CompressedTextureFormat::Bc1RgbaUnorm => wgpu::TextureFormat::Bc1RgbaUnorm,
        CompressedTextureFormat::Bc4RUnorm => wgpu::TextureFormat::Bc4RUnorm,
        CompressedTextureFormat::Bc5RgUnorm => wgpu::TextureFormat::Bc5RgUnorm,
        CompressedTextureFormat::Bc7RgbaUnormSrgb => wgpu::TextureFormat::Bc7RgbaUnormSrgb,
        CompressedTextureFormat::Bc7RgbaUnorm => wgpu::TextureFormat::Bc7RgbaUnorm,
        CompressedTextureFormat::Etc2Rgb8UnormSrgb => wgpu::TextureFormat::Etc2Rgb8UnormSrgb,
        CompressedTextureFormat::Etc2Rgb8Unorm => wgpu::TextureFormat::Etc2Rgb8Unorm,
    }
}

pub(super) fn compressed_linear_alias_format(
    format: CompressedTextureFormat,
) -> Option<wgpu::TextureFormat> {
    match format {
        CompressedTextureFormat::Bc1RgbaUnormSrgb => Some(wgpu::TextureFormat::Bc1RgbaUnorm),
        CompressedTextureFormat::Bc7RgbaUnormSrgb => Some(wgpu::TextureFormat::Bc7RgbaUnorm),
        CompressedTextureFormat::Etc2Rgb8UnormSrgb => Some(wgpu::TextureFormat::Etc2Rgb8Unorm),
        _ => None,
    }
}

pub(super) fn compressed_view_formats(
    format: CompressedTextureFormat,
    view_formats_supported: bool,
) -> &'static [wgpu::TextureFormat] {
    const BC1_ALIASED: &[wgpu::TextureFormat] = &[wgpu::TextureFormat::Bc1RgbaUnorm];
    const BC7_ALIASED: &[wgpu::TextureFormat] = &[wgpu::TextureFormat::Bc7RgbaUnorm];
    const ETC2_ALIASED: &[wgpu::TextureFormat] = &[wgpu::TextureFormat::Etc2Rgb8Unorm];
    if !view_formats_supported {
        return &[];
    }
    match format {
        CompressedTextureFormat::Bc1RgbaUnormSrgb => BC1_ALIASED,
        CompressedTextureFormat::Bc7RgbaUnormSrgb => BC7_ALIASED,
        CompressedTextureFormat::Etc2Rgb8UnormSrgb => ETC2_ALIASED,
        _ => &[],
    }
}

pub(super) fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Base color texture and sampler"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

pub(super) fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &Image,
) -> wgpu::TextureView {
    upload_encoded(device, queue, image, true)
}

pub(super) fn upload_aliased(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &Image,
) -> (wgpu::TextureView, wgpu::TextureView) {
    upload_aliased_with_mipmaps(device, queue, image, None)
}

pub(super) fn upload_aliased_with_mipmaps(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &Image,
    gpu_mipmaps: Option<(
        &mut crate::gpu_mipmaps::GpuMipmapGenerator,
        &mut crate::shader_cache::ShaderModuleCache,
    )>,
) -> (wgpu::TextureView, wgpu::TextureView) {
    let mut encoder = None;
    let views =
        upload_aliased_with_mipmaps_batched(device, queue, image, gpu_mipmaps, &mut encoder);
    if let Some(enc) = encoder {
        queue.submit([enc.finish()]);
    }
    views
}

pub(super) fn upload_aliased_with_mipmaps_batched(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &Image,
    gpu_mipmaps: Option<(
        &mut crate::gpu_mipmaps::GpuMipmapGenerator,
        &mut crate::shader_cache::ShaderModuleCache,
    )>,
    shared_encoder: &mut Option<wgpu::CommandEncoder>,
) -> (wgpu::TextureView, wgpu::TextureView) {
    let first = &image.levels[0];
    let needs_gpu_mips = image.needs_gpu_mipmaps() && gpu_mipmaps.is_some();
    let mip_level_count = if needs_gpu_mips {
        image.mip_count
    } else {
        image.levels.len() as u32
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Material image with sRGB/linear view aliasing"),
        size: wgpu::Extent3d {
            width: first.width,
            height: first.height,
            depth_or_array_layers: 1,
        },
        mip_level_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | if needs_gpu_mips {
                wgpu::TextureUsages::RENDER_ATTACHMENT
            } else {
                wgpu::TextureUsages::empty()
            },
        view_formats: &[wgpu::TextureFormat::Rgba8Unorm],
    });
    for (level, mip) in image.levels.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &mip.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(mip.width * 4),
                rows_per_image: Some(mip.height),
            },
            wgpu::Extent3d {
                width: mip.width,
                height: mip.height,
                depth_or_array_layers: 1,
            },
        );
    }
    if needs_gpu_mips && let Some((generator, shader_cache)) = gpu_mipmaps {
        let encoder = shared_encoder.get_or_insert_with(|| {
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Batched GPU mipmap generation"),
            })
        });
        generator.generate(
            device,
            shader_cache,
            encoder,
            &texture,
            mip_level_count,
            true,
        );
    }
    let srgb = texture.create_view(&Default::default());
    let linear = texture.create_view(&wgpu::TextureViewDescriptor {
        format: Some(wgpu::TextureFormat::Rgba8Unorm),
        ..Default::default()
    });
    (srgb, linear)
}

pub(super) fn upload_encoded(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &Image,
    srgb: bool,
) -> wgpu::TextureView {
    upload_encoded_with_mipmaps(device, queue, image, srgb, None)
}

pub(super) fn upload_encoded_with_mipmaps(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &Image,
    srgb: bool,
    gpu_mipmaps: Option<(
        &mut crate::gpu_mipmaps::GpuMipmapGenerator,
        &mut crate::shader_cache::ShaderModuleCache,
    )>,
) -> wgpu::TextureView {
    let mut encoder = None;
    let view =
        upload_encoded_with_mipmaps_batched(device, queue, image, srgb, gpu_mipmaps, &mut encoder);
    if let Some(enc) = encoder {
        queue.submit([enc.finish()]);
    }
    view
}

pub(super) fn upload_encoded_with_mipmaps_batched(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &Image,
    srgb: bool,
    gpu_mipmaps: Option<(
        &mut crate::gpu_mipmaps::GpuMipmapGenerator,
        &mut crate::shader_cache::ShaderModuleCache,
    )>,
    shared_encoder: &mut Option<wgpu::CommandEncoder>,
) -> wgpu::TextureView {
    let first = &image.levels[0];
    let needs_gpu_mips = image.needs_gpu_mipmaps() && gpu_mipmaps.is_some();
    let mip_level_count = if needs_gpu_mips {
        image.mip_count
    } else {
        image.levels.len() as u32
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Material image with role-specific mip chain"),
        size: wgpu::Extent3d {
            width: first.width,
            height: first.height,
            depth_or_array_layers: 1,
        },
        mip_level_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: if srgb {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        },
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | if needs_gpu_mips {
                wgpu::TextureUsages::RENDER_ATTACHMENT
            } else {
                wgpu::TextureUsages::empty()
            },
        view_formats: &[],
    });
    for (level, mip) in image.levels.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &mip.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(mip.width * 4),
                rows_per_image: Some(mip.height),
            },
            wgpu::Extent3d {
                width: mip.width,
                height: mip.height,
                depth_or_array_layers: 1,
            },
        );
    }
    if needs_gpu_mips && let Some((generator, shader_cache)) = gpu_mipmaps {
        let encoder = shared_encoder.get_or_insert_with(|| {
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Batched GPU mipmap generation"),
            })
        });
        generator.generate(
            device,
            shader_cache,
            encoder,
            &texture,
            mip_level_count,
            srgb,
        );
    }
    texture.create_view(&Default::default())
}

pub(super) fn upload_rgba16f_mips(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mips: &[(u32, u32, Vec<u8>)],
) -> wgpu::TextureView {
    let (width, height, _) = &mips[0];
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Prefiltered HDR equirectangular environment (Rgba16Float)"),
        size: wgpu::Extent3d {
            width: *width,
            height: *height,
            depth_or_array_layers: 1,
        },
        mip_level_count: mips.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, (mw, mh, data)) in mips.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(*mw * 8),
                rows_per_image: Some(*mh),
            },
            wgpu::Extent3d {
                width: *mw,
                height: *mh,
                depth_or_array_layers: 1,
            },
        );
    }
    texture.create_view(&Default::default())
}

pub(super) fn upload_rgba8_mips(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mips: &[(u32, u32, Vec<u8>)],
    label: &str,
) -> wgpu::TextureView {
    upload_rgba8_mips_encoded(device, queue, mips, label, false)
}

pub(super) fn upload_srgb_rgba8_mips(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mips: &[(u32, u32, Vec<u8>)],
    label: &str,
) -> wgpu::TextureView {
    upload_rgba8_mips_encoded(device, queue, mips, label, true)
}

fn upload_rgba8_mips_encoded(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mips: &[(u32, u32, Vec<u8>)],
    label: &str,
    srgb: bool,
) -> wgpu::TextureView {
    let (width, height, _) = &mips[0];
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: *width,
            height: *height,
            depth_or_array_layers: 1,
        },
        mip_level_count: mips.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: if srgb {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        },
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, (mw, mh, data)) in mips.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(*mw * 4),
                rows_per_image: Some(*mh),
            },
            wgpu::Extent3d {
                width: *mw,
                height: *mh,
                depth_or_array_layers: 1,
            },
        );
    }
    texture.create_view(&Default::default())
}

pub(super) fn bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    view: &wgpu::TextureView,
    sampler: Sampler,
) -> wgpu::BindGroup {
    // 2D sprite bindings stay at anisotropy 1 so pixel-art and atlas UV bounds stay bit-exact.
    let sampler = create_sampler(device, sampler, 1);
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Base color material binding"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    })
}

pub(super) fn create_sampler(
    device: &wgpu::Device,
    sampler: Sampler,
    anisotropy_clamp: u16,
) -> wgpu::Sampler {
    let wrap = |v| match v {
        Wrap::Repeat => wgpu::AddressMode::Repeat,
        Wrap::Mirror => wgpu::AddressMode::MirrorRepeat,
        Wrap::Clamp => wgpu::AddressMode::ClampToEdge,
    };
    let filter = |linear| {
        if linear {
            wgpu::FilterMode::Linear
        } else {
            wgpu::FilterMode::Nearest
        }
    };
    // WebGPU requires mag/min/mipmap filters all linear whenever anisotropy_clamp > 1.
    // Nearest/non-mipmapped samplers always stay at 1 so pixel art and LUTs remain bit-exact.
    let anisotropy_clamp =
        if sampler.mag_linear && sampler.min_linear && sampler.mip_linear && sampler.mipmaps {
            anisotropy_clamp.max(1)
        } else {
            1
        };
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("Material texture sampler"),
        address_mode_u: wrap(sampler.u),
        address_mode_v: wrap(sampler.v),
        mag_filter: filter(sampler.mag_linear),
        min_filter: filter(sampler.min_linear),
        mipmap_filter: if sampler.mip_linear {
            wgpu::MipmapFilterMode::Linear
        } else {
            wgpu::MipmapFilterMode::Nearest
        },
        lod_max_clamp: if sampler.mipmaps { 32. } else { 0. },
        anisotropy_clamp,
        ..Default::default()
    })
}
